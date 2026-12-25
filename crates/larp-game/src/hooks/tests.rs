use super::*;

#[test]
fn photo_layout_sites_call_the_same_retail_initializer() {
    let copy = retail().copy_back.unwrap();
    assert_eq!(copy.calls.linear_layout_init, 0x1F7_A220);
    assert_eq!(copy.linear_layout_inits.map(|s| s.rva), [0x249_ABBA, 0x249_C28C, 0x249_C75B]);
    for site in copy.linear_layout_inits {
        assert_eq!(site.bytes[0], 0xE8);
        let delta = i32::from_le_bytes(site.bytes[1..].try_into().unwrap());
        assert_eq!((site.rva + 5).checked_add_signed(delta as isize), Some(copy.calls.linear_layout_init));
    }
    assert_eq!(copy.query_read.rva, 0x149_1356);
    assert!(hooks(&retail().blake3[..63]).and_then(|h| h.copy_back).is_none());
}

#[test]
fn instance_list_requires_the_complete_retail_hash() {
    let hash = retail().blake3;
    let list = hooks(hash).unwrap().instance_list.unwrap();
    assert!(hooks(&hash[..63]).is_none());
    assert!(hooks(&format!("{hash}0")).is_none());
    assert!(hooks(&format!("0{}", &hash[1..])).is_none());
    assert_eq!(list.add.rva, 0x25E_6310);
    assert_eq!(list.add.entry, [0x56, 0x57, 0x53, 0xB8, 32, 0, 0, 0]);
    assert!(list.add.rip_relative.is_empty());
    assert_eq!(list.end_at - list.first, 47_500 * 32);
}

#[test]
fn weather_hook_table_is_consistent() {
    let w = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
        .and_then(|h| h.weather)
        .expect("the build's weather entry");

    let p = w.overtime_persist_patch;
    assert_eq!(p.old, &[0x41, 0xB0, 0x01]);
    assert_eq!(p.new, &[0x41, 0x88, 0xD8]);
    assert_eq!(p.old.len(), p.new.len());
    assert_eq!(p.old[0], p.new[0]);
    assert!(p.rva != 0);

    let disp = i32::from_le_bytes(w.clear_weather_persist.entry[2..6].try_into().unwrap()) as isize;
    let target = (w.clear_weather_persist.rva + 6).wrapping_add_signed(disp);
    assert_eq!(target, w.globals.force_type_idx);

    let disp = i32::from_le_bytes(w.get_prev_day_pattern.entry[5..9].try_into().unwrap()) as isize;
    let target = (w.get_prev_day_pattern.rva + 9).wrapping_add_signed(disp);
    assert_eq!(target, w.globals.weather_sets_ptr);

    let sites = [
        ("clear_weather_persist", w.clear_weather_persist),
        ("reset_weather_overrides", w.reset_weather_overrides),
        ("find_weather_in_season", w.find_weather_in_season),
        ("handoff_to_dynamic", w.handoff_to_dynamic),
        ("eval_offset_hours", w.eval_offset_hours),
        ("get_prev_day_pattern", w.get_prev_day_pattern),
        ("update_dynamic", w.update_dynamic),
        ("update_overtime", w.update_overtime),
        ("weather_clock_save", w.weather_clock_save),
        ("weather_clock_load", w.weather_clock_load),
    ];
    let mut rvas = vec![p.rva];
    for (name, f) in sites {
        assert!(!f.entry.is_empty(), "{name}: no entry pattern");
        assert!(f.rva != 0, "{name}: no offset");
        for &off in f.rip_relative {
            assert!(off + 4 <= f.entry.len(), "{name}: RIP-relative read at {off} past entry");
        }
        rvas.push(f.rva);
    }
    let named = rvas.len();
    rvas.sort_unstable();
    rvas.dedup();
    assert_eq!(rvas.len(), named, "two hook sites share one offset");
    assert_eq!(named, 11, "the table names eleven sites");
}

