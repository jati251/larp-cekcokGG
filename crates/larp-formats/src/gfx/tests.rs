use std::collections::HashMap;

use super::{
    Change, Contour, DEFINE_SHAPE_3, DEFINE_SPRITE, DO_ABC, Depth, END, EXPORT_ASSETS, Edge,
    IMPORT_ASSETS, IMPORT_ASSETS_2, Movie, PLACE_OBJECT, PLACE_OBJECT_2, PLACE_OBJECT_3,
    Placement, Point, REMOVE_OBJECT_2, SHOW_FRAME, SYMBOL_CLASS, ShapeBody, Sprite, SpriteCopy,
    Tag, names_movie, shape, tags,
};

fn tag(code: u16, body: &[u8]) -> Vec<u8> {
    let mut bytes = ((code << 6) | u16::try_from(body.len()).unwrap())
        .to_le_bytes()
        .to_vec();
    bytes.extend(body);
    bytes
}

fn long_tag(code: u16, body: &[u8]) -> Vec<u8> {
    let mut bytes = ((code << 6) | 0x3F).to_le_bytes().to_vec();
    bytes.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
    bytes.extend(body);
    bytes
}

/// A movie: the magic, a version, the length, a frame rectangle of
/// 11-bit fields (7 bytes), a rate and a frame count, then the tags.
fn movie(tags: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = b"GFX\x0b\0\0\0\0".to_vec();
    bytes.extend([11 << 3, 0, 0, 0, 0, 0, 0]);
    bytes.extend([0, 30, 1, 0]);
    bytes.extend(tags.concat());
    let len = u32::try_from(bytes.len()).unwrap().to_le_bytes();
    bytes[4..8].copy_from_slice(&len);
    bytes
}

fn body(id: u16, bytes: &[u8]) -> ShapeBody {
    ShapeBody {
        id,
        bytes: bytes.to_vec(),
    }
}

