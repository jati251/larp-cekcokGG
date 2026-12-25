//! Scaleform GFx movies: the `GFX` container around a SWF tag stream.
//!
//! Reads an uncompressed movie's shapes, sprites, placements and class
//! names, writes solid vector shapes, and builds a copy of a movie with some
//! of its shapes replaced. It does not read compressed (`CFX`) movies, and it
//! does not interpret scripts, fonts, bitmaps or placement matrices.

use std::collections::HashMap;
use std::ops::Range;

/// Tag codes of the SWF tag stream.
const END: u16 = 0;
const SHOW_FRAME: u16 = 1;
const PLACE_OBJECT: u16 = 4;
const REMOVE_OBJECT: u16 = 5;
const DEFINE_BUTTON: u16 = 7;
const DEFINE_BUTTON_2: u16 = 34;
const PLACE_OBJECT_2: u16 = 26;
const REMOVE_OBJECT_2: u16 = 28;
const DEFINE_SHAPE_3: u16 = 32;
const DEFINE_SPRITE: u16 = 39;
const PLACE_OBJECT_3: u16 = 70;
const SYMBOL_CLASS: u16 = 76;
const EXPORT_ASSETS: u16 = 56;
const IMPORT_ASSETS: u16 = 57;
const IMPORT_ASSETS_2: u16 = 71;
const DO_ABC: u16 = 82;
/// SWF tags that define one character with its id first in the body: shapes,
/// bitmaps, buttons, fonts, texts, sounds, sprites, morph shapes, video
/// streams and binary data.
const DEFINES_CHARACTER: [u16; 25] = [
    2, 6, 7, 10, 11, 14, 20, 21, 22, 32, 33, 34, 35, 36, 37, 39, 46, 48, 60, 75, 83, 84, 87, 90, 91,
];

/// A tag header's length field when the real length follows as a `u32`.
const LONG_TAG: u16 = 0x3F;
/// `PlaceObject2` flags: the placement changes the character at its depth,
/// and it names a character.
const PLACE_MOVES: u8 = 1;
const PLACE_NAMES_CHARACTER: u8 = 2;
/// A `PlaceObject2` flag: the placed character is a mask over deeper ones.
const PLACE_CLIPS: u8 = 0x40;
/// Style change flags of a shape record.
const MOVE_TO: u32 = 0b00001;
const FILL_STYLE_0: u32 = 0b00010;
/// The bytes of a movie's header: `GFX`, a version and the movie's length.
pub const HEADER_BYTES: usize = 8;
/// The widest signed field a shape's bounds or a move can have, bits.
const WIDEST_FIELD_BITS: u32 = 31;
/// The widest signed delta an edge can have, bits (a 4-bit count plus 2).
const WIDEST_EDGE_BITS: u32 = 17;

/// A position in twips (a twentieth of a pixel), y down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// One edge of a contour, from where the previous one ended, in points of
/// some kind `P` (twips for a shape).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge<P = Point> {
    Line(P),
    /// A quadratic curve.
    Curve {
        control: P,
        to: P,
    },
}

impl<P: Copy> Edge<P> {
    /// The edge's control and end; a line's control is its end.
    pub fn points(self) -> [P; 2] {
        match self {
            Self::Line(to) => [to, to],
            Self::Curve { control, to } => [control, to],
        }
    }

    /// The same edge with every point moved by `place`.
    pub fn map<Q>(self, place: impl Fn(P) -> Q) -> Edge<Q> {
        match self {
            Self::Line(to) => Edge::Line(place(to)),
            Self::Curve { control, to } => Edge::Curve {
                control: place(control),
                to: place(to),
            },
        }
    }
}

/// One closed outline, in points of some kind `P` (twips for a shape).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contour<P = Point> {
    pub start: P,
    pub edges: Vec<Edge<P>>,
}

impl<P: Copy> Contour<P> {
    /// Its start, then each edge's control and end.
    pub fn points(&self) -> impl Iterator<Item = P> + '_ {
        std::iter::once(self.start).chain(self.edges.iter().flat_map(|edge| edge.points()))
    }

    /// The same outline with every point moved by `place`.
    pub fn map<Q>(&self, place: impl Fn(P) -> Q) -> Contour<Q> {
        Contour {
            start: place(self.start),
            edges: self.edges.iter().map(|edge| edge.map(&place)).collect(),
        }
    }

    /// Whether its last edge ends where it starts.
    fn closed(&self) -> bool
    where
        P: PartialEq,
    {
        self.edges
            .last()
            .is_some_and(|edge| edge.points()[1] == self.start)
    }
}

