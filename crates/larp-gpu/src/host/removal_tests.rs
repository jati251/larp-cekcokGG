use super::*;

#[test]
fn successful_signal_never_queries_or_reports() {
    let sent = signal_result(
        Ok::<_, &str>(42), || -> Option<&str> { panic!("queried") },
        || panic!("collected"), |_| panic!("failed"),
    );
    assert_eq!(sent, 42);
}

#[test]
fn failed_signal_queries_once_and_only_collects_for_removal() {
    for reason in [None, Some("lost")] {
        let (mut queries, mut collections, mut failures) = (0, 0, 0);
        let (text, removed) = signal_result(
            Err("signal error"),
            || { queries += 1; reason },
            || { collections += 1; "; page fault; last note".into() },
            |report| { failures += 1; report },
        );
        let prefix = "a submission sent ahead could not be followed by a signal (signal error)";
        assert_eq!((queries, collections, failures), (1, i32::from(reason.is_some()), 1));
        assert_eq!(removed, reason.is_some());
        if removed {
            assert_eq!(text, format!("{prefix}; device removed: lost; page fault; last note"));
        } else {
            assert_eq!(text, prefix);
        }
    }
    let absent = failure_details("unavailable host".into(), None::<&str>, || panic!("collected"));
    assert_eq!(absent, ("unavailable host".into(), false));
}

#[test]
fn busy_and_poisoned_reports_skip_locked_data_and_keep_six_notes() {
    let notes = Mutex::new((0..9).map(|i| (i.to_string(), None)).collect());
    let (total, tail) = tail_notes(&notes).unwrap();
    assert_eq!(total, 9);
    assert_eq!(tail, ["3", "4", "5", "6", "7", "8"]);
    let busy = notes.lock().unwrap();
    assert!(tail_notes(&notes).is_none());
    drop(busy);
    let _ = std::panic::catch_unwind(|| {
        let _guard = notes.lock().unwrap();
        panic!("poison local notes");
    });
    assert!(tail_notes(&notes).is_none());
    let pipelines = Mutex::new(Vec::<std::sync::Arc<str>>::new());
    let _busy = pipelines.lock().unwrap();
    assert_eq!(describe_pipelines(try_snapshot(&pipelines, Clone::clone).as_deref()), "unavailable");
    let busy_line = LINE.lock().unwrap();
    assert!(line_snapshot(3).is_none());
    drop(busy_line);
    let _busy_trail = TRAIL.lock().unwrap();
    assert!(removal_context().contains("trail unavailable"));
}

#[test]
fn dred_reports_empty_finished_and_named_stopped_lists() {
    assert_eq!(missing_dred(false), DRED_OFF);
    assert!(missing_dred(true).contains("no device-removed data"));
    let mut text = String::new();
    // SAFETY: an empty chain.
    unsafe { append_breadcrumbs(&mut text, std::ptr::null(), &[], None) };
    assert!(text.contains("no command lists"));
    let history = [D3D12_AUTO_BREADCRUMB_OP_DISPATCH];
    let mut node = D3D12_AUTO_BREADCRUMB_NODE {
        pCommandListDebugNameW: w!("  dlss\r\nnr "),
        pCommandListDebugNameA: c"fallback".as_ptr().cast(),
        pCommandHistory: history.as_ptr(),
        BreadcrumbCount: 1,
        ..Default::default()
    };
    let mut report = String::new();
    // SAFETY: node, names and history live through each call.
    unsafe {
        append_breadcrumbs(&mut report, &node, &[], None);
        assert!(report.contains("dlss nr 0/1"));
        assert!(report.contains("dlss nr stopped at command 0"));
        assert_eq!(breadcrumb_label(&node, Some(2)), "list 2");
        node.pCommandListDebugNameW = w!("\t");
        assert_eq!(breadcrumb_label(&node, None), "fallback");
        node.pCommandListDebugNameA = std::ptr::null();
        assert_eq!(breadcrumb_label(&node, None), "another list");
        let long = [b'a'; 128];
        node.pCommandListDebugNameA = long.as_ptr();
        assert_eq!(breadcrumb_label(&node, None).len(), 128);
        let done = 1;
        node.pLastBreadcrumbValue = &done;
        report.clear();
        append_breadcrumbs(&mut report, &node, &[], None);
        assert!(report.contains("every reported command list had finished"));
    }
}
