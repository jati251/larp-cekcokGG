use super::*;

#[test]
fn builtin_indonesian_dictionary_is_valid_and_complete() {
    assert!(BUILTIN_ID_ID.len() >= 100);
    for &(en, id) in BUILTIN_ID_ID {
        assert!(!en.is_empty(), "empty English key");
        assert!(!id.is_empty(), "empty Indonesian value for {en}");
        assert!(CString::new(id).is_ok(), "interior NUL in {en}");
    }
    let dict = build_dictionary(&[]);
    assert_eq!(dict.lookup_exact("SETTINGS").unwrap().to_str().unwrap(), "PENGATURAN");
    assert_eq!(dict.lookup_exact("Subtitles").unwrap().to_str().unwrap(), "Subtitel");
    assert_eq!(dict.lookup_exact("MISSION PASSED").unwrap().to_str().unwrap(), "MISI BERHASIL");
}

#[test]
fn flat_json_roundtrip_and_external_override() {
    let mut src = BTreeMap::new();
    src.insert("0x1A2B3C4D".to_owned(), "Subtitel Uji Coba".to_owned());
    src.insert("SETTINGS".to_owned(), "SETELAN KUSTOM".to_owned());
    src.insert("Line 1\n\"Quote\"\\Path".to_owned(), "Baris 1\n\"Kutip\"\\Jalur".to_owned());
    let json = serialize_flat_json(&src);
    let parsed = parse_flat_json(&json).unwrap();
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed[0], ("0x1A2B3C4D".into(), "Subtitel Uji Coba".into()));
    assert_eq!(parsed[1], ("Line 1\n\"Quote\"\\Path".into(), "Baris 1\n\"Kutip\"\\Jalur".into()));
    assert_eq!(parsed[2], ("SETTINGS".into(), "SETELAN KUSTOM".into()));

    let dir = std::env::temp_dir().join("cekcokgg_localize_test");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("id-ID.json");
    std::fs::write(&file, &json).unwrap();
    let dict = build_dictionary(&[file.clone()]);
    assert_eq!(dict.lookup_exact("SETTINGS").unwrap().to_str().unwrap(), "SETELAN KUSTOM");
    assert_eq!(dict.lookup_hash(0x1A2B_3C4D).unwrap().to_str().unwrap(), "Subtitel Uji Coba");
    let _ = std::fs::remove_file(&file);
}

#[test]
fn internal_scaleform_strings_are_filtered_out() {
    assert!(is_internal_string(""));
    assert!(is_internal_string("   "));
    assert!(is_internal_string("memory:$7ff60000,1234,1:icon"));
    assert!(is_internal_string("platform_xbsx.input_icons.Main"));
    assert!(is_internal_string("rockstar.input_icons.InputIconV2"));
    assert!(is_internal_string("common:/data/version.txt"));
    assert!(is_internal_string("100%"));
    assert!(is_internal_string("$4.29"));
    assert!(!is_internal_string("Resume"));
    assert!(!is_internal_string("Press ~INPUT_ACCEPT~ to continue"));
}

#[test]
fn locale_and_dump_env_helpers() {
    assert!(is_indonesian_locale(Some("id-ID")));
    assert!(is_indonesian_locale(Some("id")));
    assert!(is_indonesian_locale(Some("id_ID")));
    assert!(!is_indonesian_locale(Some("en-US")));
    assert!(!is_indonesian_locale(None));

    assert!(text_dump_enabled(Some("1")));
    assert!(text_dump_enabled(Some("true")));
    assert!(!text_dump_enabled(Some("0")));
    assert!(!text_dump_enabled(None));
}

#[test]
fn repo_id_id_dictionaries_parse_cleanly_with_rust_parser() {
    assert!(is_stock_split_json(Path::new("01_ui_and_prompts.json")));
    assert!(is_stock_split_json(Path::new("86_story_extra_part46.json")));
    assert!(!is_stock_split_json(Path::new("custom_override.json")));
    assert!(!is_stock_split_json(Path::new("id-ID.json")));

    let lang_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../lang");
    let mut paths = Vec::new();
    collect_lang_dir(&lang_root, false, &mut paths);
    if !paths.is_empty() {
        let dict = build_dictionary(&paths);
        assert!(dict.len() >= 2000, "expected >= 2000 entries, got {}", dict.len());
        assert_eq!(dict.lookup_exact("Stop the vehicle!").unwrap().to_str().unwrap(), "Hentikan mobil!");
        assert_eq!(dict.lookup_exact("SETTINGS").unwrap().to_str().unwrap(), "PENGATURAN");
        assert_eq!(dict.lookup_str("GREET").unwrap().to_str().unwrap(), "SAPA");
        assert_eq!(dict.lookup_str("TAUNT").unwrap().to_str().unwrap(), "EJEK");
        assert_eq!(dict.lookup_str("WORKERS").unwrap().to_str().unwrap(), "PEKERJA");
        assert_eq!(dict.lookup_str("Help").unwrap().to_str().unwrap(), "Bantuan");
        assert_eq!(dict.lookup_str("Photo Studio").unwrap().to_str().unwrap(), "Studio Foto");
    }
}

#[test]
fn case_insensitive_fallback_preserves_tokens_and_case() {
    let dict = build_dictionary(&[]);
    assert_eq!(dict.lookup_str("GREET").unwrap().to_str().unwrap(), "SAPA");
    assert_eq!(dict.lookup_str("greet").unwrap().to_str().unwrap(), "Sapa");
    assert_eq!(dict.lookup_str("PHOTO STUDIO").unwrap().to_str().unwrap(), "STUDIO FOTO");
    assert_eq!(
        uppercase_preserving_tokens("Tekan ~INPUT_ACCEPT~ ~g~untuk~s~ lanjut"),
        "TEKAN ~INPUT_ACCEPT~ ~g~UNTUK~s~ LANJUT"
    );
    assert_eq!(split_outer_rage_tags("~c~DEFUSE~s~"), ("~c~", "DEFUSE", "~s~"));
    assert_eq!(split_outer_rage_tags("~sl:0.0:1.5~Hello"), ("~sl:0.0:1.5~", "Hello", ""));
    assert_eq!(split_outer_rage_tags("Plain"), ("", "Plain", ""));
}
