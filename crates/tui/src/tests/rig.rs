//! The app with no terminal: keys, clicks and time go in, a picture of the screen comes out.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use luce_api::{Luce, News};
use ratatui::Terminal as Screen;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui_image::picker::Picker;

use crate::app::{App, Terminal};
use crate::clip::Copied;
use crate::fake::{Fake, NOW};
use crate::theme::Theme;
use crate::worker::Msg;

pub struct Rig {
    pub luce: Arc<Fake>,
    /// What this computer's clipboard holds.
    pub clip: Arc<Mutex<Copied>>,
    pub app: App,
    inbox: Receiver<Msg>,
    pub news: Receiver<News>,
    now: Instant,
    wall: i64,
    screen: Screen<TestBackend>,
}

impl Rig {
    pub fn new(width: u16, height: u16) -> Self {
        Self::with(width, height, true)
    }

    pub fn with(width: u16, height: u16, dark: bool) -> Self {
        Self::on(Fake::new(), width, height, dark)
    }

    pub fn on(luce: Fake, width: u16, height: u16, dark: bool) -> Self {
        Self::beside(Arc::new(luce), width, height, dark)
    }

    /// Another terminal on the same library.
    pub fn again(other: &Self, width: u16, height: u16, dark: bool) -> Self {
        Self::beside(other.luce.clone(), width, height, dark)
    }

    fn beside(luce: Arc<Fake>, width: u16, height: u16, dark: bool) -> Self {
        let (send, inbox) = channel();
        let news = luce.listen().unwrap();
        let now = Instant::now();
        let clip = Arc::new(Mutex::new(Copied::default()));
        let read = clip.clone();
        let terminal = Terminal {
            picker: Picker::halfblocks(),
            dark,
            truecolor: true,
            orders: false,
            can: crate::keys::Can::default(),
            clip: Arc::new(move || read.lock().unwrap().clone()),
        };
        let asked: Arc<dyn Luce> = luce.clone();
        let app = App::new(&asked, &send, terminal, now, NOW);
        let screen = Screen::new(TestBackend::new(width, height)).unwrap();
        let mut rig = Self {
            luce,
            clip,
            app,
            inbox,
            news,
            now,
            wall: NOW,
            screen,
        };
        rig.settle();
        rig
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.screen.backend_mut().resize(width, height);
        self.app.handle(Msg::Input(Event::Resize(width, height)));
        self.settle();
    }

    pub fn draw(&mut self) {
        self.screen.draw(|frame| self.app.draw(frame)).unwrap();
    }

    /// Draws and answers until nothing is on its way.
    pub fn settle(&mut self) {
        let began = Instant::now();
        loop {
            self.app.tick(self.now, self.wall);
            self.draw();
            while let Ok(news) = self.news.try_recv() {
                self.app.handle(Msg::News(news));
            }
            if self.app.room.calls.idle() {
                self.app.tick(self.now, self.wall);
                if self.app.room.calls.idle() {
                    break;
                }
            }
            if let Ok(msg) = self.inbox.recv_timeout(Duration::from_secs(5)) {
                self.app.handle(msg);
            }
            assert!(began.elapsed() < Duration::from_secs(20), "never settles");
        }
        self.draw();
    }

    /// Lets time pass.
    pub fn wait(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
        self.wall += ms as i64;
        self.settle();
    }

