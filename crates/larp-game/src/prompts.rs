//! Keyboard key caps or PlayStation symbols in place of the title's Xbox
//! button pictures.
//!
//! The title draws a control's prompt as an icon of one UI movie, picked by
//! an icon number, and has icons for gamepad controls only. [`key_caps`]
//! redraws that movie: each icon becomes the key that the keyboard's stand-in
//! gamepad binds to the icon's control. [`playstation`] redraws the letters
//! of the buttons as a PlayStation pad's symbols. [`hook`] hands the redrawn
//! movie to the title. The movie is recognised by its structure, and nothing
//! of it is kept here. Prompts do not follow rebinding; they follow a device
//! change only from the next load of the icon movie (`hook::Pick`), and the
//! title's animated prompts keep their own pictures.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use larp_core::pad::{
    PadControl, VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_TAB, VK_UP,
    fallback_key,
};
use larp_formats::abc::{Abc, Body, Code, SPRITE_ASSET_ANCESTRY};
use larp_formats::gfx::{
    self, Change, Contour, Depth, Edge, Movie, Placement, Point, ShapeBody, Sprite,
};

#[cfg(windows)]
mod font;
#[cfg(windows)]
pub mod hook;
mod playstation;

/// What the icon movie's button pictures become.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Key caps of the keys the keyboard's stand-in gamepad binds.
    KeyCaps,
    /// A PlayStation pad's symbols, in the title's own button frames.
    PlayStation,
}

impl Style {
    /// `movie` redrawn in this style, its lettering from `glyph`.
    #[cfg_attr(
        not(any(windows, test)),
        expect(dead_code, reason = "only the Windows hook redraws the movie")
    )]
    pub(crate) fn redraw(
        self,
        movie: &[u8],
        glyph: &dyn Fn(char) -> Option<Glyph>,
    ) -> Result<Vec<u8>, Refusal> {
        match self {
            Self::KeyCaps => key_caps(movie, glyph),
            Self::PlayStation => playstation::playstation(movie, glyph),
        }
    }
}

/// An offset from an image's base to an 8-byte pointer.
#[derive(Debug, Clone, Copy)]
pub struct PointerOffset(pub u32);

/// An offset from an image's base to a function's first instruction.
#[derive(Debug, Clone, Copy)]
pub struct CodeOffset(pub u32);

/// Where a build keeps what the hook needs.
#[derive(Debug, Clone, Copy)]
pub struct HookOffsets {
    /// The pointer through which the UI runtime calls the function that
    /// builds a movie's address from a request.
    pub movie_address_builder: PointerOffset,
    /// The function that assigns C text to a UI runtime string.
    pub string_assign: CodeOffset,
    /// The UI runtime's `ApplicationDomain.getDefinition(name)`, through
    /// which the title's movies look up each icon's class as they show it.
    pub class_lookup: CodeOffset,
    /// Its first instructions, whole, with no relative operand.
    pub class_lookup_entry: &'static [u8],
}

/// The icon numbers and the gamepad controls each one pictures: the
/// numbers in the class names of the icon movie's sprites (Series 1.0.2.1),
/// matched to the pictures the title's own icons show.
const ICONS: &[(u32, &[PadControl])] = {
    use PadControl as C;
    const LEFT: &[PadControl] = &[
        C::LeftStickUp,
        C::LeftStickLeft,
        C::LeftStickDown,
        C::LeftStickRight,
    ];
    const RIGHT: &[PadControl] = &[
        C::RightStickUp,
        C::RightStickLeft,
        C::RightStickDown,
        C::RightStickRight,
    ];
    const PAD: &[PadControl] = &[C::Up, C::Down, C::Left, C::Right];
    &[
        (4, &[C::Up]),
        (5, &[C::Down]),
        (6, &[C::Left]),
        (7, &[C::Right]),
        (8, PAD),
        (9, PAD),
        (10, &[C::Up, C::Down]),
        (11, &[C::Left, C::Right]),
        (12, &[C::LeftStickUp]),
        (13, &[C::LeftStickDown]),
        (14, &[C::LeftStickLeft]),
        (15, &[C::LeftStickRight]),
        (16, &[C::LeftStick]),
        (17, LEFT),
        (18, &[C::LeftStickUp, C::LeftStickDown]),
        (19, &[C::LeftStickLeft, C::LeftStickRight]),
        (20, LEFT),
        (21, &[C::RightStickUp]),
        (22, &[C::RightStickDown]),
        (23, &[C::RightStickLeft]),
        (24, &[C::RightStickRight]),
        (25, &[C::RightStick]),
        (26, RIGHT),
        (27, &[C::RightStickUp, C::RightStickDown]),
        (28, &[C::RightStickLeft, C::RightStickRight]),
        (29, RIGHT),
        (30, &[C::A]),
        (31, &[C::B]),
        (32, &[C::X]),
        (33, &[C::Y]),
        (34, &[C::LeftShoulder]),
        (35, &[C::LeftTrigger]),
        (36, &[C::RightShoulder]),
        (37, &[C::RightTrigger]),
        (38, &[C::Menu]),
        (39, &[C::View]),
        (58, LEFT),
        (59, RIGHT),
    ]
};

/// A movie with fewer icons than this is not the icon movie.
const FEWEST_ICONS: usize = 20;
/// Controls whose icons the icon movie has besides.
const FACE_BUTTONS: [PadControl; 4] = [PadControl::A, PadControl::B, PadControl::X, PadControl::Y];

