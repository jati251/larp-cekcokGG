use super::*;
use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

#[repr(align(32))]
struct AlignedCode([u8; 32]);

#[repr(align(16))]
struct AlignedContext(CONTEXT);

#[test]
fn clzero_is_left_to_the_checked_emulator() {
    #[repr(align(64))]
    struct Line([u8; 64]);

    let mut code = Line([0xcc; 64]);
    code.0[..3].copy_from_slice(&[0x0f, 0x01, 0xfc]);
    let rip = code.0.as_ptr() as u64;
    let mut target = Line([0xa5; 64]);
    // SAFETY: zero is valid for both plain data structures.
    let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
    record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;
    let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
    ctx.0.Rip = rip;
    ctx.0.Rax = 0;
    // SAFETY: a full readable decode window and a null target to refuse.
    assert_eq!(unsafe { crate::console_insn::emulate(&mut ctx.0) }, 0);
    assert_eq!(ctx.0.Rip, rip);

    // Use a writable sentinel so a regression fails an assertion safely.
    ctx.0.Rax = target.0.as_mut_ptr() as u64;
    let mut ptrs = EXCEPTION_POINTERS {
        ExceptionRecord: &mut record,
        ContextRecord: &mut ctx.0,
    };
    // SAFETY: both exception pointers and the instruction window are valid.
    assert!(!unsafe { emulate_amd_only(&mut ptrs) });
    assert_eq!(ctx.0.Rip, rip);
    assert_eq!(target.0, [0xa5; 64]);
    // SAFETY: the target is a full writable, aligned cache line.
    assert_eq!(unsafe { crate::console_insn::emulate(&mut ctx.0) }, -1);
    assert_eq!(ctx.0.Rip, rip + 3);
    assert_eq!(target.0, [0; 64]);
}

/// `base` and `limit` through one exception at the loop: the bytes
/// stepped over and `base` after.
fn run_loop(base: u64, limit: u64) -> (u64, u64) {
    // clwb [rax]; add rax, 0x40; cmp rax, rdx; jbe -13
    let mut code = AlignedCode([0xcc; 32]);
    let loop_bytes = [
        0x66, 0x0f, 0xae, 0x30, 0x48, 0x83, 0xc0, 0x40, 0x48, 0x39, 0xd0, 0x76, 0xf3,
    ];
    code.0[..loop_bytes.len()].copy_from_slice(&loop_bytes);

    let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
    record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;

    let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
    ctx.0.Rip = code.0.as_ptr() as u64;
    ctx.0.Rax = base;
    ctx.0.Rdx = limit;

    let mut ptrs = EXCEPTION_POINTERS {
        ExceptionRecord: &mut record,
        ContextRecord: &mut ctx.0,
    };

    assert!(unsafe { emulate_amd_only(&mut ptrs) });
    (ctx.0.Rip - code.0.as_ptr() as u64, ctx.0.Rax)
}

/// A loop whose last `add` would carry past `u64::MAX` is not done in
/// one (the processor would go round again from a small `base`): its
/// `clwb` alone is stepped over and the processor runs the rest.
#[test]
fn clwb_loop_does_not_overflow_near_u64_max() {
    assert_eq!(run_loop(0x1000, 0x1080), (13, 0x10c0));
    assert_eq!(run_loop(0x10c0, 0x1080), (13, 0x1100));
    assert_eq!(run_loop(0, u64::MAX - 63), (4, 0));
    assert_eq!(run_loop(0, u64::MAX - 10), (4, 0));
    assert_eq!(run_loop(u64::MAX - 16, 0x100), (4, u64::MAX - 16));
}

