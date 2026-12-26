//! The hints at the foot of a screen: what can be done just here, by which key, and by a click.

use ratatui::layout::Rect;

use crate::keys::{self, Act, Can, On};
use crate::stage::{Stage, ink, rect};
use crate::text;

pub struct Hint {
    pub key: String,
    pub name: &'static str,
    pub act: Act,
    /// It is so now, as bold is on.
    pub on: bool,
}

/// By the key that surely works in this terminal.
pub fn hint(places: &[On], act: Act, name: &'static str, can: &Can) -> Hint {
    by(keys::shown(places, &act, can), name, act)
}

pub fn by(key: impl Into<String>, name: &'static str, act: Act) -> Hint {
    Hint {
        key: key.into(),
        name,
        act,
        on: false,
    }
}

/// Between two hints.
const GAP: u16 = 3;

/// Draws them up from the bottom, on two rows where one is too short and there is height for it.
/// What still has no room goes, but never the last, which leads to all the others.
pub fn draw(stage: &mut Stage, area: Rect, mut hints: Vec<Hint>, two: bool) {
    let theme = stage.theme;
    let wide = |hint: &Hint| text::width(&hint.key) + text::width(hint.name) + 1;
    let Some(last) = hints.pop() else { return };
    let mut rows = vec![Vec::new()];
    let mut used = 0;
    let end = wide(&last);
    let mut left = hints.into_iter().peekable();
    while let Some(hint) = left.next() {
        let more = wide(&hint) + if used > 0 { GAP } else { 0 };
        let lowest = !two || rows.len() == 2;
        // On the lowest row the last hint has its place kept.
        let kept = if lowest || left.peek().is_none() {
            end + GAP
        } else {
            0
        };
        if used + more + kept <= area.width {
            used += more;
        } else if lowest {
            break;
        } else {
            rows.push(Vec::new());
            used = wide(&hint);
        }
        rows.last_mut().expect("starts with one").push(hint);
    }
    rows.last_mut().expect("starts with one").push(last);
    let top = area.bottom() - rows.len() as u16;
    for (nth, row) in rows.into_iter().enumerate() {
        let y = top + nth as u16;
        let mut x = area.x;
        for hint in row {
            let spot = rect(x.saturating_sub(1), y, wide(&hint) + 2, 1);
            if stage.hot(spot, hint.act.clone()) {
                stage.fill(spot, theme.hover);
            }
            let (key, name) = if hint.on {
                (theme.accent, theme.ink)
            } else {
                (theme.ink, theme.soft)
            };
            let to = stage.text(x, y, &hint.key, ink(key), area.width);
            stage.text(to + 1, y, hint.name, ink(name), area.width);
            x += wide(&hint) + GAP;
        }
    }
}
