//! Covers and figures as real pictures: Kitty's way where the terminal knows it, then iTerm's or
//! sixels, then blocks of colour. Fetched, opened and sized on their own thread.

use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};

use image::imageops::FilterType;
use image::{DynamicImage, Rgba, RgbaImage};
use luce_api::Luce;
use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::Protocol;
use ratatui_image::{Image, Resize};
use serde_json::json;

use crate::stage::Stage;
use crate::worker::{Calls, Lane, Msg};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub item: String,
    /// A picture's `file`, or `cover`.
    pub file: String,
    pub cols: u16,
    pub rows: u16,
    /// Cut to fill its room, as a cover is. Else the whole picture, as near as it fits.
    pub fill: bool,
}

pub struct Drawn {
    protocol: Protocol,
    size: (u32, u32),
}

enum State {
    Coming,
    Here(Box<Protocol>),
    Missing,
}

pub struct Pictures {
    picker: Picker,
    have: HashMap<Key, State>,
    /// Oldest first.
    used: VecDeque<Key>,
    pub sizes: HashMap<String, HashMap<String, (u32, u32)>>,
}

/// The `item` of a picture that isn't in Luce yet: its `file` is its path.
pub const OUTSIDE: &str = "\0outside";

/// Pictures kept ready. A screen of covers is about thirty.
const KEEP: usize = 96;

impl Pictures {
    pub fn new(picker: Picker) -> Self {
        Self {
            picker,
            have: HashMap::new(),
            used: VecDeque::new(),
            sizes: HashMap::new(),
        }
    }

    /// One cell in pixels.
    pub fn cell(&self) -> (u16, u16) {
        let size = self.picker.font_size();
        (size.width.max(1), size.height.max(1))
    }

    pub fn is_kitty(&self) -> bool {
        self.picker.protocol_type() == ProtocolType::Kitty
    }

    /// Asks for a picture not here yet, and draws the ones that are.
    pub fn draw(&mut self, stage: &mut Stage, calls: &mut Calls) {
        for (area, cut, key, under) in std::mem::take(&mut stage.pictures) {
            let over: Vec<Rect> = stage.over[under..]
                .iter()
                .copied()
                .filter(|over| over.intersects(area))
                .collect();
            // The moon has been drawn in cells already, which is all these can do.
            if key.item.is_empty() && self.picker.protocol_type() == ProtocolType::Halfblocks {
                continue;
            }
            match self.have.get(&key) {
                Some(State::Here(protocol)) => {
                    let size = protocol.size();
                    // In the middle of its place, of which only `area` shows.
                    let (left, top) = (
                        area.x + key.cols.saturating_sub(size.width) / 2,
                        i32::from(area.y) - i32::from(cut)
                            + i32::from(key.rows.saturating_sub(size.height) / 2),
                    );
                    if over.is_empty() && area.height == key.rows {
                        let area = Rect::new(left, top as u16, size.width, size.height);
                        ratatui::widgets::Widget::render(Image::new(protocol), area, stage.buf);
                    } else {
                        around(protocol, (left, top), area, &over, stage.buf);
                    }
                    if let Some(at) = self.used.iter().position(|used| *used == key) {
                        self.used.remove(at);
                    }
                    self.used.push_back(key);
                }
                Some(_) => {}
                None => {
                    self.have.insert(key.clone(), State::Coming);
                    let picker = self.picker.clone();
                    calls.run(Lane::Art, move |luce| {
                        let drawn = catch_unwind(AssertUnwindSafe(|| make(luce, &picker, &key)))
                            .ok()
                            .flatten();
                        Msg::Picture(key, drawn)
                    });
                }
            }
        }
    }

    /// Takes one in. True when its size is news, so the page may need setting again.
    pub fn take(&mut self, key: Key, drawn: Option<Drawn>) -> bool {
        let Some(drawn) = drawn else {
            self.have.insert(key, State::Missing);
            return false;
        };
        let new = self
            .sizes
            .entry(key.item.clone())
            .or_default()
            .insert(key.file.clone(), drawn.size)
            .is_none();
        self.have
            .insert(key.clone(), State::Here(Box::new(drawn.protocol)));
        self.used.push_back(key);
        while self.used.len() > KEEP {
            if let Some(old) = self.used.pop_front() {
                self.have.remove(&old);
            }
        }
        new
    }