    pub fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.app
            .handle(Msg::Input(Event::Key(KeyEvent::new(code, modifiers))));
    }

    /// Presses keys written as the key table writes them.
    pub fn press(&mut self, keys: &str) {
        for name in keys.split(' ') {
            let KeyEvent {
                code, modifiers, ..
            } = crate::keys::press(name);
            self.key(code, modifiers);
            self.settle();
        }
    }

    /// Types letters as they are.
    pub fn write(&mut self, words: &str) {
        for c in words.chars() {
            match c {
                '\n' => self.key(KeyCode::Enter, KeyModifiers::NONE),
                c => self.key(KeyCode::Char(c), KeyModifiers::NONE),
            }
        }
        self.settle();
    }

    pub fn paste(&mut self, words: &str) {
        self.app.handle(Msg::Input(Event::Paste(words.into())));
        self.settle();
    }

    pub fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) {
        self.app.handle(Msg::Input(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })));
        self.settle();
    }

    pub fn click(&mut self, at: (u16, u16)) {
        self.mouse(MouseEventKind::Down(MouseButton::Left), at);
        self.mouse(MouseEventKind::Up(MouseButton::Left), at);
    }

    pub fn drag(&mut self, from: (u16, u16), to: (u16, u16)) {
        self.mouse(MouseEventKind::Down(MouseButton::Left), from);
        self.mouse(MouseEventKind::Drag(MouseButton::Left), to);
        self.mouse(MouseEventKind::Up(MouseButton::Left), to);
    }

    /// Where some words are on screen.
    pub fn find(&self, words: &str) -> (u16, u16) {
        self.look_for(words)
            .unwrap_or_else(|| panic!("“{words}” isn’t on screen:\n{}", self.seen()))
    }

    pub fn look_for(&self, words: &str) -> Option<(u16, u16)> {
        let buffer = self.screen.backend().buffer();
        for y in 0..buffer.area.height {
            let cells = cells(buffer, y);
            for x in 0..cells.len() {
                if !cells[x].is_empty() && cells[x..].concat().starts_with(words) {
                    return Some((x as u16, y));
                }
            }
        }
        None
    }

    pub fn click_on(&mut self, words: &str) {
        let at = self.find(words);
        self.click(at);
    }

    pub fn has(&self, words: &str) -> bool {
        self.look_for(words).is_some()
    }

    pub fn seen(&self) -> String {
        rows(self.screen.backend().buffer()).join("\n")
    }

    pub fn bg(&self, at: (u16, u16)) -> Color {
        self.screen.backend().buffer()[at].bg
    }

    pub fn caret(&mut self) -> Option<(u16, u16)> {
        let backend = self.screen.backend_mut();
        backend
            .cursor_visible()
            .then(|| ratatui::backend::Backend::get_cursor_position(backend).unwrap())
            .map(|at| (at.x, at.y))
    }

    pub fn asked(&self, command: &str) -> Vec<serde_json::Value> {
        self.luce
            .calls()
            .into_iter()
            .filter(|(name, _)| name == command)
            .map(|(_, args)| args)
            .collect()
    }

    /// The words, then which colours each cell has, by the names of Moonlight's tokens.
    pub fn picture(&self) -> String {
        let buffer = self.screen.backend().buffer();
        let theme = self.app.theme;
        let mut names: BTreeMap<String, char> = BTreeMap::new();
        let mut order: Vec<(char, String)> = Vec::new();
        let mut paint = Vec::new();
        let mut words = Vec::new();
        for y in 0..buffer.area.height {
            let mut row = String::new();
            let mut letters = cells(buffer, y);
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                let name = |color| theme.name_of(color).unwrap_or("own");
                // Pictures and the moon have colours of their own. Where one stands is enough.
                if "▀▄".contains(cell.symbol())
                    && !cell.symbol().is_empty()
                    && (name(cell.fg) == "own" || name(cell.bg) == "own")
                    || (cell.symbol() == " " && name(cell.bg) == "own")
                {
                    letters[usize::from(x)] = "░";
                    row.push('░');
                    continue;
                }
                let blank = cell.symbol().trim().is_empty();
                let mut style = if blank {
                    format!("on {}", name(cell.bg))
                } else {
                    format!("{} on {}", name(cell.fg), name(cell.bg))
                };
                for (one, word) in [
                    (Modifier::BOLD, "bold"),
                    (Modifier::ITALIC, "italic"),
                    (Modifier::UNDERLINED, "underlined"),
                    (Modifier::CROSSED_OUT, "struck"),
                ] {
                    if cell.modifier.contains(one) && !blank {
                        let _ = write!(style, " {word}");
                    }
                }
                let next = "·abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
                    .chars()
                    .nth(names.len())
                    .unwrap_or('?');
                let letter = if style == "on paper" {
                    ' '
                } else {
                    *names.entry(style.clone()).or_insert_with(|| {
                        order.push((next, style));
                        next
                    })
                };
                row.push(letter);
            }
            paint.push(row.trim_end().to_string());
            words.push(letters.concat().trim_end().to_string());
        }
        let words = words.join("\n");
        let legend = order
            .iter()
            .map(|(letter, style)| format!("{letter} {style}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "{words}\n{}\n{}\n{}\n{legend}",
            "=".repeat(20),
            paint.join("\n"),
            "=".repeat(20)
        )
    }

    /// The screen as a web page, to look at.
    pub fn html(&self, title: &str) -> String {
        let buffer = self.screen.backend().buffer();
        let hex = |color| match color {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            _ => "#f0f".into(),
        };
        let mut out = format!(
            "<figure><figcaption>{title}</figcaption><div class=s style='width:{}px;height:{}px'>",
            u32::from(buffer.area.width) * 9,
            u32::from(buffer.area.height) * 20
        );
        for y in 0..buffer.area.height {
            let shown = cells(buffer, y);
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                if shown[usize::from(x)].is_empty() {
                    continue;
                }
                let wide = crate::text::width_of(cell.symbol()).max(1);
                let mut style = format!(
                    "left:{}px;top:{}px;width:{}px;color:{};background:{};",
                    x * 9,
                    y * 20,
                    wide * 9,
                    hex(cell.fg),
                    hex(cell.bg)
                );
                for (one, css) in [
                    (Modifier::BOLD, "font-weight:700;"),
                    (Modifier::ITALIC, "font-style:italic;"),
                    (Modifier::UNDERLINED, "text-decoration:underline;"),
                    (Modifier::CROSSED_OUT, "text-decoration:line-through;"),
                ] {
                    if cell.modifier.contains(one) {
                        style.push_str(css);
                    }
                }
                // Drawn, not typed: a browser's own ▀ leaves seams.
                let symbol = match cell.symbol() {
                    "▀" => {
                        let _ = write!(
                            style,
                            "background:linear-gradient({} 50%,{} 50%);",
                            hex(cell.fg),
                            hex(cell.bg)
                        );
                        ""
                    }
                    "▄" => {
                        let _ = write!(
                            style,
                            "background:linear-gradient({} 50%,{} 50%);",
                            hex(cell.bg),
                            hex(cell.fg)
                        );
                        ""
                    }
                    symbol => symbol,
                };
                let _ = write!(
                    out,
                    "<i style='{style}'>{}</i>",
                    symbol.replace('&', "&amp;").replace('<', "&lt;")
                );
            }
        }
        if let Some((x, y)) = self.shown_caret() {
            let _ = write!(
                out,
                "<b style='left:{}px;top:{}px;background:{}'></b>",
                x * 9,
                y * 20,
                hex(self.app.theme.accent)
            );
        }
        out + "</div></figure>"
    }

    fn shown_caret(&self) -> Option<(u16, u16)> {
        let mut backend = self.screen.backend().clone();
        backend
            .cursor_visible()
            .then(|| ratatui::backend::Backend::get_cursor_position(&mut backend).unwrap())
            .map(|at| (at.x, at.y))
    }
}

/// A row's letters. The cell behind a wide letter keeps what was there before; no one sees it.
fn cells(buffer: &Buffer, y: u16) -> Vec<&str> {
    let mut hidden = 0;
    (0..buffer.area.width)
        .map(|x| {
            if hidden > 0 {
                hidden -= 1;
                return "";
            }
            let symbol = buffer[(x, y)].symbol();
            hidden = crate::text::width_of(symbol).saturating_sub(1);
            symbol
        })
        .collect()
}

fn rows(buffer: &Buffer) -> Vec<String> {
    (0..buffer.area.height)
        .map(|y| cells(buffer, y).concat().trim_end().to_string())
        .collect()
}

/// Runs the same steps by day and by night and checks they made the same screen, then gives it.
pub fn both(width: u16, height: u16, steps: impl Fn(&mut Rig)) -> String {
    let [night, day] = [true, false].map(|dark| {
        let mut rig = Rig::with(width, height, dark);
        steps(&mut rig);
        assert_eq!(rig.app.theme, Theme::of(dark));
        rig.picture()
    });
    assert_eq!(night, day, "day and night differ");
    night
}
