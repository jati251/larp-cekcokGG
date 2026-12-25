use super::*;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

#[test]
fn crash_codes_reported_as_they_happen_include_heap_corruption() {
    for (code, fatal) in [
        (EXCEPTION_ACCESS_VIOLATION, true),
        (EXCEPTION_ILLEGAL_INSTRUCTION, true),
        (EXCEPTION_PRIV_INSTRUCTION, true),
        (EXCEPTION_INT_DIVIDE_BY_ZERO, true),
        (EXCEPTION_STACK_OVERFLOW, true),
        (EXCEPTION_BREAKPOINT, true),
        (0xC000_0374_u32 as i32, true),
        (CPP_EXCEPTION, false),
        (0x4001_0006, false),              // DBG_PRINTEXCEPTION_C
        (0x406D_1388, false),              // a thread name for a debugger
        (0xC000_0409_u32 as i32, false),   // a fail-fast, which skips the handlers
        (0, false),
    ] {
        assert_eq!(is_fatal(code), fatal, "{:#010x}", code as u32);
    }
}

#[test]
fn crash_report_lines_are_cut_short_and_keep_their_newline() {
    let mut line = heap_report::Line::new();
    let _ = write!(line, "larp: {}", "x".repeat(300));
    let bytes = line.finish();
    assert_eq!(bytes.len(), 256);
    assert!(bytes.starts_with(b"larp: xxx"));
    assert_eq!(bytes.last(), Some(&b'\n'));
    let mut line = heap_report::Line::new();
    heap_report::locate(&mut line, 0x10);
    assert_eq!(line.finish(), b"0x10\n");
}

#[test]
fn crash_report_stack_words_stay_inside_the_stack() {
    let words = [0x11_u64, 0x22, 0x33, 0x44, 0x55];
    let base = words.as_ptr() as usize;
    let (low, high) = (base, base + 32);
    assert_eq!(heap_report::stack_word(base, 0, low, high), Ok(0x11));
    assert_eq!(heap_report::stack_word(base, 3, low, high), Ok(0x44));
    // Readable, but past the top of the stack or below its bottom.
    assert_eq!(heap_report::stack_word(base, 4, low, high), Err("off-stack"));
    assert_eq!(heap_report::stack_word(base - 8, 0, low, high), Err("off-stack"));
    // An address that would wrap around the address space.
    assert_eq!(heap_report::stack_word(usize::MAX - 7, 1, 0, usize::MAX), Err("off-stack"));
    assert_eq!(heap_report::stack_word(8, usize::MAX, 0, usize::MAX), Err("off-stack"));
    // Inside the bounds given, but not mapped.
    assert_eq!(heap_report::stack_word(0x10, 0, 0, 0x1000), Err("unreadable"));
}

/// 0 until the other thread tried the lock, then 1 if it holds it.
static HELD: AtomicU8 = AtomicU8::new(0);

/// Sets up a child: no fault dialog, the crash log at `log`, and the
/// process heap's lock held by another thread from now on, so a report
/// that allocated would wait forever.
fn child_with_heap_locked(log: std::path::PathBuf) {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
    };
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapLock};
    use windows_sys::Win32::System::Threading::Sleep;

    // SAFETY: no Windows dialog for a fault in this process.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX) };
    log_crashes_to(log);
    std::thread::spawn(|| {
        // SAFETY: the process heap, locked and never unlocked.
        let held = unsafe { HeapLock(GetProcessHeap()) } != 0;
        HELD.store(if held { 1 } else { 2 }, Ordering::Release);
        // SAFETY: waits forever, holding the lock.
        unsafe { Sleep(u32::MAX) };
    });
    let held = loop {
        match HELD.load(Ordering::Acquire) {
            0 => std::hint::spin_loop(),
            state => break state == 1,
        }
    };
    if !held {
        std::process::exit(97);
    }
}

/// Ends this process with `code`, without the heap.
fn end_process(code: u32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: ends this process.
    unsafe { TerminateProcess(GetCurrentProcess(), code) };
    unreachable!("the process was ended");
}

