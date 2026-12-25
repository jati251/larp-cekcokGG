use super::{FastMap, MIP_SCAN, mip_texture_slot};

#[test]
fn mip_slots_survive_failed_resolutions_and_index_growth() {
    let mut seen = Vec::new();
    let mut index = FastMap::default();
    let key = |i: usize| (i + 3) * 64;
    let key_of = |value: &usize| *value;
    for i in 0..=2 * MIP_SCAN {
        let k = key(i);
        let failed = mip_texture_slot(&mut seen, &mut index, k, key_of, || None);
        assert_eq!(failed, None);
        assert_eq!(seen.len(), i);
        assert!(!index.contains_key(&k));
        if i <= MIP_SCAN {
            assert_eq!(index.capacity(), 0);
        }
        let slot = mip_texture_slot(&mut seen, &mut index, k, key_of, || Some(k));
        assert_eq!(slot, Some(i));
        if i >= MIP_SCAN {
            assert_eq!(index.len(), i + 1);
        }
        for j in 0..=i {
            let duplicate = || panic!("resolved twice");
            let slot = mip_texture_slot(&mut seen, &mut index, key(j), key_of, duplicate);
            assert_eq!(slot, Some(j));
        }
    }
}