/// One icon cell: 64 pixels of 20 twips, the size of the title's own icon
/// pictures (Series 1.0.2.1).
const CELL_TWIPS: i32 = 1280;
/// The cap's distance from the cell's edge and its corner radius.
const CAP_MARGIN_TWIPS: i32 = 50;
const CAP_RADIUS_TWIPS: i32 = 220;
/// The label's distance from the cell's edge.
const LABEL_MARGIN_TWIPS: i32 = 250;
/// The tallest a row of a label is drawn: half the cell, so that a letter
/// and a sign of one key are drawn the same height.
const TALLEST_ROW_TWIPS: f64 = 640.0;
/// The distance between a label's two rows, in ems.
const ROW_EMS: f64 = 1.05;

const WHITE: [u8; 4] = [0xFF; 4];
const BLACK: [u8; 4] = [0, 0, 0, 0xFF];

/// A position in ems, x right; y up from the baseline in a glyph, down from
/// the first row's baseline once placed in a label.
pub(crate) type EmPoint = [f64; 2];

/// A character's outline, outer contours clockwise, and how far the pen
/// moves after it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Glyph {
    pub(crate) contours: Vec<Contour<EmPoint>>,
    pub(crate) advance_ems: f64,
}

/// What a key cap shows for a virtual key; `None` for a key without one.
/// Mouse buttons (virtual keys 1, 2, 4, 5 and 6) and the modifiers are there
/// for the mouse and keyboard bindings ([`use_bound_keys`]); the stand-in
/// pad binds none of them.
fn key_label(virtual_key: u8) -> Option<&'static str> {
    const LETTERS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    const DIGITS: &str = "0123456789";
    Some(match virtual_key {
        0x01 => "LMB",
        0x02 => "RMB",
        0x04 => "MMB",
        0x05 => "M4",
        0x06 => "M5",
        VK_BACK => "\u{232B}",
        VK_TAB => "Tab",
        VK_RETURN => "\u{21B5}",
        0x10 | 0xA0 | 0xA1 => "Shift",
        0x11 | 0xA2 | 0xA3 => "Ctrl",
        0x12 | 0xA4 | 0xA5 => "Alt",
        0x14 => "Caps",
        VK_ESCAPE => "Esc",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        VK_LEFT => "\u{2190}",
        VK_UP => "\u{2191}",
        VK_RIGHT => "\u{2192}",
        VK_DOWN => "\u{2193}",
        0x2D => "Ins",
        0x2E => "Del",
        0x60..=0x69 => [
            "Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8", "Num9",
        ][usize::from(virtual_key - 0x60)],
        0x70 => "F1",
        0x71 => "F2",
        0x72 => "F3",
        0x73 => "F4",
        0x74 => "F5",
        0x75 => "F6",
        0x76 => "F7",
        0x77 => "F8",
        0x78 => "F9",
        0x79 => "F10",
        0x7A => "F11",
        0x7B => "F12",
        b'0'..=b'9' => {
            let at = usize::from(virtual_key - b'0');
            DIGITS.get(at..=at)?
        }
        b'A'..=b'Z' => {
            // As the player's keyboard prints it ([`use_printed_letters`]).
            let letter = PRINTED.get().map_or(virtual_key, |p| p[usize::from(virtual_key - b'A')]);
            let at = usize::from(letter.wrapping_sub(b'A'));
            LETTERS.get(at..=at)?
        }
        _ => return None,
    })
}

/// The letter the player's keyboard prints where the US layout has each of A to Z, for
/// the letters read by their place (`larp_core::pad::LETTER_POSITIONS`): on AZERTY the
/// prompt for forward shows Z, the key pressed, not W. Unset: the US letters.
static PRINTED: OnceLock<[u8; 26]> = OnceLock::new();

/// Has the prompts name letters as `printed` gives them (`gameinput::printed_letters`).
/// Called before the hook is placed; `false` when given already.
pub fn use_printed_letters(printed: [u8; 26]) -> bool {
    PRINTED.set(printed).is_ok()
}

/// The keys F1's MOUSE AND KEYBOARD binds to each control (`bindings.ini`),
/// when it is on: the prompts show those in place of the stand-in pad's.
static BOUND_KEYS: OnceLock<Vec<(PadControl, Vec<u8>)>> = OnceLock::new();

/// Has the prompts show `keys` (each control's keys, first choice first)
/// instead of the stand-in pad's. Called before the hook is placed; `false`
/// when keys were given already. A control that none of its keys can name
/// (bound to the mouse wheel, or not at all: the right stick is the mouse)
/// keeps its gamepad picture.
pub fn use_bound_keys(keys: Vec<(PadControl, Vec<u8>)>) -> bool {
    BOUND_KEYS.set(keys).is_ok()
}