    /// An item's pictures may have changed.
    pub fn forget(&mut self, item: &str) {
        self.have
            .retain(|key, state| key.item != item || matches!(state, State::Coming));
        self.used.retain(|key| key.item != item);
        self.sizes.remove(item);
    }
}

/// Draws the parts of a picture that are inside `clip` and that nothing lies over. Its corner may
/// be above the screen.
fn around(
    protocol: &Protocol,
    (left, top): (u16, i32),
    clip: Rect,
    over: &[Rect],
    page: &mut Buffer,
) {
    // The others are one piece, which would be drawn over what lies on them.
    let kitty = matches!(protocol, Protocol::Kitty(_));
    if !kitty && !matches!(protocol, Protocol::Halfblocks(_)) {
        return;
    }
    let size = protocol.size();
    // Where a cell of the picture goes, if it shows.
    let place = |x: u16, y: u16| {
        let to = (left + x, u16::try_from(top + i32::from(y)).ok()?);
        let shows = clip.intersection(page.area).contains(to.into())
            && !over.iter().any(|over| over.contains(to.into()));
        shows.then_some(to)
    };
    let shown: Vec<_> = (0..size.height)
        .flat_map(|y| (0..size.width).map(move |x| (x, y)))
        .filter_map(|(x, y)| Some(((x, y), place(x, y)?)))
        .collect();
    if shown.is_empty() {
        return;
    }
    let mut whole = Buffer::empty(Rect::new(0, 0, size.width, size.height));
    ratatui::widgets::Widget::render(Image::new(protocol), whole.area, &mut whole);
    // Sent once, ahead of the first cell, which may be one that doesn't show.
    let mut sent = whole[(0, 0)]
        .symbol()
        .split_once(PLACE)
        .map(|(sent, _)| sent.to_string())
        .filter(|sent| !sent.is_empty());
    for (nth, ((x, y), to)) in shown.iter().copied().enumerate() {
        let mut cell = whole[(x, y)].clone();
        if kitty {
            // A cell says which part of the picture it is, or goes on from the one before it.
            let goes_on = nth > 0 && x > 0 && shown[nth - 1].0 == (x - 1, y);
            if x > 0 && !goes_on {
                let first: Vec<char> = whole[(0, y)].symbol().chars().rev().take(3).collect();
                let (Some(column), [number, _, row]) =
                    (COLUMNS.get(usize::from(x)), first.as_slice())
                else {
                    continue;
                };
                cell.set_symbol(&String::from_iter([PLACE, *row, *column, *number]));
            }
            let bare = cell
                .symbol()
                .find(PLACE)
                .map_or("", |at| &cell.symbol()[at..])
                .to_string();
            cell.set_symbol(&format!("{}{bare}", sent.take().unwrap_or_default()));
        }
        page[to] = cell;
    }
}

/// The letter Kitty shows a picture's cells with, and the marks that number its columns.
const PLACE: char = '\u{10EEEE}';
const COLUMNS: [char; 72] = [
    '\u{305}', '\u{30D}', '\u{30E}', '\u{310}', '\u{312}', '\u{33D}', '\u{33E}', '\u{33F}',
    '\u{346}', '\u{34A}', '\u{34B}', '\u{34C}', '\u{350}', '\u{351}', '\u{352}', '\u{357}',
    '\u{35B}', '\u{363}', '\u{364}', '\u{365}', '\u{366}', '\u{367}', '\u{368}', '\u{369}',
    '\u{36A}', '\u{36B}', '\u{36C}', '\u{36D}', '\u{36E}', '\u{36F}', '\u{483}', '\u{484}',
    '\u{485}', '\u{486}', '\u{487}', '\u{592}', '\u{593}', '\u{594}', '\u{595}', '\u{597}',
    '\u{598}', '\u{599}', '\u{59C}', '\u{59D}', '\u{59E}', '\u{59F}', '\u{5A0}', '\u{5A1}',
    '\u{5A8}', '\u{5A9}', '\u{5AB}', '\u{5AC}', '\u{5AF}', '\u{5C4}', '\u{610}', '\u{611}',
    '\u{612}', '\u{613}', '\u{614}', '\u{615}', '\u{616}', '\u{617}', '\u{657}', '\u{658}',
    '\u{659}', '\u{65A}', '\u{65B}', '\u{65D}', '\u{65E}', '\u{6D6}', '\u{6D7}', '\u{6D8}',
];