/// The body of a `DefineShape3` tag, made by [`shape`]. It carries the id
/// of the shape it defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapeBody {
    id: u16,
    bytes: Vec<u8>,
}

/// What one placement tag does at its depth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// A character placed at a free depth.
    Place(u16),
    /// A character placed at a free depth as a mask over deeper ones.
    Mask(u16),
    /// The character at the depth replaced by this one.
    Replace(u16),
    /// The character at the depth moved or recoloured.
    Modify,
    /// The character at the depth removed.
    Remove,
    /// A placement this module does not read (`PlaceObject3`).
    Unread,
}

/// A depth of a timeline: deeper characters are drawn first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Depth(pub u16);

/// One placement tag of a timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    /// The frame it is in, counted from 0.
    pub frame: u16,
    pub depth: Depth,
    pub change: Change,
}

/// A sprite and its own timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sprite {
    pub id: u16,
    pub placements: Vec<Placement>,
}

/// One tag of a tag stream: its code, where its header starts and its body.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Tag {
    code: u16,
    start: usize,
    body: Range<usize>,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// SymbolClass, ExportAssets and the two import tags share this table.
fn character_names<'a>(body: &'a [u8], mut visit: impl FnMut(u16, &'a [u8])) -> Option<()> {
    let mut rest = body.get(2..)?;
    for _ in 0..u16_at(body, 0)? {
        let id = u16_at(rest, 0)?;
        let named = rest.get(2..)?;
        let end = named.iter().position(|&byte| byte == 0)?;
        visit(id, named.get(..end)?);
        rest = named.get(end + 1..)?;
    }
    Some(())
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

/// The tags in `range` of `bytes`, up to and including the first end tag.
/// `None` when `range` is inverted or out of bounds, or a tag runs past it.
fn tags(bytes: &[u8], range: Range<usize>) -> Option<Vec<Tag>> {
    // Check the whole range even if an End tag stops the walk early (pLexiiCoGrapher, #1397).
    if range.start > range.end || range.end > bytes.len() {
        return None;
    }
    let mut found = Vec::new();
    let mut at = range.start;
    while at < range.end {
        let head = u16_at(bytes, at)?;
        let code = head >> 6;
        let (body, len) = match head & LONG_TAG {
            LONG_TAG => (
                at.checked_add(6)?,
                usize::try_from(u32_at(bytes, at.checked_add(2)?)?).ok()?,
            ),
            short => (at.checked_add(2)?, usize::from(short)),
        };
        let end = body.checked_add(len).filter(|&end| end <= range.end)?;
        found.push(Tag {
            code,
            start: at,
            body: body..end,
        });
        if code == END {
            break;
        }
        at = end;
    }
    Some(found)
}

/// The placements among `tags` of `bytes`, frame by frame. `None` when a
/// placement's body is too short for its fields.
fn placements(bytes: &[u8], tags: &[Tag]) -> Option<Vec<Placement>> {
    let mut found = Vec::new();
    let mut frame = 0u16;
    for tag in tags {
        let body = bytes.get(tag.body.clone())?;
        let (depth, change) = match tag.code {
            SHOW_FRAME => {
                frame = frame.saturating_add(1);
                continue;
            }
            // A character, then a depth.
            PLACE_OBJECT => (u16_at(body, 2)?, Change::Place(u16_at(body, 0)?)),
            // Flags, a depth, then the character when the flags name one.
            PLACE_OBJECT_2 => {
                let flags = *body.first()?;
                let moves = flags & PLACE_MOVES != 0;
                let change = match (moves, flags & PLACE_NAMES_CHARACTER != 0) {
                    (false, true) if flags & PLACE_CLIPS != 0 => Change::Mask(u16_at(body, 3)?),
                    (false, true) => Change::Place(u16_at(body, 3)?),
                    (true, true) => Change::Replace(u16_at(body, 3)?),
                    (_, false) => Change::Modify,
                };
                (u16_at(body, 1)?, change)
            }
            // Two bytes of flags, then a depth.
            PLACE_OBJECT_3 => (u16_at(body, 2)?, Change::Unread),
            // A character, then a depth; or the depth alone.
            REMOVE_OBJECT => (u16_at(body, 2)?, Change::Remove),
            REMOVE_OBJECT_2 => (u16_at(body, 0)?, Change::Remove),
            _ => continue,
        };
        found.push(Placement {
            frame,
            depth: Depth(depth),
            change,
        });
    }
    Some(found)
}

/// Whether `header` starts an uncompressed movie `len` bytes long.
#[must_use]
pub fn names_movie(header: &[u8; HEADER_BYTES], len: usize) -> bool {
    let [b'G', b'F', b'X', _, length @ ..] = *header else {
        return false;
    };
    usize::try_from(u32::from_le_bytes(length)).is_ok_and(|length| length == len)
}

/// An uncompressed movie with its top-level tags listed.
pub struct Movie<'a> {
    bytes: &'a [u8],
    /// Where the first tag starts, after the header.
    first: usize,
    tags: Vec<Tag>,
    /// How many `DefineShape3` tags define each shape id.
    shape_counts: HashMap<u16, usize>,
}