/// Each aim vignette guard ends in the short `jne` that becomes a `jmp`.
#[test]
fn the_aim_vignette_guards_end_in_a_short_jne() {
    let p = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
        .and_then(|h| h.aim_vignette)
        .expect("the build's entry");
    assert_eq!(p.jumps(), [0x49_6ab6, 0x49_6b51]);
    for ((rva, bytes), jump) in p.guards.into_iter().zip(p.jumps()) {
        assert_eq!(bytes[bytes.len() - 2], 0x75, "a jne rel8");
        assert!(bytes[bytes.len() - 1] < 0x80, "a jump forward, over the block");
        assert_eq!(rva + bytes.len() - 2, jump);
    }
}

/// The turn limit is one `ja rel32` made nops of the same length: the way
/// of a slow turn, with nothing else in the function moved.
#[test]
fn the_turn_limit_is_a_ja_made_nops_of_its_length() {
    for h in HOOKS {
        let Some(l) = h.turn_limit else { continue };
        assert_eq!(l.old.len(), l.new.len());
        assert_eq!(l.old[..2], [0x0F, 0x87], "a ja rel32");
        assert!(l.new.iter().all(|&b| b == 0x90));
    }
    let l = hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93")
        .and_then(|h| h.turn_limit)
        .expect("1.0.2.1 turn_limit entry");
    assert_eq!(l.rva, 0x87_52D4);
    assert_eq!(l.old, [0x0F, 0x87, 0x26, 0x03, 0x00, 0x00]);
}

#[test]
fn the_audio_mix_unlock_is_a_je_to_the_unlocking_exit() {
    let p = retail().audio_mix_unlock.expect("1.0.2.1 audio_mix_unlock entry");
    assert_eq!(p.rva, 0x526_7747);
    let target = |bytes: &[u8]| {
        assert_eq!(bytes.len(), 6);
        assert_eq!(bytes[..2], [0x0F, 0x84], "je rel32");
        let disp = i32::from_le_bytes(bytes[2..].try_into().unwrap());
        (p.rva + 6).wrapping_add_signed(disp as isize)
    };
    assert_eq!(target(p.old), 0x526_7CFB);
    assert_eq!(target(p.new), 0x526_7C7F);
    assert!(hooks(&"0".repeat(64)).and_then(|h| h.audio_mix_unlock).is_none());
}

fn retail() -> &'static Hooks {
    hooks("b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93").unwrap()
}

#[test]
fn range_allocator_rejects_indices_from_the_lower_head_through_ffff() {
    let r = retail().range_allocator.unwrap();
    let p = r.is_free_node_head;
    assert_eq!(p.rva + 7, 0xAD_52E2);
    assert_eq!(p.old[..3], [0x66, 0x39, 0x0D], "cmp word [rip+disp32], cx");
    let disp = i32::from_le_bytes(p.old[3..7].try_into().unwrap()) as isize;
    assert_eq!((p.rva + 7).wrapping_add_signed(disp), r.head_a);
    assert_eq!(p.new[..7], p.old[..7]);
    assert_eq!(p.old[7..], [0x74, 0x0A], "je short");
    assert_eq!(p.new[7..], [0x76, 0x0A], "jbe short to the same rejection path");
}

#[test]
fn range_allocator_uses_the_slot_entry_and_its_own_recursive_lock() {
    let r = retail().range_allocator.unwrap();
    let f = r.slot_ensure;
    assert_eq!(f.rva, 0xBC_0380);
    assert_eq!(
        f.entry,
        [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x41, 0x8B, 0x68, 0x04, 0x4C, 0x89, 0xC7]
    );
    assert!(f.rip_relative.is_empty());
    let pager = retail().stream_pager.unwrap();
    assert_eq!(r.lock_object, 0x76B_8E70);
    assert_ne!(r.lock_object, pager.lock);
    assert_eq!((r.lock.rva, r.unlock.rva), (pager.lock_fn, pager.unlock_fn));
}

#[test]
fn range_allocator_globals_match_the_retail_initializer() {
    let r = retail().range_allocator.unwrap();
    assert_eq!(r.capacity, 0x908_F01C);
    assert_eq!(r.watermark, r.capacity + 0x12);
    assert_eq!(r.head_a, r.capacity + 0x14);
    assert_eq!(r.head_b, r.capacity + 0x16);
}