// Keep controller pictures and menu bindings independent of gameplay. The
// title caches icons, so swap the *keyboard child* of a live icon, never the
// icon class itself. One nibble per physical pad source holds the inverse
// mapping into the movie's prebuilt labels. Zero selects the usual key cap.
static DRIVING_KEYS: OnceLock<Vec<(PadControl, Vec<u8>)>> = OnceLock::new();
static KEY_CAPS: AtomicU64 = AtomicU64::new(0);
// Title icon numbers in 0x3000..0x300f source order.
const PAD_ICONS: [u32; 16] = [4, 7, 5, 6, 33, 31, 30, 32, 34, 35, 16, 36, 37, 25, 39, 38];
// The nine classic action sources in native_actions::FOOT. The runtime
// supplies their actual destinations, not a hard-coded layout permutation.
const FOOT_SOURCES: [u8; 9] = [6, 5, 7, 10, 11, 9, 12, 13, 4];
// Exit, horn, handbrake, brake, fire, accelerate. Enter and exit use the
// same Y binding, leaving one nibble value for each button's own driving cap.
const DRIVE_SOURCES: [u8; 6] = [4, 10, 6, 9, 11, 12];
/// Exit uses the normal keyboard Y cap. In the driving movie alone, its
/// unused sprite can therefore carry literal A while A holds the handbrake.
pub const LITERAL_A_SLOT: PadControl = PadControl::Y;
const LITERAL_A_ICON: u32 = PAD_ICONS[4];
const A_ICON: u32 = PAD_ICONS[6];
const FOOT_LOOK: usize = 3;
const DRIVE_LOOK: usize = FOOT_LOOK + FOOT_SOURCES.len() - 1;
const LITERAL_LOOK: usize = DRIVE_LOOK + DRIVE_SOURCES.len();
const _: () = assert!(FOOT_SOURCES[FOOT_SOURCES.len() - 1] == DRIVE_SOURCES[0] && LITERAL_LOOK - 2 <= 15);

pub fn use_driving_keys(keys: Vec<(PadControl, Vec<u8>)>) {
    let _ = DRIVING_KEYS.set(keys);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyCapLayout(u64);

impl KeyCapLayout {
    pub fn foot(mut destination: impl FnMut(u8) -> u8) -> Self {
        Self::inverse(FOOT_SOURCES, FOOT_LOOK, |source| Some(destination(source)), &[])
    }

    /// The input path supplies each *effective* destination, including
    /// handbrake suppression on boats and manual stick overrides.
    pub fn driving(destination: impl FnMut(u8) -> Option<u8>) -> Self {
        Self::driving_with_literals(destination, &[])
    }

    /// Use the button's filtered driving keys for otherwise unclaimed destinations.
    pub fn driving_with_literals(destination: impl FnMut(u8) -> Option<u8>, literal: &[u8]) -> Self {
        Self::inverse(DRIVE_SOURCES, DRIVE_LOOK, destination, literal)
    }

    fn inverse<const N: usize>(
        sources: [u8; N],
        first_look: usize,
        mut destination: impl FnMut(u8) -> Option<u8>,
        literal: &[u8],
    ) -> Self {
        let mut result = 0u64;
        let mut seen = 0u16;
        for (i, from) in sources.into_iter().enumerate() {
            let Some(to) = destination(from).filter(|to| *to < 16) else {
                continue;
            };
            let shift = to * 4;
            // Zero means the original label, including any ambiguous
            // destination. Codes 1..=15 select looks 3..=17.
            if seen & (1 << to) != 0 {
                result &= !(15 << shift);
            } else {
                seen |= 1 << to;
                result |= ((first_look + i - 2) as u64) << shift;
            }
        }
        // An explicit action wins, even when multiple actions share a button
        // and the inverse deliberately keeps its original label.
        for &to in literal {
            if to < 16 && seen & (1 << to) == 0 {
                result |= ((LITERAL_LOOK - 2) as u64) << (to * 4);
            }
        }
        Self(result)
    }

    pub fn show(self) {
        if KEY_CAPS.load(Ordering::Relaxed) != self.0 {
            KEY_CAPS.store(self.0, Ordering::Relaxed);
        }
    }

    fn code(self, source: u8) -> usize {
        (self.0 >> (source * 4)) as usize & 15
    }

    fn marker(self, source: u8) -> usize {
        let code = self.code(source);
        if code != 0 {
            return code + 2;
        }
        // A partial layout can route X to A with no replacement for X
        // (#1147, #1171). Don't also show Space on X when that key now
        // presses A. Keep the title's button picture until a route exists.
        if self.0 != 0
            && let Some(i) = FOOT_SOURCES.iter().position(|&from| from == source)
            && (0..16).any(|to| self.code(to) == FOOT_LOOK + i - 2)
        {
            return 0;
        }
        1
    }

    /// The original on-foot binding shown for this physical button.
    pub fn foot_label(self, source: u8) -> Option<u8> {
        let index = self.marker(source).checked_sub(FOOT_LOOK)?;
        FOOT_SOURCES.get(index).copied()
    }

    /// The source of the driving key cap assigned to this physical button.
    pub fn driving_label(self, source: u8) -> Option<u8> {
        let marker = self.marker(source);
        if marker == LITERAL_LOOK {
            return Some(source);
        }
        let index = marker.checked_sub(DRIVE_LOOK)?;
        DRIVE_SOURCES.get(index).copied()
    }
}

fn input_labels(controls: &[PadControl]) -> Option<Vec<&'static str>> {
    labels_for(BOUND_KEYS.get().map(Vec::as_slice), controls)
}

/// [`input_labels`] with the bound keys given: with them, a control shows
/// the first of its keys that has a label; without, the stand-in pad's key.
/// When KBM bindings are active and the right stick axes have no keyboard key
/// (the mouse drives the right stick), right-stick prompts show `Mouse` / `M↑`
/// instead of the controller `(R)` stick icon.
fn labels_for(
    bound: Option<&[(PadControl, Vec<u8>)]>,
    controls: &[PadControl],
) -> Option<Vec<&'static str>> {
    if let Some(bound) = bound {
        let direct: Option<Vec<&'static str>> = controls
            .iter()
            .map(|&control| {
                bound
                    .iter()
                    .filter(|(bound_to, _)| *bound_to == control)
                    .flat_map(|(_, keys)| keys)
                    .find_map(|&key| key_label(key))
            })
            .collect();
        if direct.is_some() {
            return direct;
        }
        return right_stick_mouse_labels(controls);
    }
    controls
        .iter()
        .map(|&control| key_label(fallback_key(control)))
        .collect()
}

