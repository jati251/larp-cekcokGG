use super::*;

// Track only the reporting thread. Other tests and the harness may
// allocate concurrently. The counter itself uses constant native TLS.
struct CountAllocations;
thread_local! {
    static ALLOCS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CountAllocations = CountAllocations;

// SAFETY: forward all layouts and pointers unchanged to the system allocator.
unsafe impl std::alloc::GlobalAlloc for CountAllocations {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|n| n.set(n.get().map(|v| v.saturating_add(1))));
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }
}

fn sample_pso() -> PsoContext {
    PsoContext {
        phase: PsoPhase::Validation, id: 3, kind: PsoKind::Compute,
        stage: PsoStage::Cs, input: Some(4), run: 5, worker: 6, sequence: 7,
    }
}

#[test]
fn pso_scope_is_thread_local_and_restored_on_unwind() {
    let outer = sample_pso();
    with_pso_context(outer, || {
        std::thread::spawn(|| assert_eq!(PSO.get(), None)).join().unwrap();
        let inner = PsoContext { id: 8, ..outer };
        let result = std::panic::catch_unwind(|| with_pso_context(inner, || {
            assert_eq!(PSO.get(), Some(inner));
            panic!("test");
        }));
        assert!(result.is_err());
        assert_eq!(PSO.get(), Some(outer));
    });
    assert_eq!(PSO.get(), None);
}

#[test]
fn unhandled_report_uses_no_heap_and_preserves_crash_evidence() {
    // The hook, crash handle and title output are process-wide.
    const CHILD: &str = "LARP_TEST_SEH_LOG";
    let Some(path) = std::env::var_os(CHILD) else {
        let path = std::env::temp_dir().join(format!("larp-seh-{}.log", std::process::id()));
        let _ = std::fs::File::create_new(&path).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash::report_tests::unhandled_report_uses_no_heap_and_preserves_crash_evidence"])
            .env(CHILD, &path)
            .env("LARP_SYNC_LOG", "0")
            .env("LARP_LOG", "info")
            .env_remove("LARP_LOG_FILE")
            .output().unwrap();
        let log = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(log.contains("larp: unhandled exception 0xc0000005 at "));
        let evidence = format!("  {}", sample_pso());
        // The emergency stack and heap branches stay minimal.
        assert_eq!(log.matches(&evidence).count(), 3);
        assert!(log.find("larp: unhandled exception").unwrap() < log.find(&evidence).unwrap());
        assert!(log.find(&evidence).unwrap() < log.find("  rax ").unwrap());
        assert!(log.contains("  #0  "));
        assert!(log.contains("  title said: first\n  title said: second\n"));
        assert!(log.contains("(C++ .J = 0x8007000e thrown)"));
        return;
    };
    larp_core::logging::init();
    log_crashes_to(path.into());
    note_title_output("first\nsecond");
    let image = throw_image(&[(".J", 0)]);
    let value = 0x8007_000e_u32;
    // SAFETY: zero is valid for these structures. The zero stack pointer
    // stops the walk at the synthetic faulting frame.
    let mut record: windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD =
        unsafe { std::mem::zeroed() };
    let mut context: CONTEXT = unsafe { std::mem::zeroed() };
    record.ExceptionAddress = report_unhandled as *const () as *mut _;
    context.Rip = record.ExceptionAddress as u64;
    record.NumberParameters = 4;
    record.ExceptionInformation = parameters(&image, &raw const value as usize);
    for code in [
        EXCEPTION_ACCESS_VIOLATION,
        CPP_EXCEPTION,
        EXCEPTION_ILLEGAL_INSTRUCTION,
        EXCEPTION_STACK_OVERFLOW,
        0xc0000374u32 as i32,
    ] {
        record.ExceptionCode = code;
        let info = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut context,
        };
        tracing::info!("before simulated native crash");
        ALLOCS.set(Some(0));
        with_pso_context(sample_pso(), || {
            // SAFETY: all pointers refer to live records and context above.
            unsafe { report_unhandled(&info) };
        });
        assert_eq!(ALLOCS.replace(None), Some(0), "exception {code:#x}");
    }
}