fn point(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn lines(start: Point, to: &[Point]) -> Contour {
    Contour {
        start,
        edges: to.iter().map(|&to| Edge::Line(to)).collect(),
    }
}

/// The flags of each style change record of a written shape, decoded
/// apart from the writer: after the id, the bounds (`bounds_bytes` of
/// them) and 8 bytes of styles, records of one fill bit and no line
/// bits.
fn record_flags(body: &ShapeBody, bounds_bytes: usize) -> Vec<u32> {
    let bytes = &body.bytes;
    let mut at = (2 + bounds_bytes + 8) * 8;
    let mut take = |count: usize| {
        let mut value = 0;
        for _ in 0..count {
            value = (value << 1) | u32::from(bytes[at / 8] >> (7 - at % 8) & 1);
            at += 1;
        }
        value
    };
    let mut found = Vec::new();
    loop {
        if take(1) == 0 {
            let flags = take(5);
            if flags == 0 {
                return found;
            }
            found.push(flags);
            if flags & 1 != 0 {
                let width = take(5) as usize;
                take(2 * width);
            }
            take(usize::from(flags & 2 != 0) + usize::from(flags & 4 != 0));
        } else if take(1) == 1 {
            let width = take(4) as usize + 2;
            let both = take(1) == 1;
            take(if both { 2 * width } else { 1 + width });
        } else {
            let width = take(4) as usize + 2;
            take(4 * width);
        }
    }
}

#[test]
fn tags_with_short_and_long_headers_are_listed_up_to_the_end_tag() {
    let movie = movie(&[
        tag(DEFINE_SPRITE, &[1, 2, 3, 4]),
        long_tag(DEFINE_SHAPE_3, &[4, 5]),
        tag(END, &[]),
        tag(DEFINE_SPRITE, &[9]),
    ]);

    let parsed = Movie::parse(&movie).unwrap();

    // The first tag starts after 8 header bytes, 7 of the rectangle and 4
    // of the rate and the frame count.
    assert_eq!(parsed.first, 19);
    assert_eq!(
        parsed.tags,
        [
            Tag {
                code: DEFINE_SPRITE,
                start: 19,
                body: 21..25
            },
            Tag {
                code: DEFINE_SHAPE_3,
                start: 25,
                body: 31..33
            },
            Tag {
                code: END,
                start: 33,
                body: 35..35
            },
        ]
    );
}

#[test]
fn a_tag_past_its_range_is_refused() {
    let bytes = tag(DEFINE_SPRITE, &[1, 2, 3]);

    assert_eq!(tags(&bytes, 0..4), None);
    assert_eq!(tags(&bytes, 0..1), None);
    let huge = [0xFF, 0x09, 0xFF, 0xFF, 0xFF, 0xFF];
    assert_eq!(tags(&huge, 0..huge.len()), None);
}

#[test]
fn tag_ranges_may_be_empty_but_must_fit_the_input() {
    let bytes = tag(END, &[]);
    let end = bytes.len();

    assert_eq!(tags(&bytes, end..end), Some(vec![]));
    assert_eq!(tags(&bytes, end..0), None);
    assert_eq!(tags(&bytes, 0..end + 1), None);
}

#[test]
fn a_movie_with_a_truncated_frame_header_is_refused() {
    // Both file lengths match. The first rectangle lacks its four
    // 31-bit fields and the second movie lacks the last frame count byte.
    assert!(Movie::parse(b"GFX\x0b\x09\0\0\0\xf8").is_none());
    assert!(Movie::parse(b"GFX\x0b\x0c\0\0\0\0\0\0\0").is_none());
}

#[test]
fn bytes_that_are_no_movie_are_not_parsed() {
    let good = movie(&[tag(END, &[])]);
    let mut compressed = good.clone();
    compressed[..3].copy_from_slice(b"CFX");
    let mut wrong_length = good.clone();
    wrong_length[4] += 1;

    assert!(Movie::parse(&good).is_some());
    assert!(Movie::parse(&compressed).is_none());
    assert!(Movie::parse(&wrong_length).is_none());
    assert!(Movie::parse(b"GFX").is_none());
    assert!(Movie::parse(&[]).is_none());
}

#[test]
fn replacing_a_shape_keeps_every_other_tag_and_fixes_the_length() {
    let sprite = tag(DEFINE_SPRITE, &[1, 0, 1, 0]);
    let kept = tag(DEFINE_SHAPE_3, &[8, 0, 0xAA]);
    let original = movie(&[
        sprite.clone(),
        tag(DEFINE_SHAPE_3, &[7, 0, 0xAA]),
        kept.clone(),
        tag(END, &[]),
    ]);
    let new = [7, 0, 1, 2, 3, 4, 5];

    let replaced = Movie::parse(&original)
        .unwrap()
        .replace_shapes(&[body(7, &new)])
        .unwrap();

    let expected = movie(&[sprite, long_tag(DEFINE_SHAPE_3, &new), kept, tag(END, &[])]);
    assert_eq!(replaced, expected);
}

#[test]
fn a_body_that_names_no_shape_once_is_refused() {
    let twice = movie(&[
        tag(DEFINE_SHAPE_3, &[7, 0]),
        tag(DEFINE_SHAPE_3, &[7, 0]),
        tag(END, &[]),
    ]);
    let once = movie(&[tag(DEFINE_SHAPE_3, &[7, 0]), tag(END, &[])]);

    let twice = Movie::parse(&twice).unwrap();
    let once = Movie::parse(&once).unwrap();

    assert_eq!(twice.shape_counts(), &HashMap::from([(7, 2)]));
    assert_eq!(twice.replace_shapes(&[body(7, &[7, 0])]), None);
    assert_eq!(once.replace_shapes(&[body(8, &[8, 0])]), None);
    assert_eq!(
        once.replace_shapes(&[body(7, &[7, 0, 1]), body(7, &[7, 0, 2])]),
        None
    );
}

#[test]
fn a_shape_gives_its_bounds_and_solid_colour() {
    let point = |x, y| Point { x, y };
    let outline = Contour {
        start: point(-40, 10),
        edges: [point(300, 10), point(300, 700), point(-40, 10)]
            .map(Edge::Line)
            .to_vec(),
    };
    let written = shape(7, [1, 2, 3, 4], &[outline]).unwrap();
    // A gradient fill (type 0x10) has no one colour; a long count is
    // read past.
    let gradient = [&[8, 0, 0x08, 0][..], &[0xFF, 1, 0, 0x10]].concat();
    let long = [&[9, 0, 0x08, 0][..], &[0xFF, 1, 0, 0, 9, 8, 7, 6]].concat();
    let movie = movie(&[
        long_tag(DEFINE_SHAPE_3, &written.bytes),
        tag(DEFINE_SHAPE_3, &gradient),
        tag(DEFINE_SHAPE_3, &long),
        tag(END, &[]),
    ]);

    let parsed = Movie::parse(&movie).unwrap();

    let look = parsed.shape_look(7).unwrap();
    assert_eq!((look.low, look.high), (point(-40, 10), point(300, 700)));
    assert_eq!(look.rgba, Some([1, 2, 3, 4]));
    assert_eq!(parsed.shape_look(8).unwrap().rgba, None);
    assert_eq!(parsed.shape_look(9).unwrap().rgba, Some([9, 8, 7, 6]));
    assert_eq!(parsed.shape_look(10), None);
}

#[test]
fn a_shape_tag_too_short_for_an_id_names_no_shape() {
    // The empty shape's id would otherwise be read from the next tag's
    // header, which reads as 7.
    let movie = movie(&[tag(DEFINE_SHAPE_3, &[]), tag(END, &[0; 7])]);

    let parsed = Movie::parse(&movie).unwrap();

    assert!(parsed.shape_counts().is_empty());
    assert_eq!(parsed.replace_shapes(&[body(7, &[7, 0])]), None);
}

#[test]
fn a_sprite_lists_what_each_placement_does_frame_by_frame() {
    let own = [
        // Places character 0x0102 at depth 1, with a matrix.
        tag(PLACE_OBJECT_2, &[0b110, 1, 0, 2, 1, 0]),
        // Replaces the character at depth 1 with 0x0003.
        tag(PLACE_OBJECT_2, &[0b011, 1, 0, 3, 0]),
        // Places character 9 at depth 2 as a mask.
        tag(PLACE_OBJECT_2, &[0x46, 2, 0, 9, 0]),
        tag(SHOW_FRAME, &[]),
        // Moves the character at depth 1.
        tag(PLACE_OBJECT_2, &[0b101, 1, 0, 0]),
        tag(REMOVE_OBJECT_2, &[1, 0]),
        tag(PLACE_OBJECT_3, &[0, 0, 4, 0]),
        tag(END, &[]),
    ]
    .concat();
    let sprite = [&[5, 0, 2, 0][..], &own].concat();
    let movie = movie(&[tag(DEFINE_SPRITE, &sprite), tag(END, &[])]);

    let sprites = Movie::parse(&movie).unwrap().sprites();

    let at = |frame, depth, change| Placement {
        frame,
        depth: Depth(depth),
        change,
    };
    assert_eq!(
        sprites,
        Some(vec![Sprite {
            id: 5,
            placements: vec![
                at(0, 1, Change::Place(0x0102)),
                at(0, 1, Change::Replace(3)),
                at(0, 2, Change::Mask(9)),
                at(1, 1, Change::Modify),
                at(1, 1, Change::Remove),
                at(1, 4, Change::Unread),
            ],
        }])
    );
}

#[test]
fn a_placement_too_short_for_its_fields_is_refused() {
    // Names a character, but its body ends after the depth.
    let own = [tag(PLACE_OBJECT_2, &[0b10, 1, 0]), tag(END, &[])].concat();
    let sprite = [&[5, 0, 1, 0][..], &own].concat();
    let movie = movie(&[
        tag(DEFINE_SPRITE, &sprite),
        tag(PLACE_OBJECT_2, &[0b10, 1]),
        tag(END, &[]),
    ]);

    let parsed = Movie::parse(&movie).unwrap();

    assert_eq!(parsed.sprites(), None);
    assert_eq!(parsed.timeline(), None);
}

#[test]
fn a_sprite_without_a_complete_frame_count_cannot_be_read_or_copied() {
    let dest = movie(&[tag(END, &[])]);
    let dest = Movie::parse(&dest).unwrap();
    for body in [&[5, 0][..], &[5, 0, 1][..]] {
        let bytes = movie(&[tag(DEFINE_SPRITE, body), tag(END, &[])]);
        let parsed = Movie::parse(&bytes).unwrap();
        let copy = SpriteCopy {
            from: &parsed,
            sprite: 5,
            class: b"icons.Copy".to_vec(),
        };

        assert_eq!(parsed.sprites(), None);
        assert_eq!(dest.with_sprite_copies(&[copy], &[]), None);
    }
}

#[test]
fn a_sprite_copy_refuses_a_placement_too_short_for_its_character() {
    // The placement's character would otherwise be read from the next
    // tag's header, which reads as 7: the shape the movie defines.
    for placement in [
        tag(PLACE_OBJECT, &[]),
        tag(PLACE_OBJECT_2, &[]),
        tag(PLACE_OBJECT_2, &[0b10, 1, 0]),
        tag(PLACE_OBJECT_2, &[0b10, 1, 0, 7]),
    ] {
        let own = [placement, tag(END, &[0; 7])].concat();
        let sprite = [&[5, 0, 1, 0][..], &own].concat();
        let movie = movie(&[
            tag(DEFINE_SHAPE_3, &[7, 0, 0xAA]),
            tag(DEFINE_SPRITE, &sprite),
            tag(END, &[]),
        ]);
        let parsed = Movie::parse(&movie).unwrap();
        let copy = SpriteCopy {
            from: &parsed,
            sprite: 5,
            class: b"icons.Copy".to_vec(),
        };

        assert_eq!(parsed.sprites(), None);
        assert_eq!(parsed.with_sprite_copies(&[copy], &[]), None);
    }
}

#[test]
fn a_sprite_copy_brings_its_shapes_under_new_ids_before_the_first_frame() {
    let shape = tag(DEFINE_SHAPE_3, &[2, 0, 0xAA]);
    // Shape 2 placed twice, at depths 1 and 2, then the first one moved.
    let own = |shape: u8| {
        [
            tag(PLACE_OBJECT_2, &[0b10, 1, 0, shape, 0]),
            tag(PLACE_OBJECT, &[shape, 0, 2, 0]),
            tag(PLACE_OBJECT_2, &[0b101, 1, 0, 0]),
            tag(END, &[]),
        ]
        .concat()
    };
    let sprite = tag(DEFINE_SPRITE, &[&[3, 0, 1, 0][..], &own(2)].concat());
    let original = movie(&[
        shape.clone(),
        sprite.clone(),
        tag(SHOW_FRAME, &[]),
        tag(END, &[]),
    ]);
    let parsed = Movie::parse(&original).unwrap();
    let copy = SpriteCopy {
        from: &parsed,
        sprite: 3,
        class: b"icons.Copy".to_vec(),
    };
    let abc = [0xAB; 70];

    let copied = parsed.with_sprite_copies(&[copy], &abc).unwrap();

    // The shape is copied once as 4 and the sprite as 5, which the
    // tables name; a body of 63 bytes or more has a long header.
    let table = [&[1, 0, 5, 0][..], b"icons.Copy\0"].concat();
    let expected = movie(&[
        shape,
        sprite,
        tag(DEFINE_SHAPE_3, &[4, 0, 0xAA]),
        tag(DEFINE_SPRITE, &[&[5, 0, 1, 0][..], &own(4)].concat()),
        tag(EXPORT_ASSETS, &table),
        long_tag(DO_ABC, &abc),
        tag(SYMBOL_CLASS, &table),
        tag(SHOW_FRAME, &[]),
        tag(END, &[]),
    ]);
    assert_eq!(copied, expected);
}

#[test]
fn a_sprite_copy_of_anything_but_once_defined_shapes_is_refused() {
    let sprite = |id: u8, own: Vec<u8>| {
        let own = [own, tag(END, &[])].concat();
        tag(DEFINE_SPRITE, &[&[id, 0, 1, 0][..], &own].concat())
    };
    let movie = movie(&[
        tag(DEFINE_SHAPE_3, &[2, 0, 0xAA]),
        tag(DEFINE_SHAPE_3, &[7, 0]),
        tag(DEFINE_SHAPE_3, &[7, 0]),
        // Places a sprite, a shape defined twice, and with PlaceObject3.
        sprite(3, tag(PLACE_OBJECT_2, &[0b10, 1, 0, 6, 0])),
        sprite(4, tag(PLACE_OBJECT_2, &[0b10, 1, 0, 7, 0])),
        sprite(5, tag(PLACE_OBJECT_3, &[0b10, 0, 1, 0, 2, 0])),
        sprite(6, tag(PLACE_OBJECT_2, &[0b10, 1, 0, 2, 0])),
        tag(END, &[]),
    ]);
    let parsed = Movie::parse(&movie).unwrap();
    let copied = |sprite, class: &[u8]| {
        let copy = SpriteCopy {
            from: &parsed,
            sprite,
            class: class.to_vec(),
        };
        parsed.with_sprite_copies(&[copy], &[])
    };

    assert!(copied(6, b"icons.Copy").is_some());
    assert_eq!(copied(3, b"icons.Copy"), None);
    assert_eq!(copied(4, b"icons.Copy"), None);
    assert_eq!(copied(5, b"icons.Copy"), None);
    // No such sprite; a class name that would end its table entry early.
    assert_eq!(copied(8, b"icons.Copy"), None);
    assert_eq!(copied(6, b"icons\0Copy"), None);
}

#[test]
fn a_sprite_copy_takes_no_id_another_kind_of_character_has() {
    // A text field (`DefineEditText`) is character 4, the id after the
    // highest shape and sprite.
    let movie = movie(&[
        tag(DEFINE_SHAPE_3, &[2, 0, 0xAA]),
        tag(DEFINE_SPRITE, &[3, 0, 1, 0, 0, 0]),
        tag(37, &[4, 0, 0, 0, 0]),
        tag(END, &[]),
    ]);
    let parsed = Movie::parse(&movie).unwrap();
    let copy = SpriteCopy {
        from: &parsed,
        sprite: 3,
        class: b"icons.Copy".to_vec(),
    };

    let copied = parsed.with_sprite_copies(&[copy], &[]).unwrap();

    let copied = Movie::parse(&copied).unwrap();
    let sprites = copied.sprites().unwrap();
    assert_eq!(sprites.iter().map(|s| s.id).collect::<Vec<_>>(), [3, 5]);
    assert_eq!(copied.classes(), Some(vec![(5, &b"icons.Copy"[..])]));
}

#[test]
fn imported_and_exported_ids_are_reserved_without_becoming_classes() {
    for (code, prefix) in [
        (EXPORT_ASSETS, &b""[..]),
        (IMPORT_ASSETS, &b"icons.gfx\0"[..]),
        (IMPORT_ASSETS_2, &b"icons.gfx\0\x01\x00"[..]),
    ] {
        let table = [prefix, b"\x02\x00\x04\x00first\0\x07\x00second\0"].concat();
        let bytes = movie(&[
            tag(DEFINE_SPRITE, &[3, 0, 1, 0, 0, 0]),
            tag(code, &table),
            tag(END, &[]),
        ]);
        let parsed = Movie::parse(&bytes).unwrap();
        assert_eq!(parsed.classes(), Some(vec![]));
        let copy = SpriteCopy {
            from: &parsed,
            sprite: 3,
            class: b"icons.Copy".to_vec(),
        };
        let out = parsed.with_sprite_copies(&[copy], &[]).unwrap();
        let copied = Movie::parse(&out).unwrap();
        assert_eq!(copied.classes(), Some(vec![(8, &b"icons.Copy"[..])]));
        assert_eq!(copied.sprites().unwrap()[1].id, 8);
    }
}

#[test]
fn incomplete_dictionary_entries_cannot_supply_fresh_ids() {
    for broken in [
        tag(37, &[4]),
        tag(IMPORT_ASSETS, b"missing terminator"),
        tag(IMPORT_ASSETS_2, b"file\0\x01"),
        tag(IMPORT_ASSETS_2, b"file\0\x01\x00\x01\x00\x04\x00cut"),
        tag(EXPORT_ASSETS, b"\x01\x00\x04"),
    ] {
        let bytes = movie(&[broken, tag(END, &[])]);
        let parsed = Movie::parse(&bytes).unwrap();
        assert_eq!(parsed.with_sprite_copies(&[], &[]), None);
    }
}

#[test]
fn classes_are_read_name_by_name_and_a_cut_table_is_refused() {
    let table = [&[2, 0, 5, 0][..], b"first\0", &[6, 0], b"second\0"].concat();
    let good = movie(&[tag(SYMBOL_CLASS, &table), tag(END, &[])]);
    let cut = movie(&[tag(SYMBOL_CLASS, &table[..table.len() - 1]), tag(END, &[])]);

    assert_eq!(
        Movie::parse(&good).unwrap().classes(),
        Some(vec![(5, &b"first"[..]), (6, &b"second"[..])])
    );
    assert_eq!(Movie::parse(&cut).unwrap().classes(), None);
}

#[test]
fn a_clockwise_triangle_is_filled_with_style_zero() {
    let triangle = lines(point(0, 0), &[point(20, 0), point(0, 20), point(0, 0)]);

    let body = shape(7, [0xFF; 4], &[triangle]).unwrap();

    assert_eq!(body.id, 7);
    assert_eq!(
        body.bytes,
        [
            0x07, 0x00, // the id
            0x30, 0x0A, 0x00, 0xA0, // bounds 0..20 by 0..20 in 6-bit fields
            0x01, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
            0x10, // one solid fill, one fill bit
            0x0C, 0x27, 0x4A, 0x80, 0x69, 0xB1, 0x4D, 0x20, 0x58,
            0x00, // move, three lines, end
        ]
    );
}

#[test]
fn a_curve_is_written_as_a_control_and_an_anchor_delta() {
    let leaf = Contour {
        start: point(10, 10),
        edges: vec![
            Edge::Curve {
                control: point(30, 10),
                to: point(30, 30),
            },
            Edge::Line(point(10, 10)),
        ],
    };

    let body = shape(1, [0, 0, 0, 0xFF], &[leaf]).unwrap();

    assert_eq!(
        body.bytes,
        [
            0x01, 0x00, // the id
            0x31, 0x4F, 0x14, 0xF0, // bounds 10..30 by 10..30 in 6-bit fields
            0x01, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00,
            0x10, // one solid fill, one fill bit
            0x0C, 0xAA, 0x56, 0x45, 0x00, 0x01, 0x4D, 0x36, 0x58,
            0x00, // move, a curve, a line, end
        ]
    );
}

#[test]
fn only_the_first_contour_sets_the_fill_and_every_contour_moves() {
    let triangle = lines(point(0, 0), &[point(0, 20), point(20, 0), point(0, 0)]);
    let outer = lines(
        point(0, 0),
        &[point(0, 40), point(40, 40), point(40, 0), point(0, 0)],
    );
    let hole = lines(
        point(10, 10),
        &[point(30, 10), point(30, 30), point(10, 30), point(10, 10)],
    );

    let triangle = shape(1, [0; 4], &[triangle]).unwrap();
    let ring = shape(2, [0; 4], &[hole, outer]).unwrap();

    // Bounds of 6-bit fields take 4 bytes, of 7-bit fields 5.
    assert_eq!(record_flags(&triangle, 4), [0b00011]);
    assert_eq!(record_flags(&ring, 5), [0b00011, 0b00001]);
}

#[test]
fn a_movie_with_a_button_says_so() {
    let plain = movie(&[tag(END, &[])]);
    let with_button = movie(&[tag(34, &[1, 0, 0, 0, 0, 0]), tag(END, &[])]);

    assert!(!Movie::parse(&plain).unwrap().defines_buttons());
    assert!(Movie::parse(&with_button).unwrap().defines_buttons());
}

#[test]
fn an_outline_moves_into_other_points() {
    let contour = lines(point(1, 2), &[point(3, 4), point(1, 2)]);

    let moved = contour.map(|p| [f64::from(p.x) / 2.0, f64::from(p.y)]);

    assert_eq!(moved.start, [0.5, 2.0]);
    assert_eq!(
        moved.edges,
        [Edge::Line([1.5, 4.0]), Edge::Line([0.5, 2.0])]
    );
    assert_eq!(
        moved.points().collect::<Vec<_>>(),
        [[0.5, 2.0], [1.5, 4.0], [1.5, 4.0], [0.5, 2.0], [0.5, 2.0]]
    );
}

#[test]
fn a_shape_without_contours_is_empty() {
    let body = shape(0x0102, [0, 0, 0, 0xFF], &[]).unwrap();

    assert_eq!(
        body.bytes,
        [
            0x02, 0x01, 0x08, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x10, 0x00
        ]
    );
}

#[test]
fn an_edge_too_long_for_its_record_is_refused() {
    let long = lines(point(0, 0), &[point(1 << 16, 0), point(0, 0)]);
    let far = lines(
        point(i32::MAX, 0),
        &[point(i32::MIN, 0), point(i32::MAX, 0)],
    );

    assert_eq!(shape(1, [0; 4], &[long]), None);
    assert_eq!(shape(1, [0; 4], &[far]), None);
}

#[test]
fn a_contour_that_does_not_end_where_it_starts_is_refused() {
    let open = lines(point(0, 0), &[point(20, 0), point(0, 20)]);
    let empty = lines(point(0, 0), &[]);

    assert_eq!(shape(1, [0; 4], &[open]), None);
    assert_eq!(shape(1, [0; 4], &[empty]), None);
}

#[test]
fn a_header_names_a_movie_of_its_own_length() {
    let header = *b"GFX\x0b\x20\0\0\0";

    assert!(names_movie(&header, 32));
    assert!(!names_movie(&header, 31));
    assert!(!names_movie(b"CFX\x0b\x20\0\0\0", 32));
}