impl<'a> Movie<'a> {
    /// Lists the tags of `bytes`. `None` when they are not an uncompressed
    /// movie, the length in the header is not theirs, or a tag runs past
    /// the end.
    #[must_use]
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if !names_movie(bytes.first_chunk()?, bytes.len()) {
            return None;
        }
        // The frame rectangle: a 5-bit field width, then four fields; the
        // frame rate and the frame count follow it.
        let field_bits = usize::from(bytes.get(8)? >> 3);
        let first = 8 + (5 + 4 * field_bits).div_ceil(8) + 4;
        let tags = tags(bytes, first..bytes.len())?;
        let mut shape_counts = HashMap::new();
        let shapes = tags.iter().filter(|tag| tag.code == DEFINE_SHAPE_3);
        for id in shapes.filter_map(|tag| u16_at(bytes.get(tag.body.clone())?, 0)) {
            *shape_counts.entry(id).or_insert(0) += 1;
        }
        Some(Self {
            bytes,
            first,
            tags,
            shape_counts,
        })
    }

    fn bodies(&self, code: u16) -> impl Iterator<Item = &'a [u8]> {
        let bytes = self.bytes;
        self.tags
            .iter()
            .filter(move |tag| tag.code == code)
            .filter_map(move |tag| bytes.get(tag.body.clone()))
    }

    /// How many `DefineShape3` tags define each shape id.
    #[must_use]
    pub fn shape_counts(&self) -> &HashMap<u16, usize> {
        &self.shape_counts
    }

    /// The bounds and the first fill of the shape `id`, when one
    /// `DefineShape3` defines it and its fields can be read.
    #[must_use]
    pub fn shape_look(&self, id: u16) -> Option<ShapeLook> {
        if self.shape_counts.get(&id) != Some(&1) {
            return None;
        }
        let body = self
            .bodies(DEFINE_SHAPE_3)
            .find(|body| u16_at(body, 0) == Some(id))?;
        look(body.get(2..)?)
    }

    /// Whether the movie defines buttons, whose records place characters
    /// this module does not read.
    #[must_use]
    pub fn defines_buttons(&self) -> bool {
        self.tags
            .iter()
            .any(|tag| matches!(tag.code, DEFINE_BUTTON | DEFINE_BUTTON_2))
    }

    /// The placements of the movie's own timeline. `None` when one is too
    /// short for its fields.
    #[must_use]
    pub fn timeline(&self) -> Option<Vec<Placement>> {
        placements(self.bytes, &self.tags)
    }

    /// The movie's sprites: an id, a frame count, then tags of their own.
    /// `None` when a sprite's tags run past its body or a placement is too
    /// short.
    #[must_use]
    pub fn sprites(&self) -> Option<Vec<Sprite>> {
        self.bodies(DEFINE_SPRITE)
            .map(|body| {
                let own = tags(body, 4..body.len())?;
                Some(Sprite {
                    id: u16_at(body, 0)?,
                    placements: placements(body, &own)?,
                })
            })
            .collect()
    }

    /// Class names from SymbolClass, without their NUL terminators.
    /// Import and export names are not classes. A truncated table returns None.
    #[must_use]
    pub fn classes(&self) -> Option<Vec<(u16, &'a [u8])>> {
        let mut found = Vec::new();
        for body in self.bodies(SYMBOL_CLASS) {
            character_names(body, |id, name| found.push((id, name)))?;
        }
        Some(found)
    }

    /// A copy of the movie in which each body replaces the shape it names,
    /// and every other tag is as it was. `None` when two bodies name one
    /// shape, or a body names no `DefineShape3` or more than one.
    #[must_use]
    pub fn replace_shapes(&self, bodies: &[ShapeBody]) -> Option<Vec<u8>> {
        let counts = &self.shape_counts;
        let mut by_id = HashMap::with_capacity(bodies.len());
        for body in bodies {
            if counts.get(&body.id) != Some(&1) || by_id.insert(body.id, body).is_some() {
                return None;
            }
        }
        let mut out = Vec::with_capacity(self.bytes.len());
        out.extend(self.bytes.get(..self.first)?);
        for tag in &self.tags {
            let id = (tag.code == DEFINE_SHAPE_3)
                .then(|| u16_at(self.bytes.get(tag.body.clone())?, 0))
                .flatten();
            match id.and_then(|id| by_id.get(&id)) {
                Some(body) => {
                    out.extend(((DEFINE_SHAPE_3 << 6) | LONG_TAG).to_le_bytes());
                    out.extend(u32::try_from(body.bytes.len()).ok()?.to_le_bytes());
                    out.extend(&body.bytes);
                }
                None => out.extend(self.bytes.get(tag.start..tag.body.end)?),
            }
        }
        let len = u32::try_from(out.len()).ok()?.to_le_bytes();
        out.get_mut(4..8)?.copy_from_slice(&len);
        Some(out)
    }

    /// The body of the one top-level tag with `code` whose body starts with
    /// the character `id`; `None` when there is none or more than one.
    fn defined(&self, code: u16, id: u16) -> Option<&'a [u8]> {
        let mut found = self.bodies(code).filter(|body| u16_at(body, 0) == Some(id));
        let body = found.next()?;
        found.next().is_none().then_some(body)
    }

    /// Reserve ids for direct definitions and for every named asset, including
    /// imports that have no local definition or associated class.
    fn highest_character(&self) -> Option<u16> {
        let mut highest = 0;
        for tag in &self.tags {
            let body = self.bytes.get(tag.body.clone())?;
            let table = match tag.code {
                SYMBOL_CLASS | EXPORT_ASSETS => body,
                IMPORT_ASSETS | IMPORT_ASSETS_2 => {
                    // Both begin with a NUL-terminated URL. ImportAssets2 has
                    // two reserved bytes between the URL and the count.
                    let start = body.iter().position(|&byte| byte == 0)? + 1;
                    let reserved = if tag.code == IMPORT_ASSETS_2 { 2 } else { 0 };
                    body.get(start + reserved..)?
                }
                code if DEFINES_CHARACTER.contains(&code) => {
                    highest = highest.max(u16_at(body, 0)?);
                    continue;
                }
                _ => continue,
            };
            character_names(table, |id, _| highest = highest.max(id))?;
        }
        Some(highest)
    }

    /// A copy of the movie that also defines a copy of each sprite of
    /// `copies` (and of the shapes it places) under new character ids,
    /// exported under its class name, with `abc` (a `DoABC` body, as
    /// [`crate::abc::Abc`] makes) defining those classes. The new tags
    /// go before the first `ShowFrame` (or the end, in a movie without
    /// one); every other tag is as it was. `None`
    /// when a sprite is not one `DefineSprite` of its movie, places anything
    /// but shapes each defined once there, uses `PlaceObject3`, or the ids
    /// run out.
    #[must_use]
    pub fn with_sprite_copies(&self, copies: &[SpriteCopy], abc: &[u8]) -> Option<Vec<u8>> {
        let mut next = self.highest_character()?.checked_add(1)?;
        let mut take = || {
            let id = next;
            next = next.checked_add(1)?;
            Some(id)
        };
        let mut added = Vec::new();
        let mut names: Vec<(u16, &[u8])> = Vec::with_capacity(copies.len());
        for copy in copies {
            let from = copy.from;
            let body = from.defined(DEFINE_SPRITE, copy.sprite)?;
            let mut sprite = body.to_vec();
            let mut renamed: HashMap<u16, u16> = HashMap::new();
            for tag in tags(body, 4..body.len())? {
                // The tag's own bytes: a field past them is the next tag's.
                let own = body.get(tag.body.clone())?;
                let offset = match tag.code {
                    PLACE_OBJECT => 0,
                    PLACE_OBJECT_2 if own.first()? & PLACE_NAMES_CHARACTER != 0 => 3,
                    PLACE_OBJECT_2 => continue,
                    PLACE_OBJECT_3 | DEFINE_BUTTON | DEFINE_BUTTON_2 => return None,
                    _ => continue,
                };
                let shape = u16_at(own, offset)?;
                let at = tag.body.start + offset;
                let new = match renamed.get(&shape) {
                    Some(&new) => new,
                    None => {
                        let shape_body = from.defined(DEFINE_SHAPE_3, shape)?;
                        let new = take()?;
                        let mut copied = shape_body.to_vec();
                        copied.get_mut(..2)?.copy_from_slice(&new.to_le_bytes());
                        added.extend(tag_bytes(DEFINE_SHAPE_3, &copied)?);
                        renamed.insert(shape, new);
                        new
                    }
                };
                sprite
                    .get_mut(at..at + 2)?
                    .copy_from_slice(&new.to_le_bytes());
            }
            let id = take()?;
            sprite.get_mut(..2)?.copy_from_slice(&id.to_le_bytes());
            added.extend(tag_bytes(DEFINE_SPRITE, &sprite)?);
            names.push((id, &copy.class));
        }
        let mut table = u16::try_from(names.len()).ok()?.to_le_bytes().to_vec();
        for (id, name) in &names {
            if name.contains(&0) {
                return None;
            }
            table.extend(id.to_le_bytes());
            table.extend(*name);
            table.push(0);
        }
        added.extend(tag_bytes(EXPORT_ASSETS, &table)?);
        added.extend(tag_bytes(DO_ABC, abc)?);
        added.extend(tag_bytes(SYMBOL_CLASS, &table)?);

        // Before the first frame ends; a movie of one frame may not say so.
        let show_frame = self
            .tags
            .iter()
            .find(|tag| tag.code == SHOW_FRAME)
            .or_else(|| self.tags.iter().find(|tag| tag.code == END))?
            .start;
        let mut out = Vec::with_capacity(self.bytes.len() + added.len());
        out.extend(self.bytes.get(..show_frame)?);
        out.extend(added);
        out.extend(self.bytes.get(show_frame..)?);
        let len = u32::try_from(out.len()).ok()?.to_le_bytes();
        out.get_mut(4..8)?.copy_from_slice(&len);
        Some(out)
    }
}