/// Mouse key-cap labels for unbound right-stick icons in KBM mode.
fn right_stick_mouse_labels(controls: &[PadControl]) -> Option<Vec<&'static str>> {
    if controls.is_empty()
        || !controls.iter().all(|c| {
            matches!(
                c,
                PadControl::RightStickUp
                    | PadControl::RightStickDown
                    | PadControl::RightStickLeft
                    | PadControl::RightStickRight
            )
        })
    {
        return None;
    }
    match controls {
        [PadControl::RightStickUp] => Some(vec!["M\u{2191}"]),
        [PadControl::RightStickDown] => Some(vec!["M\u{2193}"]),
        [PadControl::RightStickLeft] => Some(vec!["M\u{2190}"]),
        [PadControl::RightStickRight] => Some(vec!["M\u{2192}"]),
        _ => Some(vec!["Mouse"]),
    }
}

/// The key cap: a rounded square, clockwise.
fn cap() -> Contour {
    let (low, high) = (CAP_MARGIN_TWIPS, CELL_TWIPS - CAP_MARGIN_TWIPS);
    let (near, far) = (low + CAP_RADIUS_TWIPS, high - CAP_RADIUS_TWIPS);
    let point = |x, y| Point { x, y };
    let corner = |cx, cy, x, y| Edge::Curve {
        control: point(cx, cy),
        to: point(x, y),
    };
    Contour {
        start: point(near, low),
        edges: vec![
            Edge::Line(point(far, low)),
            corner(high, low, high, near),
            Edge::Line(point(high, far)),
            corner(high, high, far, high),
            Edge::Line(point(near, high)),
            corner(low, high, low, far),
            Edge::Line(point(low, near)),
            corner(low, low, near, low),
        ],
    }
}

/// The labels of `keys` placed in the cell, from `glyphs`: in one row, or
/// in two rows of two keys for four. `None` when a character has no glyph.
fn label(keys: &[&str], glyphs: &HashMap<char, Glyph>) -> Option<Vec<Contour>> {
    let rows: Vec<String> = if keys.len() == 4 {
        keys.chunks(2).map(<[&str]>::concat).collect()
    } else {
        vec![keys.concat()]
    };
    // Each row's contours, x from the row's start, y down from the first
    // row's baseline.
    let mut placed: Vec<Vec<Contour<EmPoint>>> = Vec::new();
    let mut down = 0.0;
    for row in rows {
        let mut contours = Vec::new();
        let mut pen = 0.0;
        for character in row.chars() {
            let glyph = glyphs.get(&character)?;
            let place = |[x, y]: EmPoint| [x + pen, down - y];
            contours.extend(glyph.contours.iter().map(|contour| contour.map(place)));
            pen += glyph.advance_ems;
        }
        placed.push(contours);
        down += ROW_EMS;
    }
    let extent = |contours: &[Contour<EmPoint>], axis: usize| {
        contours
            .iter()
            .flat_map(Contour::points)
            .fold((f64::MAX, f64::MIN), |(low, high), point| {
                (low.min(point[axis]), high.max(point[axis]))
            })
    };
    let widths: Vec<(f64, f64)> = placed.iter().map(|row| extent(row, 0)).collect();
    let heights: Vec<(f64, f64)> = placed.iter().map(|row| extent(row, 1)).collect();
    let widest = widths
        .iter()
        .map(|(low, high)| high - low)
        .fold(0.0, f64::max);
    let tallest_row = heights
        .iter()
        .map(|(low, high)| high - low)
        .fold(0.0, f64::max);
    let (top, bottom) = heights
        .iter()
        .fold((f64::MAX, f64::MIN), |(low, high), &(a, b)| {
            (low.min(a), high.max(b))
        });
    if !(widest > 0.0 && tallest_row > 0.0) {
        return None;
    }
    let room = f64::from(CELL_TWIPS - 2 * LABEL_MARGIN_TWIPS);
    let scale = (room / widest)
        .min(room / (bottom - top))
        .min(TALLEST_ROW_TWIPS / tallest_row);
    let middle = f64::from(CELL_TWIPS) / 2.0;
    let mut contours = Vec::new();
    for (row, (low, high)) in placed.iter().zip(&widths) {
        // Inside the cell by construction, so the conversion keeps the value.
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a position inside one icon cell"
        )]
        let twips = |[x, y]: EmPoint| Point {
            x: (middle + (x - (low + high) / 2.0) * scale).round() as i32,
            y: (middle + (y - (top + bottom) / 2.0) * scale).round() as i32,
        };
        contours.extend(row.iter().map(|contour| contour.map(twips)));
    }
    Some(contours)
}

