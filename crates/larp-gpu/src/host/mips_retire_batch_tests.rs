use super::dedup_buffers_by_key;

#[test]
fn deduplicates_upload_buffers_and_counts_unique_bytes_once() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Buf {
        ptr: usize,
        bytes: usize,
    }

    let arena_a = Buf { ptr: 0x1000, bytes: 32 << 20 };
    let own_b = Buf { ptr: 0x2000, bytes: 12 << 20 };
    let arena_c = Buf { ptr: 0x3000, bytes: 32 << 20 };

    let input = [arena_a, arena_a, own_b, arena_a, arena_c, own_b];
    let (unique, total_bytes) = dedup_buffers_by_key(input, |b| b.ptr, |b| b.bytes);

    assert_eq!(unique, vec![arena_a, own_b, arena_c]);
    assert_eq!(total_bytes, (32 + 12 + 32) << 20);

    let (empty, empty_bytes) = dedup_buffers_by_key(Vec::<Buf>::new(), |b| b.ptr, |b| b.bytes);
    assert!(empty.is_empty());
    assert_eq!(empty_bytes, 0);
}