fn make(luce: &dyn Luce, picker: &Picker, key: &Key) -> Option<Drawn> {
    if key.item.is_empty() {
        let cell = picker.font_size();
        let size = (
            u32::from(key.cols) * u32::from(cell.width),
            u32::from(key.rows) * u32::from(cell.height),
        );
        let protocol = picker
            .new_protocol(
                crate::moon::picture(&key.file, size).into(),
                Size::new(key.cols, key.rows),
                Resize::Fit(None),
            )
            .ok()?;
        return Some(Drawn { protocol, size });
    }
    let path = if key.item == OUTSIDE {
        key.file.clone()
    } else {
        let answer = luce
            .call("item.file", json!({"id": key.item, "name": key.file}))
            .ok()?;
        answer.get("path")?.as_str()?.to_string()
    };
    // A photo only the system can read is shown in the picker as it will be on the page.
    let passing = (key.item == OUTSIDE)
        .then(|| crate::clip::known_picture(path.as_ref()))
        .flatten();
    let path = passing.as_ref().map_or(path.into(), |one| one.path.clone());
    let data = std::fs::read(path).ok()?;
    let picture = if is_drawing(&data) {
        let cell = picker.font_size();
        let wide = u32::from(key.cols) * u32::from(cell.width);
        drawing(&data, wide)?
    } else {
        image::load_from_memory(&data).ok()?
    };
    let size = (picture.width(), picture.height());
    let cell = picker.font_size();
    let (wide, high) = (
        u32::from(key.cols) * u32::from(cell.width),
        u32::from(key.rows) * u32::from(cell.height),
    );
    let picture = if key.fill {
        picture.resize_to_fill(wide.max(1), high.max(1), FilterType::Triangle)
    } else {
        picture.resize(wide.max(1), high.max(1), FilterType::Triangle)
    };
    let picture = on_white(picture);
    let protocol = picker
        .new_protocol(picture, Size::new(key.cols, key.rows), Resize::Fit(None))
        .ok()?;
    Some(Drawn { protocol, size })
}

fn is_drawing(data: &[u8]) -> bool {
    let head = &data[..data.len().min(1024)];
    head.starts_with(&[0x1f, 0x8b]) || String::from_utf8_lossy(head).contains("<svg")
}

/// An SVG as a picture, at least so many pixels wide. Nothing it names outside itself is read.
fn drawing(data: &[u8], wide: u32) -> Option<DynamicImage> {
    use resvg::{tiny_skia, usvg};
    let mut options = usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    if data.windows(5).any(|part| part == b"<text") {
        options.fontdb_mut().load_system_fonts();
    }
    let tree = usvg::Tree::from_data(data, &options).ok()?;
    let size = tree.size();
    // Small ones grow to be clear; none grows past what a screen has.
    let scale = (wide as f32 / size.width()).clamp(1.0, 8.0);
    let scale = scale.min(3000.0 / size.width().max(size.height()));
    let (wide, high) = (
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    );
    let mut page = tiny_skia::Pixmap::new(wide.max(1), high.max(1))?;
    let to = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, to, &mut page.as_mut());
    let pixels = page.pixels().iter().flat_map(|pixel| {
        let color = pixel.demultiply();
        [color.red(), color.green(), color.blue(), color.alpha()]
    });
    let picture = RgbaImage::from_raw(page.width(), page.height(), pixels.collect())?;
    Some(picture.into())
}