/// The icon number a class name ends in, after its last `_`.
fn icon_number(name: &[u8]) -> Option<u32> {
    let digits = name.get(name.iter().rposition(|&byte| byte == b'_')? + 1..)?;
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// The shapes a sprite places, back to front, when it is one still frame of
/// placements; `None` when it changes over time or masks.
fn still_shapes(sprite: &Sprite) -> Option<Vec<u16>> {
    let mut placed: Vec<(Depth, u16)> = sprite
        .placements
        .iter()
        .map(|placement| match placement.change {
            Change::Place(character) if placement.frame == 0 => Some((placement.depth, character)),
            Change::Place(_)
            | Change::Mask(_)
            | Change::Replace(_)
            | Change::Modify
            | Change::Remove
            | Change::Unread => None,
        })
        .collect::<Option<_>>()?;
    placed.sort_unstable();
    if placed.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    Some(placed.into_iter().map(|(_, shape)| shape).collect())
}

/// The controls an icon number pictures.
fn controls(number: u32) -> Option<&'static [PadControl]> {
    ICONS
        .iter()
        .find(|(known, _)| *known == number)
        .map(|(_, controls)| *controls)
}

/// How many times each character is placed, anywhere in a movie. `None`
/// when a placement does not say what it places.
fn uses(sprites: &[Sprite], timeline: &[Placement]) -> Option<HashMap<u16, u32>> {
    let mut uses = HashMap::new();
    let placements = sprites
        .iter()
        .flat_map(|sprite| &sprite.placements)
        .chain(timeline);
    for placement in placements {
        match placement.change {
            Change::Place(character) | Change::Mask(character) | Change::Replace(character) => {
                *uses.entry(character).or_insert(0) += 1;
            }
            Change::Modify | Change::Remove => {}
            Change::Unread => return None,
        }
    }
    Some(uses)
}

/// Why a movie was not redrawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// It is not the icon movie.
    NotIconMovie,
    /// It is the icon movie, but it places something this module cannot read.
    Unreadable,
    /// It is the icon movie, but no icon of it could be drawn: a glyph is
    /// missing, or a shape is drawn elsewhere too.
    NothingDrawn,
}

/// The icon movie, read: the movie, and each icon that may be drawn anew,
/// as its number and its shapes back to front. An icon is left out when a
/// shape of it is drawn elsewhere too, or is not one shape this module
/// writes.
struct Icons<'a> {
    movie: Movie<'a>,
    icons: Vec<(u32, Vec<u16>)>,
}

/// Reads `movie` as the icon movie.
fn read_icons(movie: &[u8]) -> Result<Icons<'_>, Refusal> {
    let movie = Movie::parse(movie).ok_or(Refusal::NotIconMovie)?;
    // The class table first: it alone tells most movies apart. The first
    // class of each known number names that icon's sprite.
    let mut numbers = HashSet::new();
    let mut wanted: HashMap<u16, u32> = HashMap::new();
    for (sprite, name) in movie.classes().ok_or(Refusal::NotIconMovie)? {
        let Some(number) = icon_number(name).filter(|&n| controls(n).is_some()) else {
            continue;
        };
        if numbers.insert(number) {
            wanted.entry(sprite).or_insert(number);
        }
    }
    let has_icon = |button: PadControl| {
        ICONS
            .iter()
            .any(|&(number, controls)| controls == [button] && numbers.contains(&number))
    };
    if numbers.len() < FEWEST_ICONS || !FACE_BUTTONS.into_iter().all(has_icon) {
        return Err(Refusal::NotIconMovie);
    }
    if movie.defines_buttons() {
        return Err(Refusal::Unreadable);
    }
    let sprites = movie.sprites().ok_or(Refusal::Unreadable)?;
    let timeline = movie.timeline().ok_or(Refusal::Unreadable)?;
    let uses = uses(&sprites, &timeline).ok_or(Refusal::Unreadable)?;
    let mut icons: Vec<(u32, Vec<u16>)> = sprites
        .iter()
        .filter_map(|sprite| Some((wanted.remove(&sprite.id)?, still_shapes(sprite)?)))
        .collect();
    if icons.iter().filter(|(_, shapes)| shapes.len() >= 2).count() < FEWEST_ICONS {
        return Err(Refusal::NotIconMovie);
    }
    let definitions = movie.shape_counts();
    icons.retain(|(_, shapes)| {
        shapes
            .iter()
            .all(|shape| uses.get(shape) == Some(&1) && definitions.get(shape) == Some(&1))
    });
    Ok(Icons { movie, icons })
}

/// `movie` with each known icon drawn as a key cap, labelled with `glyph`'s
/// outlines.
#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "only the Windows hook draws key caps")
)]
pub(crate) fn key_caps(
    movie: &[u8],
    glyph: &dyn Fn(char) -> Option<Glyph>,
) -> Result<Vec<u8>, Refusal> {
    draw_key_caps(movie, glyph, &input_labels)
}