/// One exception at the last `code.len()` bytes of a page whose next
/// page is reserved and not committed: whether it was emulated, and the
/// bytes stepped over. A read past the page would fault here.
fn at_page_end(code: &[u8]) -> (bool, u64) {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    };
    // SAFETY: two pages reserved, the first committed; released below.
    let pages = unsafe { VirtualAlloc(std::ptr::null(), 0x2000, MEM_RESERVE, PAGE_NOACCESS) } as *mut u8;
    assert!(!pages.is_null());
    // SAFETY: the first page of the reservation.
    assert!(!unsafe { VirtualAlloc(pages.cast(), 0x1000, MEM_COMMIT, PAGE_READWRITE) }.is_null());
    // SAFETY: inside the committed page.
    let start = unsafe { pages.add(0x1000 - code.len()) };
    // SAFETY: as above, `code.len()` bytes to the page's end.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), start, code.len()) };

    // SAFETY: plain data, for which all zeros is a value.
    let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
    record.ExceptionCode = EXCEPTION_ILLEGAL_INSTRUCTION;
    // SAFETY: as above.
    let mut ctx = AlignedContext(unsafe { std::mem::zeroed() });
    ctx.0.Rip = start as u64;
    ctx.0.Rax = 0x1000;
    let mut ptrs = EXCEPTION_POINTERS {
        ExceptionRecord: &mut record,
        ContextRecord: &mut ctx.0,
    };
    // SAFETY: valid exception pointers, and `Rip` at readable bytes
    // that run to the end of their page, which is what the handler is
    // given by the system.
    let done = unsafe { emulate_amd_only(&mut ptrs) };
    let stepped = ctx.0.Rip - start as u64;
    // SAFETY: the reservation made above.
    unsafe { VirtualFree(pages.cast(), 0, MEM_RELEASE) };
    (done, stepped)
}

/// A whole `clwb` in the last four bytes of a page is emulated: the
/// bytes left in the page are what is read, not a fixed count.
#[test]
fn a_clwb_at_the_end_of_a_page_is_emulated() {
    assert_eq!(at_page_end(&[0x66, 0x0f, 0xae, 0x30]), (true, 4)); // clwb [rax]
    assert_eq!(at_page_end(&[0x66, 0x41, 0x0f, 0xae, 0x31]), (true, 5)); // clwb [r9]
}

/// An instruction the CPU refused in the last bytes of a page, with
/// the next page not there, is read no further than the page: no fault
/// of the handler's own, and nothing emulated.
#[test]
fn a_short_refused_instruction_at_the_end_of_a_page_is_not_read_past() {
    for code in [&[0x06][..], &[0x66], &[0x0f], &[0xf2], &[0x0f, 0x01], &[0x66, 0x0f], &[0x66, 0x41, 0x0f, 0x78]] {
        assert_eq!(at_page_end(code), (false, 0), "{code:02x?}");
    }
}

#[test]
fn sse4a_needs_all_immediate_bytes_before_advancing() {
    let insertq = [0xf2, 0x45, 0x0f, 0x78, 0xc1, 8, 16];
    for n in 1..insertq.len() {
        assert_eq!(at_page_end(&insertq[..n]), (false, 0));
    }
    assert_eq!(at_page_end(&insertq), (true, 7));
    assert_eq!(at_page_end(&[0x66, 0x0f, 0x79, 0xc1]), (true, 4));
}

#[test]
fn clwb_loop_ends_are_checked() {
    assert_eq!(clwb_loop_end(0x1000, 0x1080), Some(0x10c0));
    assert_eq!(clwb_loop_end(0x10c0, 0x1080), Some(0x1100));
    assert_eq!(clwb_loop_end(0, u64::MAX - 10), None);
    assert_eq!(clwb_loop_end(u64::MAX - 16, 0x100), None);
    assert_eq!(clwb_loop_end(u64::MAX - 63, u64::MAX), None);
    assert_eq!(clwb_loop_end(u64::MAX - 127, u64::MAX - 64), Some(u64::MAX - 63));
}

#[test]
fn clwb_lengths_stay_inside_the_bytes_read() {
    assert_eq!(clwb_len(&[0x66, 0x41, 0x0f, 0xae, 0x31]), Some(5)); // clwb [r9]
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x30]), Some(4)); // clwb [rax]
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x70, 0x40]), Some(5)); // clwb [rax+0x40]
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xb0, 0, 1, 0, 0]), Some(8)); // [rax+disp32]
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x34, 0x24]), Some(5)); // clwb [rsp]
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x35, 0, 0, 0, 0]), Some(8)); // [rip+disp32]
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x38]), None); // clflushopt, /7
    assert_eq!(clwb_len(&[0x0f, 0xae, 0x30]), None); // xsaveopt, no 66
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xf0]), None); // register form
    // Cut off by the end of the page: no length past the bytes read.
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0xb0, 0, 1]), None);
    assert_eq!(clwb_len(&[0x66, 0x0f, 0xae, 0x34]), None);
    assert_eq!(clwb_len(&[0x66, 0x41, 0x0f]), None);
    assert_eq!(clwb_len(&[]), None);
}