/// Book drawings are often black lines on nothing: at night they'd vanish.
fn on_white(picture: DynamicImage) -> DynamicImage {
    if !picture.color().has_alpha() {
        return picture;
    }
    let picture = picture.to_rgba8();
    let mut page = RgbaImage::from_pixel(
        picture.width(),
        picture.height(),
        Rgba([246, 247, 248, 255]),
    );
    image::imageops::overlay(&mut page, &picture, 0, 0);
    page.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(kind: ProtocolType, over: &[Rect]) -> (Protocol, Buffer) {
        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(kind);
        let protocol = picker
            .new_protocol(
                DynamicImage::new_rgb8(80, 80),
                Size::new(8, 4),
                Resize::Fit(None),
            )
            .unwrap();
        let mut page = Buffer::filled(Rect::new(0, 0, 20, 8), ratatui::buffer::Cell::new("."));
        around(&protocol, (2, 1), Rect::new(2, 1, 8, 4), over, &mut page);
        (protocol, page)
    }

    #[test]
    fn drawings_are_drawn() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20"><rect width="10" height="10" fill="#f00"/><image href="/etc/hosts" width="9" height="9"/></svg>"##;
        assert!(is_drawing(svg) && !is_drawing(b"\x89PNG"));
        let picture = drawing(svg, 40).unwrap().to_rgba8();
        assert_eq!((picture.width(), picture.height()), (40, 80));
        assert_eq!(picture.get_pixel(20, 20).0, [255, 0, 0, 255]);
        assert_eq!(picture.get_pixel(20, 60).0[3], 0);
        assert!(drawing(b"<svg", 40).is_none());
    }

    #[test]
    fn a_sheet_over_a_picture_leaves_the_rest_of_it() {
        let sheet = Rect::new(0, 0, 6, 3);
        let (protocol, page) = drawn(ProtocolType::Kitty, &[sheet]);
        let all: String = page.content.iter().map(|cell| cell.symbol()).collect();
        assert!(
            all.contains("\u{1b}_G"),
            "the picture itself is sent though its first cell is covered"
        );
        assert!(
            (0..6).all(|x| (0..3).all(|y| page[(x, y)].symbol() == ".")),
            "nothing is drawn on the sheet"
        );
        // The first free cell in a row says it is column 4 of row 1.
        assert_eq!(
            page[(6, 2)].symbol().chars().take(3).collect::<Vec<_>>(),
            [PLACE, COLUMNS[1], COLUMNS[4]]
        );
        assert_eq!(page[(7, 2)].symbol(), PLACE.to_string());
        let mut again = Buffer::empty(page.area);
        around(&protocol, (2, 1), Rect::new(2, 1, 8, 4), &[], &mut again);
        assert!(
            !again
                .content
                .iter()
                .any(|cell| cell.symbol().contains("\u{1b}_G")),
            "sent only once"
        );
    }

    #[test]
    fn a_picture_half_off_the_screen_shows_the_rest() {
        let (protocol, _) = drawn(ProtocolType::Kitty, &[Rect::new(0, 0, 20, 8)]);
        let mut page = Buffer::empty(Rect::new(0, 0, 20, 8));
        // Its first two rows are above the screen.
        around(&protocol, (2, -2), Rect::new(2, 0, 8, 2), &[], &mut page);
        let first = page[(2, 0)].symbol();
        assert!(first.contains("\u{1b}_G"));
        let place: Vec<char> = first[first.find(PLACE).unwrap()..].chars().collect();
        assert_eq!(place[..3], [PLACE, COLUMNS[2], COLUMNS[0]]);
        assert_eq!(page[(2, 2)].symbol(), " ");
    }

    #[test]
    fn a_picture_wholly_covered_is_not_sent_yet() {
        let (protocol, _) = drawn(ProtocolType::Kitty, &[Rect::new(0, 0, 20, 8)]);
        let mut later = Buffer::empty(Rect::new(0, 0, 20, 8));
        around(&protocol, (2, 1), Rect::new(2, 1, 8, 4), &[], &mut later);
        assert!(
            later
                .content
                .iter()
                .any(|cell| cell.symbol().contains("\u{1b}_G"))
        );
    }
}