fn draw_key_caps(
    movie: &[u8],
    glyph: &dyn Fn(char) -> Option<Glyph>,
    labels: &dyn Fn(&[PadControl]) -> Option<Vec<&'static str>>,
) -> Result<Vec<u8>, Refusal> {
    let Icons { movie, icons } = read_icons(movie)?;
    // The font is asked for each character once.
    let mut asked = HashSet::new();
    let mut glyphs: HashMap<char, Glyph> = HashMap::new();
    for character in icons
        .iter()
        .filter_map(|&(number, _)| labels(controls(number)?))
        .flatten()
        .flat_map(str::chars)
    {
        if asked.insert(character)
            && let Some(found) = glyph(character)
        {
            glyphs.insert(character, found);
        }
    }
    let mut bodies: Vec<ShapeBody> = Vec::new();
    for (number, shapes) in &icons {
        // The back shape becomes the cap, the next one the label, and any
        // further ones nothing.
        let [back, front, rest @ ..] = shapes.as_slice() else {
            continue;
        };
        let Some(keys) = controls(*number).and_then(labels) else {
            continue;
        };
        let Some(label) = label(&keys, &glyphs).and_then(|label| gfx::shape(*front, BLACK, &label))
        else {
            continue;
        };
        // Fill style 0, as the title's own shapes have it: with the cap's
        // colour as style 1, the first screen stayed black in one run.
        bodies.push(gfx::shape(*back, WHITE, &[cap()]).ok_or(Refusal::Unreadable)?);
        bodies.push(label);
        for &shape in rest {
            bodies.push(gfx::shape(shape, BLACK, &[]).ok_or(Refusal::Unreadable)?);
        }
    }
    if bodies.is_empty() {
        return Err(Refusal::NothingDrawn);
    }
    movie.replace_shapes(&bodies).ok_or(Refusal::Unreadable)
}

/// The start of the class name of each icon of the title's icon movie; the
/// icon number follows it.
pub(crate) const ICON_CLASS: &[u8] = b"platform_xbsx.input_icons.Main_Button_";

/// The package prefix the icon classes of a look are copied under, in
/// place of `platform_xbsx`: `None` for the title's own Xbox pictures.
pub(crate) fn alternate_platform(style: Option<Style>) -> &'static [u8] {
    match style {
        None => b"platform_xbox",
        Some(Style::KeyCaps) => b"platform_keys",
        Some(Style::PlayStation) => b"platform_ps5x",
    }
}

/// The looks in the order of [`LOOK_MARKERS`].
pub(crate) const LOOKS: [Option<Style>; 3] = [None, Some(Style::KeyCaps), Some(Style::PlayStation)];

/// The package prefix of the live icon classes, which show every look and
/// keep showing the one picked now.
pub(crate) const LIVE_PLATFORM: &[u8] = b"platform_live";

/// The class a live icon looks up each frame; the lookup hook answers it
/// with the marker of the look picked now ([`LOOK_MARKERS`]).
pub(crate) const LOOK_PROBE: &[u8] = b"larp_look.Current";

/// Three standard looks plus the current on-foot and driving key caps.
pub(crate) const LOOK_MARKERS: [&[u8]; LITERAL_LOOK + 1] = [
    b"larp_look.L0", b"larp_look.L1", b"larp_look.L2", b"larp_look.L3", b"larp_look.L4",
    b"larp_look.L5", b"larp_look.L6", b"larp_look.L7", b"larp_look.L8", b"larp_look.L9",
    b"larp_look.L10", b"larp_look.L11", b"larp_look.L12", b"larp_look.L13",
    b"larp_look.L14", b"larp_look.L15", b"larp_look.L16", b"larp_look.L17",
];

const CAP_PROBE: &[u8] = b"larp_look.Cap";
const DRIVE_PLATFORM: &[u8] = b"platform_drive";

// One ASCII suffix per input keeps the lookup on the UI thread constant time.
fn cap_probe(number: u32) -> Option<Vec<u8>> {
    let source = PAD_ICONS.iter().position(|&icon| icon == number)?;
    let mut name = CAP_PROBE.to_owned();
    name.push(b'A' + source as u8);
    Some(name)
}

fn cap_number(probe: &[u8]) -> Option<u8> {
    let [source] = *probe.strip_prefix(CAP_PROBE)? else { return None };
    (b'A'..=b'P').contains(&source).then(|| source - b'A')
}

/// The base of the live icon classes.
const LIVE_BASE: &[u8] = b"larp_live.LiveIcon";

/// The class name of icon `number` under `platform`.
pub(crate) fn icon_class(platform: &[u8], number: u32) -> Vec<u8> {
    let mut class = platform.to_vec();
    class.extend(ICON_CLASS.get(b"platform_xbsx".len()..).unwrap_or_default());
    class.extend(number.to_string().bytes());
    class
}

/// The icon numbers of one look that a movie made by [`with_alternates`]
/// exports, as bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exported {
    pub(crate) style: Option<Style>,
    pub(crate) numbers: u64,
}

/// Defines the live icon classes in `abc`: the markers, the base, and for
/// each number of `numbers` a live class whose instances hold an instance
/// of that icon in each look (`classes`: the class of each look of
/// [`LOOKS`]) and show the one whose marker the probe answers with, frame
/// by frame.
fn live_classes(abc: &mut Abc, numbers: &[(u32, Vec<Vec<u8>>)]) -> Option<()> {
    let object = abc.ancestry(&SPRITE_ASSET_ANCESTRY[..1]);
    let sprite = abc.ancestry(&SPRITE_ASSET_ANCESTRY[..6]);
    let markers: Vec<u32> = LOOK_MARKERS
        .iter()
        .map(|marker| abc.class_name(marker))
        .collect::<Option<_>>()?;
    for &marker in &markers {
        let constructor = Body {
            parameters: 0,
            max_stack: 1,
            locals: 1,
            code: Code::new().getlocal(0).pushscope().getlocal(0).constructsuper(0).returnvoid(),
        };
        abc.class(marker, &object, constructor, &[], Vec::new())?;
    }
    // Most icons retain their original three children. Only the small
    // group with alternate key caps needs the rest. No glyph work per frame.
    for (count, base_name) in [(3, LIVE_BASE), (LOOK_MARKERS.len(), &b"larp_live.GameplayIcon"[..])] {
        if !numbers.iter().any(|(_, classes)| classes.len() == count) {
            continue;
        }
        live_base(abc, numbers, &sprite, &markers[..count], base_name)?;
    }
    Some(())
}

