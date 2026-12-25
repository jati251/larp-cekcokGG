// Ported from larpcity/larp#5693.
use super::*;

#[test]
fn a_resources_tiles_go_to_the_heap_in_runs() {
    assert_eq!(ranges(&[4, 5, 6, 0, 1, 9]), vec![(4, 3), (0, 2), (9, 1)]);
    assert_eq!(ranges(&[]), vec![]);
    assert_eq!(ranges(&[7, 7]), vec![(7, 1), (7, 1)]);
}

#[test]
fn members_overlap_only_where_they_share_a_page() {
    let one = |size: u64, address: usize| Packed { size, alignment: 1, heap: 0, address };
    // A (8) shares with C (4); B (6) with none; D has no bytes.
    let ones = [one(8, 0), one(6, 1), one(4, 2), one(0, 3)];
    let mut shares = vec![vec![false; 4]; 4];
    shares[0][2] = true;
    shares[2][0] = true;
    let (offsets, placed) = pack(&ones, &shares, 1);
    assert_eq!(offsets[..3], [0, 8, 0]);
    assert_eq!(placed[0].iter().map(|p| p.1).max(), Some(14));
    assert_eq!(placed[0].len(), 3);
}

#[test]
fn a_heap_tile_holds_only_members_that_share_a_page() {
    const T: u64 = PAGE as u64;
    let page = |n: usize| [1, n];
    // 0: placed whole (depth), two tiles over pages 1 and 2. 1: three
    // tiles over page 1 alone; shares with 0. 2: one tile over page 3.
    let sizes = [(2 * T, T), (3 * T, T), (T, T)];
    let whole = [true, false, false];
    let pages_of = vec![vec![page(1), page(2)], vec![page(1)], vec![page(3)]];
    let mut shares = vec![vec![false; 3]; 3];
    shares[0][1] = true;
    shares[1][0] = true;
    let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
    // The whole one on its own pages; 1 over its page, then on 0's
    // second tile (they share), then a new tile (not 2's).
    assert_eq!(offsets[0], 0);
    assert!(maps[0].is_none());
    assert_eq!(maps[1].as_deref(), Some(&[0, 1, 3][..]));
    assert_eq!(maps[2].as_deref(), Some(&[2][..]));
    assert_eq!(top, 4);
    // Sound: no tile holds two members that do not share.
    let mut on = vec![Vec::new(); top as usize];
    for t in 0..2 {
        on[t].push(0);
    }
    for (i, map) in maps.iter().enumerate() {
        for &t in map.iter().flatten() {
            on[t as usize].push(i);
        }
    }
    assert!(on.iter().all(|there| there.iter().all(|&i| there.iter().all(|&j| i == j || shares[i][j]))));
}

#[test]
fn random_pools_never_put_members_that_share_nothing_on_one_tile() {
    const T: u64 = PAGE as u64;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for _ in 0..200 {
        let n = 2 + rnd(30) as usize;
        let pool = 4 + rnd(60) as usize;
        let mut sizes = Vec::new();
        let mut whole = Vec::new();
        let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
        for _ in 0..n {
            let count = 1 + rnd(8) as usize;
            let mut its: Vec<[usize; 2]> = Vec::new();
            for _ in 0..count {
                let page = [0, rnd(pool as u64) as usize];
                if !its.contains(&page) {
                    its.push(page);
                }
            }
            // Host copies larger or smaller than the title's pages.
            let tiles = (its.len() as u64 + rnd(4)).saturating_sub(1).max(1);
            sizes.push((tiles * T, T << rnd(2)));
            whole.push(rnd(4) == 0);
            pages_of.push(its);
        }
        let mut shares = vec![vec![false; n]; n];
        for i in 0..n {
            for j in 0..n {
                shares[i][j] = i != j && pages_of[i].iter().any(|p| pages_of[j].contains(p));
            }
        }
        let (offsets, maps, top) = tile_layout(&sizes, &whole, &pages_of, &shares);
        let mut on: Vec<Vec<usize>> = vec![Vec::new(); top as usize];
        for i in 0..n {
            if whole[i] {
                assert!(maps[i].is_none());
                assert_eq!(offsets[i] % sizes[i].1, 0, "a whole one keeps its alignment");
                for t in offsets[i] / T..(offsets[i] + sizes[i].0).div_ceil(T) {
                    on[t as usize].push(i);
                }
            } else {
                let map = maps[i].as_ref().unwrap();
                assert_eq!(map.len() as u64, sizes[i].0 / T, "every tile mapped");
                let mut seen = map.clone();
                seen.sort_unstable();
                seen.dedup();
                assert_eq!(seen.len(), map.len(), "no two of a member's tiles on one heap tile");
                for &t in map {
                    on[t as usize].push(i);
                }
            }
        }
        for there in &on {
            for &i in there {
                for &j in there {
                    assert!(i == j || shares[i][j], "members {i} and {j} share no page but a tile");
                }
            }
        }
    }
}

#[test]
fn a_reserved_texture_is_made_in_tiles_and_a_buffer_as_it_is() {
    let texture = D3D12_RESOURCE_DESC {
        Dimension: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 65536,
        ..Default::default()
    };
    assert_eq!(reserved_desc(&texture).Layout, D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE);
    assert_eq!(reserved_desc(&texture).Alignment, 0);
    let buffer = buffer_desc(1 << 16);
    assert_eq!(reserved_desc(&buffer).Layout, buffer.Layout);
}
