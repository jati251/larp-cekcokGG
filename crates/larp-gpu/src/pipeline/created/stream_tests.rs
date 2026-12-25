use super::*;

fn push(file: &mut Vec<u8>, shader: u64, state: Option<&[u8]>) {
    let mut record = Record::new(state.is_some());
    record.count = 1;
    record.shaders.push(0);
    record.shaders.extend_from_slice(&shader.to_le_bytes());
    record.state = state.map(<[u8]>::to_vec);
    let body = record.body();
    file.extend_from_slice(&(body.len() as u32).to_le_bytes());
    file.extend_from_slice(&body);
}

fn subobject(kind: u32, data: &[u8]) -> Vec<u8> {
    let mut out = kind.to_le_bytes().to_vec();
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

#[test]
#[ignore = "run alone with LARP_WARP=1 and a private LARP_TEST_COMPUTE_CONTAINER"]
fn warp_preparation_keeps_drawn_history_without_opening_hardware() {
    use crate::shader_cache as cache;
    assert_eq!(std::env::var("LARP_WARP").as_deref(), Ok("1"));
    let bytes = std::fs::read(std::env::var_os("LARP_TEST_COMPUTE_CONTAINER").unwrap()).unwrap();
    let root = std::env::temp_dir().join(format!("larp-warp-history-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut file = TAG.to_vec();
    push(&mut file, 1, Some(&[]));
    let list = parse(&file).0;
    std::fs::write(root.join(FILE), file).unwrap();
    std::fs::write(root.join(DRAWN_FILE), list[0].key()).unwrap();
    super::super::use_pipeline_cache(root.clone());
    cache::use_shader_cache(root.join("shaders"));
    crate::shader_replace::open().unwrap();
    let _warp = cache::pipeline_host().unwrap();
    assert!(!crate::host::hardware_host_attempted());
    let needed = super::super::drawn_shaders_to_prepare();
    assert!(needed.contains(&list[0].shaders[0].1));
    let probed_history = crate::host::hardware_host_attempted();
    let cold = cache::warm_container(&bytes).unwrap();
    assert_eq!(cold.dxil, cache::warm_container(&bytes).unwrap().dxil);
    assert_eq!(cache::stats(), (1, 1));
    std::fs::remove_dir_all(root).unwrap();
    assert!(!probed_history, "drawn manifest opened hardware");
    assert!(!crate::host::hardware_host_attempted(), "translation cache opened hardware");
}

#[test]
fn sibling_selection_is_bounded_by_distinct_states_of_a_drawn_pixel_family() {
    let record = |mask: u32, stages: &[(&'static str, &str)]| Listed {
        shaders: stages.iter().map(|&(stage, hash)| (stage, hash.to_owned())).collect(),
        state: Some(Stream::new(&subobject(9, &mask.to_le_bytes()))),
    };
    let mesh = ("mesh", "0123456789abcdef");
    let pixel = ("pixel", "fedcba9876543210");
    let family = [mesh, pixel];
    let list = [
        record(1, &family),
        record(1, &family),
        record(2, &[mesh, ("pixel", "9999999999999999")]),
        record(3, &[("vertex", mesh.1), pixel]),
        record(4, &[pixel, mesh]),
        record(5, &[mesh]),
        record(6, &family),
        record(7, &[mesh]),
        record(8, &family),
    ];
    let drawn = HashSet::from([list[7].key(), list[8].key()]);
    assert!(sibling_keys(&list, &drawn, 0).is_empty());
    assert!(sibling_keys(&list, &HashSet::new(), 2).is_empty());
    assert_eq!(sibling_keys(&list, &drawn, 1), HashSet::from([list[0].key()]));
    assert_eq!(sibling_keys(&list, &drawn, 32), HashSet::from([list[0].key(), list[6].key()]));
}

#[test]
fn only_identical_streams_share_live_graphics_across_shaders() {
    let mut file = TAG.to_vec();
    let mut layout = 1u32.to_le_bytes().to_vec();
    layout.extend_from_slice(&8u32.to_le_bytes());
    layout.extend_from_slice(b"POSITION");
    for field in [0u32, 28, 0, 0, 0, 0] {
        layout.extend_from_slice(&field.to_le_bytes());
    }
    let mut stream = subobject(INPUT_LAYOUT, &layout);
    stream.extend(subobject(9, &42u32.to_le_bytes()));
    push(&mut file, 1, Some(&stream));
    push(&mut file, 2, Some(&stream));
    stream.extend(subobject(9, &73u32.to_le_bytes()));
    push(&mut file, 1, Some(&stream));

    let (records, whole) = parse(&file);
    assert_eq!(whole, file.len() as u64);
    let (keys, saved) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
    assert_eq!(saved, whole);
    assert_eq!(keys, records.iter().map(Listed::key).collect());
    drop(file);
    let key = records[0].key();
    let stream = records[0].state.as_ref().unwrap();
    assert!(stream.decoded.borrow().ptr_eq(&Weak::new()));
    let first = records[0].graphics().unwrap();
    assert!(first.describe().contains("POSITION"));
    assert!(Arc::ptr_eq(&first, &records[1].graphics().unwrap()));
    assert_ne!(records[0].key(), records[1].key());
    assert_ne!(records[0].key(), records[2].key());
    let weak = Arc::downgrade(&first);
    drop(first);
    assert!(weak.upgrade().is_none());
    let rebuilt = records[0].graphics().unwrap();
    let shaders = records[0].shaders.iter().map(|(stage, hash)| (*stage, hash.as_str()));
    assert_eq!(super::super::make::key_of(shaders, Some(&rebuilt)), key);
}

#[test]
fn empty_stream_and_absent_stream_stay_distinct() {
    let mut file = TAG.to_vec();
    push(&mut file, 1, None);
    push(&mut file, 1, Some(&[]));
    let (records, _) = parse(&file);
    assert!(records[0].graphics().is_none());
    assert_eq!(records[1].graphics().unwrap().describe(), GraphicsState::default().describe());
    assert_ne!(records[0].key(), records[1].key());
    let (keys, saved) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
    assert_eq!(saved, file.len() as u64);
    assert_eq!(keys, HashSet::from([records[0].key(), records[1].key()]));
}

#[test]
fn incomplete_subobject_stops_the_file_at_the_last_whole_record() {
    let mask = subobject(9, &42u32.to_le_bytes());
    for len in 1..mask.len() {
        let mut file = TAG.to_vec();
        push(&mut file, 1, Some(&mask));
        let valid = file.len();
        push(&mut file, 2, Some(&mask[..len]));
        push(&mut file, 3, Some(&mask));
        let (records, whole) = parse(&file);
        assert_eq!((records.len(), whole), (1, valid as u64));
        let (keys, saved) = index_records(file.as_slice(), TAG, indexed_key).unwrap();
        assert_eq!(saved, whole);
        assert_eq!(keys, HashSet::from([records[0].key()]));
    }
}