fn live_base(
    abc: &mut Abc,
    numbers: &[(u32, Vec<Vec<u8>>)],
    sprite: &[u32],
    markers: &[u32],
    base_name: &[u8],
) -> Option<()> {
    let count = markers.len();
    let base = abc.class_name(base_name)?;
    let slots: Vec<_> = (0..count)
        .map(|n| abc.qname(b"", format!("larpLook{n}").as_bytes()))
        .collect();
    let probe_slot = abc.qname(b"", b"larpProbe");
    let current_slot = abc.qname(b"", b"larpCurrent");
    let frame = abc.qname(b"", b"larpFrame");
    let add_child = abc.qname(b"", b"addChild");
    let add_listener = abc.qname(b"", b"addEventListener");
    let enter_frame = abc.string(b"enterFrame");
    let domain = abc.qname(b"flash.system", b"ApplicationDomain");
    let current_domain = abc.qname(b"", b"currentDomain");
    let get_definition = abc.qname(b"", b"getDefinition");
    let visible = abc.qname(b"", b"visible");

    // constructor(looks..., probe): an instance of each, added as
    // children; the frame handler run now and on every frame (a weak
    // listener, so the icon is not kept alive by it).
    let mut code = Code::new().getlocal(0).pushscope().getlocal(0).constructsuper(0);
    for (index, &slot) in slots.iter().enumerate() {
        code = code.getlocal(0).getlocal(index as u8 + 1).construct(0).setproperty(slot);
    }
    for &slot in &slots {
        code = code.getlocal(0).getlocal(0).getproperty(slot).callpropvoid(add_child, 1);
    }
    code = code.getlocal(0).getlocal(count as u8 + 1).setproperty(probe_slot);
    code = code
        .getlocal(0)
        .pushstring(enter_frame)
        .getlocal(0)
        .getproperty(frame)
        .pushfalse()
        .pushbyte(0)
        .pushtrue()
        .callpropvoid(add_listener, 5)
        .getlocal(0)
        .pushnull()
        .callpropvoid(frame, 1)
        .returnvoid();
    let constructor = Body {
        parameters: count as u32 + 1,
        max_stack: 8,
        locals: count as u32 + 2,
        code,
    };
    // larpFrame(event): the look picked now is the marker the probe gives;
    // each look's instance is visible when it is that look's, the Xbox one
    // also when the probe gives neither other marker.
    let mut code = Code::new()
        .getlocal(0)
        .pushscope()
        .getlex(domain)
        .getproperty(current_domain)
        .getlocal(0)
        .getproperty(probe_slot)
        .callproperty(get_definition, 1)
        .setlocal(2)
        .getlocal(2)
        .getlocal(0)
        .getproperty(current_slot)
        .strictequals();
    // AVM2 iffalse +1 (relative signed 24-bit offset): skip the one-byte
    // returnvoid only when the marker has changed. Stable icons do a single
    // probe and comparison, with no repeated child visibility writes.
    code.0.extend([0x12, 1, 0, 0]);
    code = code.returnvoid().getlocal(0).getlocal(2).setproperty(current_slot);
    for look in 1..count {
        code = code
            .getlocal(0)
            .getproperty(slots[look])
            .getlocal(2)
            .getlex(markers[look])
            .strictequals()
            .setproperty(visible);
    }
    code = code.getlocal(0).getproperty(slots[0]).pushtrue();
    for &marker in &markers[1..] {
        code = code.getlocal(2).getlex(marker).strictequals().not().bitand();
    }
    code = code.convert_b().setproperty(visible).returnvoid();
    let on_frame = Body {
        parameters: 1,
        max_stack: 6,
        locals: 3,
        code,
    };
    let mut members = slots;
    members.extend([probe_slot, current_slot]);
    abc.class(base, sprite, constructor, &members, vec![(frame, on_frame)])?;

    let mut live_ancestry = sprite.to_vec();
    live_ancestry.push(base);
    for (number, classes) in numbers {
        if classes.len() != count {
            continue;
        }
        let name = abc.class_name(&icon_class(LIVE_PLATFORM, *number))?;
        let mut code = Code::new().getlocal(0).pushscope().getlocal(0);
        for class in classes {
            let class = abc.class_name(class)?;
            code = code.getlex(class);
        }
        let probe = if count == 3 { abc.string(LOOK_PROBE) } else { abc.string(&cap_probe(*number)?) };
        code = code.pushstring(probe).constructsuper(count as u32 + 1).returnvoid();
        let constructor = Body {
            parameters: 0,
            max_stack: count as u32 + 2,
            locals: 1,
            code,
        };
        abc.class(name, &live_ancestry, constructor, &[], Vec::new())?;
    }
    Some(())
}

fn add_gameplay_caps(classes: &mut Vec<Vec<u8>>, number: u32, key_icons: u64, driving_icons: u64) {
    let keyboard = alternate_platform(Some(Style::KeyCaps));
    for source in FOOT_SOURCES {
        let icon = PAD_ICONS[usize::from(source)];
        let shown = if key_icons & (1 << icon) != 0 { icon } else { number };
        classes.push(icon_class(keyboard, shown));
    }
    // Exit already has the last on-foot look (Y).
    let driving = |icon| {
        if driving_icons & (1u64 << icon) != 0 {
            icon_class(DRIVE_PLATFORM, icon)
        } else {
            icon_class(keyboard, number)
        }
    };
    for &source in &DRIVE_SOURCES[1..] {
        classes.push(driving(PAD_ICONS[usize::from(source)]));
    }
    classes.push(match number {
        A_ICON => driving(LITERAL_A_ICON),
        LITERAL_A_ICON => icon_class(keyboard, number),
        _ => driving(number),
    });
}

