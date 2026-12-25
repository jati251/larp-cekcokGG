use super::*;

fn failure(code: u32) -> DeviceFailure {
    windows::core::Error::from_hresult(windows::core::HRESULT(code as i32)).into()
}

#[test]
fn optional_probe_cannot_hide_the_first_failure_or_retry_the_device() {
    let slot = OnceLock::<Result<(), String>>::new();
    assert!(initialize_once(&slot, || Err(failure(0x8000_4005))).ok().is_none());
    let required = initialize_once(&slot, || panic!("retried failed device creation"));
    assert_eq!(required, Err("VODKA could not initialize Direct3D 12 (0x80004005)."));
}

#[test]
fn only_the_feature_check_diagnoses_missing_barriers() {
    let mut unsupported = failure(0x887a_0004);
    assert_eq!(unsupported.startup_message(), "VODKA could not initialize Direct3D 12 (0x887A0004).");
    unsupported.missing_barriers = true;
    assert_eq!(unsupported.startup_message(), "VODKA requires Direct3D 12 enhanced barriers (0x887A0004).");
    assert_eq!(
        failure(0x887e_0003).startup_message(),
        "The D3D12 SDK version configuration of the host exe is invalid. (0x887E0003)"
    );
}

#[test]
fn a_failed_feature_query_is_not_an_unsupported_feature() {
    let failed = check_barrier_support(Err(failure(0x8000_4005).error)).err().unwrap();
    assert!(!failed.missing_barriers);
    assert_eq!(failed.error.code().0 as u32, 0x8000_4005);
    assert!(check_barrier_support(Ok(false)).err().unwrap().missing_barriers);
    assert!(check_barrier_support(Ok(true)).is_ok());
}

#[test]
fn a_later_adapter_rejection_preserves_the_sdk_failure() {
    let mut last = None;
    for code in [0x8000_4005, 0x887e_0003, 0x887a_0004] {
        failure(code).remember(&mut last);
    }
    assert_eq!(last.unwrap().error.code().0 as u32, 0x887e_0003);
}

#[test]
fn successful_optional_probe_reuses_the_device() {
    let slot = OnceLock::new();
    let probe = initialize_once(&slot, || Ok(42)).unwrap();
    let required = initialize_once(&slot, || panic!("created a second device")).unwrap();
    assert!(std::ptr::eq(probe, required));
}