#[test]
fn assertion_tls_checks_the_slot_and_formats_each_word() {
    let mut block = [0u64; 0x1d0 / 8];
    block[0x180 / 8] = 0xab;
    block[0x1c8 / 8] = 0xcd;
    let address = block.as_ptr() as usize;
    let slots = [0, address, usize::MAX];
    let array = slots.as_ptr() as usize;
    let mut lines = Vec::new();
    for (base, index) in [(0, 1), (1, 0), (usize::MAX, 1), (array, 0)] {
        report_tls(base, index, |line| lines.push(line.to_owned()));
    }
    assert!(lines.is_empty());
    report_tls(array, 1, |line| lines.push(line.to_owned()));
    assert_eq!(
        lines[0],
        format!(
            "  the title's thread-local block at {address:#x}, +0x180 to +0x1c8: \
             0xab 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0x0 0xcd"
        )
    );
    lines.clear();
    report_tls(array, 2, |line| lines.push(line.to_owned()));
    assert!(lines[0].ends_with(&" unreadable".repeat(10)));
}

fn leaf_frames(rsp: usize, low: usize, high: usize) -> Vec<u64> {
    // SAFETY: zero is a valid CONTEXT. Low PCs have no unwind entry.
    let mut context: CONTEXT = unsafe { std::mem::zeroed() };
    context.Rip = 0x1000;
    context.Rsp = rsp as u64;
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    unwind_into(context, low, high, &mut frames);
    frames
}

#[test]
fn leaf_unwind_keeps_the_fault_and_only_complete_return_addresses() {
    let stack = [0x2000u64, 0x3000];
    let base = stack.as_ptr() as usize;
    assert_eq!(leaf_frames(base, base, base + 16), [0x1000, 0x2000, 0x3000]);
    assert_eq!(leaf_frames(base, base, base + 15), [0x1000, 0x2000]);
    assert_eq!(leaf_frames(base, base + 1, base + 16), [0x1000]);
    assert_eq!(leaf_frames(usize::MAX - 3, 0, usize::MAX), [0x1000]);
    assert_eq!(leaf_frames(base + 1, base, base + 9), [0x1000, 0x20]);
}

#[test]
fn title_output_quotes_every_line_of_each_message() {
    let messages = [
        "loading\r\nlarp: unimplemented import quoted.dll!f called\n\nnext",
        "unix time 19, process 42\rfinished\r\n",
    ];
    assert_eq!(
        format_title_output(messages.into_iter()),
        concat!(
            "  title said: loading\n",
            "  title said: larp: unimplemented import quoted.dll!f called\n",
            "  title said: \n",
            "  title said: next\n",
            "  title said: unix time 19, process 42\n",
            "  title said: finished\n",
        )
    );
}

#[test]
fn file_pass_finishes_before_the_first_stderr_write() {
    struct Sink<'a>(&'a std::cell::Cell<usize>, bool);
    impl Write for Sink<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.1 {
                assert_eq!(self.0.get(), 2, "incomplete report when stderr started");
            } else if bytes == b"\n" {
                self.0.set(self.0.get() + 1);
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = std::cell::Cell::new(0);
    let mut file = Sink(&lines, false);
    let mut stderr = Sink(&lines, true);
    report_to_sinks(Some(&mut file), &mut stderr, |out| {
        report_line(out, "larp: unhandled exception");
        report_line(out, "  #0  module+0x10");
    });
    assert_eq!(lines.get(), 2);
}