/// The child: raises heap corruption with the process heap locked.
fn raise_heap_corruption(log: std::path::PathBuf) -> ! {
    use windows_sys::Win32::System::Diagnostics::Debug::RaiseException;

    // Ends the process with the exception's code after the loader's
    // handler, before Windows Error Reporting would see it.
    unsafe extern "system" fn end(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes valid exception pointers.
        let code = unsafe { (*(*info).ExceptionRecord).ExceptionCode };
        if code == HEAP_CORRUPTION {
            end_process(code as u32);
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    // SAFETY: both stay valid for the process lifetime; the loader's
    // handler is called first.
    unsafe {
        AddVectoredExceptionHandler(1, Some(handler));
        AddVectoredExceptionHandler(0, Some(end));
    }
    child_with_heap_locked(log);
    // SAFETY: a non-continuable exception without parameters.
    unsafe { RaiseException(HEAP_CORRUPTION as u32, 1, 0, std::ptr::null()) };
    unreachable!("heap corruption continued");
}

/// Exit code of the second child when both handlers passed the later
/// access violation on; 98 when the vectored handler did not.
const PASSED_ON: u32 = 0x2A;

/// The child: once heap corruption is being reported, an access
/// violation on the reporting thread (as the unwind reading a damaged
/// frame would raise) is passed on by the vectored handler and the
/// unhandled filter alike, with nothing allocated or printed for it.
fn fault_after_heap_corruption(log: std::path::PathBuf) -> ! {
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_RECORD, RtlCaptureContext};

    child_with_heap_locked(log);
    // SAFETY: a zeroed CONTEXT is valid, then filled with this thread's.
    let mut context = Aligned16(unsafe { std::mem::zeroed() });
    // SAFETY: an aligned, writable CONTEXT.
    unsafe { RtlCaptureContext(&mut context.0) };
    // SAFETY: a zeroed EXCEPTION_RECORD is valid.
    let mut record: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
    record.ExceptionCode = HEAP_CORRUPTION;
    record.ExceptionAddress = context.0.Rip as *mut _;
    let mut info = EXCEPTION_POINTERS { ExceptionRecord: &mut record, ContextRecord: &mut context.0 };
    // SAFETY: valid pointers for the duration of each call.
    unsafe { handler(&mut info) };

    // SAFETY: as above; the record is not borrowed by `info` while written.
    unsafe {
        let record = &mut *info.ExceptionRecord;
        record.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
        record.NumberParameters = 2;
        record.ExceptionInformation[0] = 0;
        record.ExceptionInformation[1] = 0x10;
    }
    // SAFETY: as above.
    if unsafe { handler(&mut info) } != EXCEPTION_CONTINUE_SEARCH {
        end_process(98);
    }
    // SAFETY: as above.
    unsafe { report_unhandled(&info) };
    end_process(PASSED_ON);
}

/// Runs the calling test again in a child with `var` set to a fresh log
/// path. Returns whether it ended within a minute, its exit code, its
/// stderr and the log. Both pipes are drained while it runs, so a child
/// that fills one cannot look hung.
fn run_child(var: &str) -> (bool, Option<i32>, String, String) {
    use std::io::Read as _;

    let exe = std::env::current_exe().unwrap();
    let log = exe.with_file_name(format!("{}-{}.log", var.to_ascii_lowercase(), std::process::id()));
    let _ = std::fs::remove_file(&log);
    let mut child = std::process::Command::new(&exe)
        .args(["--exact", std::thread::current().name().unwrap(), "--nocapture", "--test-threads=1"])
        .env(var, &log)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let drain = |mut pipe: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    };
    let stdout = drain(Box::new(child.stdout.take().unwrap()));
    let stderr = drain(Box::new(child.stderr.take().unwrap()));
    let started = Instant::now();
    let ended = loop {
        if child.try_wait().unwrap().is_some() {
            break true;
        }
        if started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            break false;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let status = child.wait().unwrap();
    let _ = stdout.join();
    let stderr = String::from_utf8_lossy(&stderr.join().unwrap()).into_owned();
    let file = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    (ended, status.code(), stderr, file)
}

#[test]
fn heap_corruption_crash_is_reported_without_the_heap() {
    const CHILD: &str = "LARP_TEST_HEAP_CORRUPTION_LOG";
    if let Some(log) = std::env::var_os(CHILD) {
        raise_heap_corruption(log.into());
    }
    let (ended, code, stderr, file) = run_child(CHILD);
    assert!(ended, "the report waited on the locked heap:\n{stderr}");
    assert_eq!(code, Some(HEAP_CORRUPTION), "{stderr}");

    let exe = std::env::current_exe().unwrap();
    let binary = exe.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
    for report in [&stderr, &file] {
        let lower = report.to_ascii_lowercase();
        assert_eq!(lower.matches("larp: unhandled exception 0xc0000374 at ").count(), 1, "{report}");
        assert!(
            lower
                .lines()
                .any(|line| line.trim_start().starts_with('#') && line.contains(&format!(" {binary}+0x"))),
            "no frame in {binary}:\n{report}"
        );
        assert!(lower.contains("\n  stack rsp+0x00: 0x"), "{report}");
    }
    assert!(file.starts_with("unix time "), "{file}");
    // What needs no unwind is on disk before the unwind starts.
    let core = file.find("\n  stack rsp+0xe0:").expect("the last stack line");
    let frame = file.find("\n  #0 ").expect("the first frame");
    assert!(core < frame, "{file}");
}

#[test]
fn exceptions_after_heap_corruption_are_not_described_with_the_heap() {
    const CHILD: &str = "LARP_TEST_HEAP_CORRUPTION_THEN_FAULT_LOG";
    if let Some(log) = std::env::var_os(CHILD) {
        fault_after_heap_corruption(log.into());
    }
    let (ended, code, stderr, file) = run_child(CHILD);
    assert!(ended, "a report waited on the locked heap:\n{stderr}");
    assert_eq!(code, Some(PASSED_ON as i32), "{stderr}");
    for report in [&stderr, &file] {
        let lower = report.to_ascii_lowercase();
        assert_eq!(lower.matches("larp: unhandled exception 0xc0000374 at ").count(), 1, "{report}");
        assert!(!lower.contains("0xc0000005"), "{report}");
    }
}