/// `base` (an icon movie, as the title's or redrawn) with a copy of each
/// icon of every movie of `looks` (the title's icon movie and its redrawn
/// copies) exported again under that look's [`alternate_platform`], and a
/// live class for each icon ([`LIVE_PLATFORM`]) that shows the look picked
/// now, frame by frame. An icon is copied when it is one still frame of
/// shapes of its own; which were is returned, per look.
#[cfg_attr(
    not(any(windows, test)),
    expect(dead_code, reason = "only the Windows hook serves the icon movie")
)]
pub(crate) fn with_alternates(
    base: &[u8],
    looks: &[(Option<Style>, &[u8])],
    driving: Option<&[u8]>,
) -> Result<(Vec<u8>, Vec<Exported>), Refusal> {
    let movie = Movie::parse(base).ok_or(Refusal::NotIconMovie)?;
    let read: Vec<(Option<Style>, Icons)> = looks
        .iter()
        .map(|&(style, bytes)| Ok((style, read_icons(bytes)?)))
        .collect::<Result<_, Refusal>>()?;
    let mut copies = Vec::new();
    let mut exported = Vec::with_capacity(read.len());
    for (style, icons) in &read {
        let mut sprites: HashMap<u32, u16> = HashMap::new();
        for (sprite, name) in icons.movie.classes().ok_or(Refusal::Unreadable)? {
            if let Some(number) = name.strip_prefix(ICON_CLASS).and_then(|_| icon_number(name)) {
                sprites.entry(number).or_insert(sprite);
            }
        }
        let mut numbers = 0u64;
        for &(number, _) in &icons.icons {
            let Some(&sprite) = sprites.get(&number) else {
                continue;
            };
            if number >= u64::BITS {
                continue;
            }
            let class = icon_class(alternate_platform(*style), number);
            copies.push(gfx::SpriteCopy { from: &icons.movie, sprite, class });
            numbers |= 1 << number;
        }
        exported.push(Exported { style: *style, numbers });
    }
    if copies.is_empty() {
        return Err(Refusal::NothingDrawn);
    }
    let driving = driving.and_then(|bytes| read_icons(bytes).ok());
    let mut driving_icons = 0u64;
    if let Some(icons) = &driving {
        for (sprite, name) in icons.movie.classes().ok_or(Refusal::Unreadable)? {
            let Some(number) = name.strip_prefix(ICON_CLASS).and_then(|_| icon_number(name)) else {
                continue;
            };
            if !matches!(number, 16 | 30..=32 | LITERAL_A_ICON | 35..=37)
                || driving_icons & (1 << number) != 0
            {
                continue;
            }
            let Some((_, shapes)) = icons.icons.iter().find(|&&(n, _)| n == number) else {
                continue;
            };
            // A missing key or glyph leaves the original Y picture in this
            // slot. Only copy it for A when the cap was actually drawn.
            if number == LITERAL_A_ICON {
                let Some((_, original)) = read.iter().find(|(style, _)| style.is_none()) else {
                    continue;
                };
                if shapes.iter().all(|&id| icons.movie.shape_look(id) == original.movie.shape_look(id)) {
                    continue;
                }
            }
            let class = icon_class(DRIVE_PLATFORM, number);
            copies.push(gfx::SpriteCopy { from: &icons.movie, sprite, class });
            driving_icons |= 1 << number;
        }
    }
    let mut abc = Abc::new();
    for copy in &copies {
        abc.sprite_asset(&copy.class).ok_or(Refusal::Unreadable)?;
    }
    // A live class for each icon some look has; a look without it shows the
    // first look that has it.
    let any = exported.iter().fold(0, |all, look| all | look.numbers);
    let key_icons = exported.iter().find(|look| look.style == Some(Style::KeyCaps))
        .map_or(0, |look| look.numbers);
    let live: Vec<_> = (0..u64::BITS)
        .filter(|number| any & (1 << number) != 0)
        .map(|number| {
            let first = exported
                .iter()
                .find(|look| look.numbers & (1 << number) != 0)
                .and_then(|look| look.style);
            let class = |style: Option<Style>| {
                let has = exported
                    .iter()
                    .any(|look| look.style == style && look.numbers & (1 << number) != 0);
                icon_class(alternate_platform(if has { style } else { first }), number)
            };
            let mut classes = LOOKS.map(class).to_vec();
            if key_icons & (1 << number) != 0 && PAD_ICONS.contains(&number) {
                add_gameplay_caps(&mut classes, number, key_icons, driving_icons);
            }
            (number, classes)
        })
        .collect();
    live_classes(&mut abc, &live).ok_or(Refusal::Unreadable)?;
    let abc = abc.do_abc().ok_or(Refusal::Unreadable)?;
    let combined = movie.with_sprite_copies(&copies, &abc).ok_or(Refusal::Unreadable)?;
    Ok((combined, exported))
}

/// Hand-built movies for the tests of this module and of [`hook`].
#[cfg(test)]
pub(crate) mod fixtures;

#[cfg(test)]
mod tests;