#[test]
fn closed_stderr_pipe_preserves_report_lines() {
    let (reader, mut broken) = std::io::pipe().unwrap();
    drop(reader);
    assert!(broken.write_all(b"probe").is_err());

    let mut text = Vec::new();
    report_to_sinks(Some(&mut text), &mut broken, |out| {
        report_line(out, "larp: unhandled exception");
        report_line(out, "  #0  module+0x10");
    });
    assert_eq!(text, b"larp: unhandled exception\n  #0  module+0x10\n");
}

/// A module image as an MSVC throw describes it: `ThrowInfo` at +0x100,
/// its catchable type array at +0x200, the types from +0x300 and their
/// descriptors from +0x400 (64 bytes each). Each type: its decorated
/// name and the displacement of that base in the thrown object.
fn throw_image(types: &[(&str, i32)]) -> Vec<u8> {
    let mut image = vec![0u8; 0x1000];
    let mut put = |at: usize, v: u32| image[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(0x100 + 12, 0x200);
    put(0x200, types.len() as u32);
    for (i, &(_, mdisp)) in types.iter().enumerate() {
        let (kind, descriptor) = (0x300 + 0x20 * i, 0x400 + 0x40 * i);
        put(0x200 + 4 + 4 * i, kind as u32);
        put(kind + 4, descriptor as u32);
        put(kind + 8, mdisp as u32);
        put(kind + 12, u32::MAX); // pdisp -1: no virtual base
    }
    for (i, &(name, _)) in types.iter().enumerate() {
        let at = 0x400 + 0x40 * i + 16;
        image[at..at + name.len()].copy_from_slice(name.as_bytes());
    }
    image
}

fn parameters(image: &[u8], object: usize) -> [usize; 15] {
    let mut p = [0usize; 15];
    p[0] = CPP_MAGIC;
    p[1] = object;
    p[2] = image.as_ptr() as usize + 0x100;
    p[3] = image.as_ptr() as usize;
    p
}

#[test]
fn thrown_integer_is_named_with_its_value() {
    let image = throw_image(&[(".J", 0)]);
    let value = 0x8007_000e_u32;
    let p = parameters(&image, &raw const value as usize);
    assert_eq!(thrown(&p).as_str(), ".J = 0x8007000e");
}

#[test]
fn thrown_standard_exception_is_named_with_its_message() {
    let image = throw_image(&[(".?AVruntime_error@std@@", 0), (".?AVexception@std@@", 0)]);
    let object: [usize; 3] = [0, c"invalid value".as_ptr() as usize, 0];
    let p = parameters(&image, object.as_ptr() as usize);
    assert_eq!(thrown(&p).as_str(), ".?AVruntime_error@std@@: invalid value");
}

/// A class whose `std::exception` base is not its first (Boost's
/// `wrapexcept<E>` has `clone_base` ahead of `E`): the message pointer
/// follows the table pointer of that base, not of the object.
#[test]
fn thrown_standard_exception_is_read_at_its_base() {
    let image = throw_image(&[(".?AVwrapped@@", 0), (".?AVexception@std@@", 8)]);
    let object: [usize; 4] = [0, 0, c"late base".as_ptr() as usize, 0];
    let p = parameters(&image, object.as_ptr() as usize);
    assert_eq!(thrown(&p).as_str(), ".?AVwrapped@@: late base");
}

#[test]
fn negative_or_wrapping_base_displacements_are_checked() {
    let image = throw_image(&[(".?AVwrapped@@", 0), (".?AVexception@std@@", -8)]);
    let object: [usize; 3] = [0, c"earlier base".as_ptr() as usize, 0];
    let p = parameters(&image, object.as_ptr() as usize + 8);
    assert_eq!(thrown(&p).as_str(), ".?AVwrapped@@: earlier base");
    assert_eq!(thrown(&parameters(&image, 1)).as_str(), ".?AVwrapped@@");
}

/// A virtual `std::exception` base is found through the object's own
/// tables, which the report does not walk.
#[test]
fn thrown_virtual_standard_exception_has_no_message() {
    let mut image = throw_image(&[(".?AVvirtual@@", 0), (".?AVexception@std@@", 0)]);
    image[0x320 + 12..0x320 + 16].copy_from_slice(&8u32.to_le_bytes()); // pdisp
    let object: [usize; 3] = [0, c"must not appear".as_ptr() as usize, 0];
    let p = parameters(&image, object.as_ptr() as usize);
    assert_eq!(thrown(&p).as_str(), ".?AVvirtual@@");
}

#[test]
fn rethrows_and_invalid_throw_info_are_safe_to_report() {
    assert_eq!(thrown(&[CPP_MAGIC, 0, 0, 0]).as_str(), "rethrow");
    assert_eq!(thrown(&[CPP_MAGIC, 0, 1, 0]).as_str(), "unknown type");
    assert_eq!(thrown(&[CPP_MAGIC, 0, 1, 1]).as_str(), "unknown type");
    assert_eq!(thrown(&[CPP_MAGIC, 0, usize::MAX, 1]).as_str(), "unknown type");
    assert_eq!(thrown(&[]).as_str(), "unknown type");

    let mut image = throw_image(&[(".H", 0)]);
    let mut p = parameters(&image, 1);
    assert_eq!(thrown(&p).as_str(), ".H");
    p[3] = usize::MAX;
    assert_eq!(thrown(&p).as_str(), "unknown type");
    image[0x200..0x204].fill(0);
    assert_eq!(thrown(&parameters(&image, 0)).as_str(), "unknown type");
}

#[test]
fn damaged_or_absent_objects_keep_the_exception_type() {
    let image = throw_image(&[(".?AVexception@std@@", 0)]);
    let object: [usize; 3] = [0, 1, 0];
    for address in [0, 1, usize::MAX, object.as_ptr() as usize] {
        assert_eq!(thrown(&parameters(&image, address)).as_str(), ".?AVexception@std@@");
    }
    let message = [b'x'; 1025];
    assert!(diagnostic_string(message.as_ptr() as usize).is_none());
}

#[test]
fn diagnostic_reads_respect_the_last_accessible_byte() {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };

    // SAFETY: reserve two pages, commit just the first, and initialize its last bytes.
    let pages = unsafe { VirtualAlloc(null_mut(), 8192, MEM_RESERVE, PAGE_NOACCESS) };
    assert!(!pages.is_null());
    // SAFETY: the first page is within the reservation.
    assert!(!unsafe { VirtualAlloc(pages, 4096, MEM_COMMIT, PAGE_READWRITE) }.is_null());
    let end = pages as usize + 4096;
    // SAFETY: the last four bytes of the committed page.
    unsafe { (pages.cast::<u8>().add(4092).cast::<[u8; 4]>()).write([b'x', 0, 0x0f, 0x01]) };
    assert_eq!(instruction_bytes(end - 2).as_str(), "0f 01");
    assert_eq!(instruction_bytes(end).as_str(), "unreadable");
    assert_eq!(diagnostic_string(end - 4).as_ref().map(Text::as_str), Some("x"));
    assert!(diagnostic_string(end - 2).is_none());
    assert!(diagnostic_bytes::<4>(end - 2).is_none());

    // The final word is readable but the next page is only reserved.
    // SAFETY: the last aligned word of the committed page.
    unsafe { pages.cast::<u64>().add(4096 / 8 - 1).write(0x2000) };
    assert_eq!(leaf_frames(end - 8, end - 8, end + 4096), [0x1000, 0x2000]);
    let slot = end - 0x188;
    let mut lines = Vec::new();
    report_tls(&raw const slot as usize, 0, |line| lines.push(line.to_owned()));
    assert!(lines[0].ends_with(&format!(" 0x2000{}", " unreadable".repeat(9))));
    // SAFETY: release the entire reservation.
    assert_ne!(unsafe { VirtualFree(pages, 0, MEM_RELEASE) }, 0);
}