/// A sprite of a movie, to copy into another one under a class name
/// ([`Movie::with_sprite_copies`]).
pub struct SpriteCopy<'m, 'a> {
    pub from: &'m Movie<'a>,
    pub sprite: u16,
    /// The full class name, package and all, without a NUL.
    pub class: Vec<u8>,
}

/// A whole tag: its header, long when the body needs it, then `body`.
fn tag_bytes(code: u16, body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(body.len() + 6);
    if body.len() < usize::from(LONG_TAG) {
        out.extend(((code << 6) | u16::try_from(body.len()).ok()?).to_le_bytes());
    } else {
        out.extend(((code << 6) | LONG_TAG).to_le_bytes());
        out.extend(u32::try_from(body.len()).ok()?.to_le_bytes());
    }
    out.extend(body);
    Some(out)
}

/// A defined shape seen from outside: its bounds in twips, and the colour
/// of its first fill style when that fill is solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeLook {
    /// The left and top edges.
    pub low: Point,
    /// The right and bottom edges.
    pub high: Point,
    pub rgba: Option<[u8; 4]>,
}

/// A shape's look from the bytes after its id: the bounds (a 5-bit field
/// width, then x min, x max, y min, y max), then the fill styles (a count,
/// `0xFF` and a `u16` for a long one; a solid one is a type 0 and RGBA).
fn look(bytes: &[u8]) -> Option<ShapeLook> {
    let width = u32::from(*bytes.first()? >> 3);
    let field = |index: u32| -> Option<i32> {
        let start = 5 + index * width;
        let mut value = 0u32;
        for bit in start..start + width {
            let byte = *bytes.get(usize::try_from(bit / 8).ok()?)?;
            value = (value << 1) | u32::from((byte >> (7 - bit % 8)) & 1);
        }
        // Sign-extended from the field's top bit; a field of no bits is 0.
        let unused = 32 - width.max(1);
        Some((value << unused).cast_signed() >> unused)
    };
    let [left, right, top, bottom] = [field(0)?, field(1)?, field(2)?, field(3)?];
    let mut at = usize::try_from((5 + 4 * width).div_ceil(8)).ok()?;
    let count = match *bytes.get(at)? {
        0xFF => {
            at += 2;
            u16_at(bytes, at - 1)?
        }
        short => u16::from(short),
    };
    let rgba = match (count, bytes.get(at + 1)) {
        (1.., Some(0)) => Some(*bytes.get(at + 2..)?.first_chunk()?),
        _ => None,
    };
    Some(ShapeLook {
        low: Point { x: left, y: top },
        high: Point {
            x: right,
            y: bottom,
        },
        rgba,
    })
}

/// Bits written most significant first.
struct Bits {
    bytes: Vec<u8>,
    /// Bits still free in the last byte.
    free: u32,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        for bit in (0..count).rev() {
            if self.free == 0 {
                self.bytes.push(0);
                self.free = 8;
            }
            self.free -= 1;
            if let Some(last) = self.bytes.last_mut() {
                *last |= u8::from((value >> bit) & 1 == 1) << self.free;
            }
        }
    }

    fn signed(&mut self, value: i32, count: u32) {
        self.put(value.cast_unsigned(), count);
    }
}

/// The bits a signed field needs to hold every value.
fn field_bits(values: &[i32]) -> u32 {
    values
        .iter()
        .map(|&value| 33 - (value ^ (value >> 31)).leading_zeros())
        .max()
        .unwrap_or(1)
}

fn delta(from: Point, to: Point) -> Option<[i32; 2]> {
    Some([to.x.checked_sub(from.x)?, to.y.checked_sub(from.y)?])
}

/// A `DefineShape3` body: `contours` filled with one solid colour, holes
/// running the other way to the outer contours. Every edge carries the
/// colour as fill style 0. `None` when a contour does not end where it
/// starts, or a coordinate does not fit the record's fields.
#[must_use]
pub fn shape(id: u16, rgba: [u8; 4], contours: &[Contour]) -> Option<ShapeBody> {
    if !contours.iter().all(Contour::closed) {
        return None;
    }
    let points = || contours.iter().flat_map(Contour::points);
    let bounds = [
        points().map(|p| p.x).min().unwrap_or(0),
        points().map(|p| p.x).max().unwrap_or(0),
        points().map(|p| p.y).min().unwrap_or(0),
        points().map(|p| p.y).max().unwrap_or(0),
    ];
    let mut bits = Bits {
        bytes: id.to_le_bytes().to_vec(),
        free: 0,
    };
    let count = field_bits(&bounds);
    if count > WIDEST_FIELD_BITS {
        return None;
    }
    bits.put(count, 5);
    for value in bounds {
        bits.signed(value, count);
    }
    // Byte-aligned from here: one solid fill style, no line styles, then
    // one fill-index bit and no line-index bits.
    bits.free = 0;
    bits.bytes.extend([1, 0]);
    bits.bytes.extend(rgba);
    bits.bytes.extend([0, 0x10]);
    for (index, contour) in contours.iter().enumerate() {
        let first = index == 0;
        bits.put(0, 1);
        bits.put(
            if first {
                FILL_STYLE_0 | MOVE_TO
            } else {
                MOVE_TO
            },
            5,
        );
        let count = field_bits(&[contour.start.x, contour.start.y]);
        bits.put(count, 5);
        bits.signed(contour.start.x, count);
        bits.signed(contour.start.y, count);
        if first {
            bits.put(1, 1);
        }
        let mut at = contour.start;
        for edge in &contour.edges {
            let (line, curve);
            let (straight, deltas, to): (bool, &[i32], Point) = match *edge {
                Edge::Line(to) => {
                    line = delta(at, to)?;
                    if line == [0, 0] {
                        continue;
                    }
                    (true, &line, to)
                }
                Edge::Curve { control, to } => {
                    let ([cx, cy], [x, y]) = (delta(at, control)?, delta(control, to)?);
                    curve = [cx, cy, x, y];
                    (false, &curve, to)
                }
            };
            let count = field_bits(deltas).max(2);
            if count > WIDEST_EDGE_BITS {
                return None;
            }
            // An edge record: straight or curved, the deltas' width less
            // two, and for a straight edge its general form (both deltas).
            bits.put(if straight { 0b11 } else { 0b10 }, 2);
            bits.put(count - 2, 4);
            if straight {
                bits.put(1, 1);
            }
            for &value in deltas {
                bits.signed(value, count);
            }
            at = to;
        }
    }
    // The end record: a non-edge record with no flags.
    bits.put(0, 6);
    Some(ShapeBody {
        id,
        bytes: bits.bytes,
    })
}

#[cfg(test)]
mod tests;
