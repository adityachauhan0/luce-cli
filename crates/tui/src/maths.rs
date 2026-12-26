//! LaTeX shown as mathematics, as far as letters can: on one line within words, and stacked over
//! several for an equation of its own. What isn't understood gives `None`, and the source is shown.

use crate::text;

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Row(Vec<Node>),
    /// A letter, a number, a sign. Signs like `=` have room around them.
    Word(String, Kind),
    Over(Box<Node>, Box<Node>, bool),
    Root(Option<Box<Node>>, Box<Node>),
    Script {
        base: Box<Node>,
        low: Option<Box<Node>>,
        high: Option<Box<Node>>,
        /// Above and below, as a sum's are.
        limits: bool,
    },
    Grid(Vec<Vec<Node>>),
    Fence(String, Box<Node>, String),
    Accent(char, Box<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Letter,
    /// `=`, `+`: room on both sides.
    Between,
    /// `,`: room after.
    After,
    /// `sin`: room after, unless a bracket follows.
    Name,
    Space,
}

const DEEPEST: usize = 48;

struct Reading<'a> {
    rest: &'a str,
    deep: usize,
}

/// One line, for maths within words.
pub fn line(source: &str) -> Option<String> {
    let node = parse(source)?;
    let out = flat(&node);
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}

/// As many lines as it takes, for an equation on its own. All are equally wide.
pub fn lines(source: &str) -> Option<Vec<String>> {
    let node = parse(source)?;
    let block = stack(&node);
    (block.wide > 0).then_some(block.rows)
}

fn parse(source: &str) -> Option<Node> {
    let mut read = Reading {
        rest: source.trim(),
        deep: 0,
    };
    if read.rest.is_empty() {
        return None;
    }
    let mut rows = vec![vec![read.row(&["\\\\", "&"])?]];
    // Lines and columns without an `aligned` round them.
    while !read.rest.is_empty() {
        if read.eat("\\\\") {
            rows.push(vec![read.row(&["\\\\", "&"])?]);
        } else if read.eat("&") {
            rows.last_mut()?.push(read.row(&["\\\\", "&"])?);
        } else {
            return None;
        }
    }
    if rows.len() == 1 && rows[0].len() == 1 {
        return rows.pop()?.pop();
    }
    Some(Node::Grid(rows))
}

impl<'a> Reading<'a> {
    fn eat(&mut self, what: &str) -> bool {
        match self.rest.strip_prefix(what) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    fn blanks(&mut self) {
        self.rest = self.rest.trim_start();
    }

    /// Everything up to one of `ends`, or the end.
    fn row(&mut self, ends: &[&str]) -> Option<Node> {
        self.deep += 1;
        if self.deep > DEEPEST {
            return None;
        }
        let mut out: Vec<Node> = Vec::new();
        loop {
            self.blanks();
            if self.rest.is_empty() || ends.iter().any(|end| self.ends(end)) {
                break;
            }
            if self.rest.starts_with(['^', '_']) {
                let up = self.rest.starts_with('^');
                self.rest = &self.rest[1..];
                let to = self.one()?;
                let base = out.pop().unwrap_or(Node::Row(Vec::new()));
                out.push(scripted(base, up, to)?);
                continue;
            }
            if self.rest.starts_with('\'') {
                let count = self.rest.bytes().take_while(|byte| *byte == b'\'').count();
                self.rest = &self.rest[count..];
                out.push(Node::Word("′".repeat(count), Kind::Letter));
                continue;
            }
            if self.eat("\\over") {
                let top = Node::Row(std::mem::take(&mut out));
                let under = self.row(ends)?;
                out.push(Node::Over(Box::new(top), Box::new(under), true));
                break;
            }
            if self.eat("\\limits") {
                if let Some(Node::Script { limits, .. }) = out.last_mut() {
                    *limits = true;
                }
                continue;
            }
            if self.eat("\\nolimits") || self.eat("\\displaystyle") || self.eat("\\textstyle") {
                continue;
            }
            out.push(self.one()?);
        }
        self.deep -= 1;
        Some(if out.len() == 1 {
            out.remove(0)
        } else {
            Node::Row(out)
        })
    }

    /// Whether what follows is this end. `\right` isn't `\rightarrow`.
    fn ends(&self, end: &str) -> bool {
        self.rest.strip_prefix(end).is_some_and(|rest| {
            !end.ends_with(|c: char| c.is_ascii_alphabetic())
                || !rest.starts_with(|c: char| c.is_ascii_alphabetic())
        })
    }

    fn group(&mut self) -> Option<Node> {
        self.blanks();
        if !self.eat("{") {
            return self.one();
        }
        let node = self.row(&["}"])?;
        self.eat("}").then_some(node)
    }

    /// The letters between braces, as they are.
    fn raw(&mut self) -> Option<&'a str> {
        self.blanks();
        let inside = self.rest.strip_prefix('{')?;
        let mut deep = 1;
        for (at, c) in inside.char_indices() {
            deep += match c {
                '{' => 1,
                '}' => -1,
                _ => 0,
            };
            if deep == 0 {
                self.rest = &inside[at + 1..];
                return Some(&inside[..at]);
            }
        }
        None
    }

    fn fence(&mut self) -> Option<String> {
        self.blanks();
        if self.rest.starts_with('\\') {
            let name = self.command()?;
            return Some(
                match name {
                    "{" => "{",
                    "}" => "}",
                    "|" | "Vert" | "lVert" | "rVert" => "‖",
                    "vert" | "lvert" | "rvert" => "|",
                    "langle" => "⟨",
                    "rangle" => "⟩",
                    "lfloor" => "⌊",
                    "rfloor" => "⌋",
                    "lceil" => "⌈",
                    "rceil" => "⌉",
                    _ => return None,
                }
                .into(),
            );
        }
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[c.len_utf8()..];
        Some(if c == '.' { String::new() } else { c.into() })
    }

    fn command(&mut self) -> Option<&'a str> {
        let rest = self.rest.strip_prefix('\\')?;
        let len = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let len = if len == 0 {
            rest.chars().next()?.len_utf8()
        } else {
            len
        };
        self.rest = &rest[len..];
        Some(&rest[..len])
    }

    fn one(&mut self) -> Option<Node> {
        self.blanks();
        let c = self.rest.chars().next()?;
        match c {
            '{' => self.group(),
            '}' | '&' | '#' | '%' | '$' | '^' | '_' => None,
            '\\' => {
                let name = self.command()?;
                self.deep += 1;
                if self.deep > DEEPEST {
                    return None;
                }
                let known = self.known(name);
                self.deep -= 1;
                known
            }
            '0'..='9' => {
                let len = self
                    .rest
                    .find(|c: char| !c.is_ascii_digit() && c != '.')
                    .unwrap_or(self.rest.len());
                let (word, rest) = self.rest.split_at(len);
                self.rest = rest;
                Some(Node::Word(word.into(), Kind::Letter))
            }
            _ => {
                self.rest = &self.rest[c.len_utf8()..];
                Some(match c {
                    '=' | '<' | '>' | '+' => Node::Word(c.into(), Kind::Between),
                    '-' => Node::Word("−".into(), Kind::Between),
                    '*' => Node::Word("∗".into(), Kind::Between),
                    ',' | ';' => Node::Word(c.into(), Kind::After),
                    ':' => Node::Word(c.into(), Kind::Between),
                    '~' => Node::Word(" ".into(), Kind::Space),
                    c if c.is_control() => return None,
                    c => Node::Word(slanted(c), Kind::Letter),
                })
            }
        }
    }

    fn known(&mut self, name: &str) -> Option<Node> {
        let word = |text: &str, kind| Some(Node::Word(text.into(), kind));
        match name {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                let (top, under) = (self.group()?, self.group()?);
                Some(Node::Over(Box::new(top), Box::new(under), true))
            }
            "binom" | "dbinom" | "tbinom" => {
                let (top, under) = (self.group()?, self.group()?);
                let inside = Node::Over(Box::new(top), Box::new(under), false);
                Some(Node::Fence("(".into(), Box::new(inside), ")".into()))
            }
            "sqrt" => {
                self.blanks();
                let which = if self.eat("[") {
                    let which = self.row(&["]"])?;
                    self.eat("]").then_some(())?;
                    Some(Box::new(which))
                } else {
                    None
                };
                Some(Node::Root(which, Box::new(self.group()?)))
            }
            "left" => {
                let open = self.fence()?;
                let inside = self.row(&["\\right"])?;
                self.eat("\\right").then_some(())?;
                let close = self.fence()?;
                Some(Node::Fence(open, Box::new(inside), close))
            }
            "begin" => self.begin(),
            "text" | "textrm" | "mbox" | "textit" | "textbf" => {
                let words = self.raw()?;
                word(words, Kind::Letter)
            }
            "mathrm" | "operatorname" | "mathsf" | "mathtt" | "rm" => {
                let words = self.raw()?;
                if words.contains(['\\', '{', '^', '_']) {
                    return None;
                }
                let kind = if name == "operatorname" {
                    Kind::Name
                } else {
                    Kind::Letter
                };
                word(words, kind)
            }
            "mathbb" | "mathcal" | "mathscr" | "mathfrak" | "mathbf" | "boldsymbol" | "bm" => {
                let words = self.raw()?;
                let set: Option<String> = words.chars().map(|c| dressed(name, c)).collect();
                word(&set?, Kind::Letter)
            }
            "hat" | "widehat" => self.accent('\u{302}'),
            "bar" | "overline" => self.accent('\u{304}'),
            "vec" | "overrightarrow" => self.accent('\u{20d7}'),
            "dot" => self.accent('\u{307}'),
            "ddot" => self.accent('\u{308}'),
            "tilde" | "widetilde" => self.accent('\u{303}'),
            "underline" => self.accent('\u{332}'),
            "not" => {
                let Node::Word(mut sign, kind) = self.one()? else {
                    return None;
                };
                sign.push('\u{338}');
                Some(Node::Word(sign, kind))
            }
            "," | ":" | ";" | " " | "quad" | "qquad" => word(
                match name {
                    "quad" => "  ",
                    "qquad" => "    ",
                    _ => " ",
                },
                Kind::Space,
            ),
            "!" => word("", Kind::Space),
            "{" | "}" | "%" | "$" | "#" | "&" | "_" => word(name, Kind::Letter),
            "|" => word("‖", Kind::Letter),
            "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" | "Bigl" | "Bigr" => {
                let fence = self.fence()?;
                word(&fence, Kind::Letter)
            }
            _ => {
                let (_, text, kind) = SIGNS
                    .iter()
                    .find(|(sign, ..)| *sign == name)
                    .copied()
                    .or_else(|| {
                        NAMES
                            .iter()
                            .find(|sign| **sign == name)
                            .map(|sign| (*sign, *sign, Kind::Name))
                    })?;
                word(text, kind)
            }
        }
    }

    fn accent(&mut self, mark: char) -> Option<Node> {
        Some(Node::Accent(mark, Box::new(self.group()?)))
    }

    fn begin(&mut self) -> Option<Node> {
        let name = self.raw()?;
        if name == "array" {
            self.raw()?;
        }
        let end = format!("\\end{{{name}}}");
        let mut rows = vec![Vec::new()];
        loop {
            let cell = self.row(&["&", "\\\\", "\\end"])?;
            rows.last_mut()?.push(cell);
            if self.eat("&") {
                continue;
            }
            if self.eat("\\\\") {
                self.blanks();
                if self.ends("\\end") {
                    self.eat(&end).then_some(())?;
                    break;
                }
                rows.push(Vec::new());
                continue;
            }
            self.eat(&end).then_some(())?;
            break;
        }
        let grid = Box::new(Node::Grid(rows));
        let (open, close) = match name.trim_end_matches('*') {
            "matrix" | "array" | "aligned" | "align" | "gathered" | "gather" | "split"
            | "equation" => return Some(*grid),
            "pmatrix" => ("(", ")"),
            "bmatrix" => ("[", "]"),
            "Bmatrix" => ("{", "}"),
            "vmatrix" => ("|", "|"),
            "Vmatrix" => ("‖", "‖"),
            "cases" => ("{", ""),
            _ => return None,
        };
        Some(Node::Fence(open.into(), grid, close.into()))
    }
}

fn scripted(base: Node, up: bool, to: Node) -> Option<Node> {
    let to = Some(Box::new(to));
    Some(match base {
        Node::Script {
            base,
            low,
            high,
            limits,
        } if (if up { &high } else { &low }).is_none() => {
            let (low, high) = if up { (low, to) } else { (to, high) };
            Node::Script {
                base,
                low,
                high,
                limits,
            }
        }
        base => {
            let limits = matches!(&base, Node::Word(word, _) if LIMITS.contains(&word.as_str()));
            let (low, high) = if up { (None, to) } else { (to, None) };
            Node::Script {
                base: Box::new(base),
                low,
                high,
                limits,
            }
        }
    })
}

const LIMITS: [&str; 14] = [
    "∑", "∏", "∐", "⋃", "⋂", "lim", "max", "min", "sup", "inf", "limsup", "liminf", "argmax",
    "argmin",
];

/// Letters lean in mathematics; there are letters made so. Terminals without them show a box, so
/// they stay upright: read rightly everywhere is worth more.
fn slanted(c: char) -> String {
    c.into()
}

fn dressed(how: &str, c: char) -> Option<char> {
    if !c.is_ascii_alphanumeric() {
        return None;
    }
    let from = |upper: u32, lower: u32| {
        let at = if c.is_ascii_uppercase() {
            upper + (c as u32 - 'A' as u32)
        } else if c.is_ascii_lowercase() {
            lower + (c as u32 - 'a' as u32)
        } else {
            return None;
        };
        char::from_u32(at)
    };
    match how {
        "mathbb" => match c {
            'C' => Some('ℂ'),
            'H' => Some('ℍ'),
            'N' => Some('ℕ'),
            'P' => Some('ℙ'),
            'Q' => Some('ℚ'),
            'R' => Some('ℝ'),
            'Z' => Some('ℤ'),
            '0'..='9' => char::from_u32(0x1d7d8 + (c as u32 - '0' as u32)),
            _ => from(0x1d538, 0x1d552),
        },
        "mathcal" | "mathscr" => match c {
            'B' => Some('ℬ'),
            'E' => Some('ℰ'),
            'F' => Some('ℱ'),
            'H' => Some('ℋ'),
            'I' => Some('ℐ'),
            'L' => Some('ℒ'),
            'M' => Some('ℳ'),
            'R' => Some('ℛ'),
            'e' => Some('ℯ'),
            'g' => Some('ℊ'),
            'o' => Some('ℴ'),
            _ => from(0x1d49c, 0x1d4b6),
        },
        "mathfrak" => match c {
            'C' => Some('ℭ'),
            'H' => Some('ℌ'),
            'I' => Some('ℑ'),
            'R' => Some('ℜ'),
            'Z' => Some('ℨ'),
            _ => from(0x1d504, 0x1d51e),
        },
        _ if c.is_ascii_digit() => char::from_u32(0x1d7ce + (c as u32 - '0' as u32)),
        _ => from(0x1d400, 0x1d41a),
    }
}

const HIGH: (&str, &str) = (
    "0123456789+−=()abcdefghijklmnoprstuvwxyzABDEGHIJKLMNOPRTUVWαβγδθφχ′∗∘T",
    "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂᵅᵝᵞᵟᶿᵠᵡ′*°ᵀ",
);
const LOW: (&str, &str) = (
    "0123456789+−=()aehijklmnoprstuvxβγρφχ",
    "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓᵦᵧᵨᵩᵪ",
);

/// Words written small above or below, when there are such letters for all of them.
fn small(words: &str, (from, to): (&str, &str)) -> Option<String> {
    words
        .chars()
        .filter(|c| *c != ' ')
        .map(|c| {
            let at = from.chars().position(|one| one == c)?;
            to.chars().nth(at)
        })
        .collect()
}

/// Whether it stands as one thing without brackets.
fn single(node: &Node) -> bool {
    match node {
        Node::Word(_, kind) => *kind != Kind::Between,
        Node::Fence(..) | Node::Accent(..) => true,
        Node::Script { base, limits, .. } => !limits && single(base),
        Node::Row(all) => {
            all.iter().all(
                |one| matches!(one, Node::Word(word, Kind::Letter) if word.chars().count() == 1),
            ) && all.len() <= 2
        }
        _ => false,
    }
}

fn held(node: &Node) -> String {
    let words = flat(node);
    if single(node) || words.is_empty() {
        words
    } else {
        format!("({words})")
    }
}

/// Puts parts next to each other, with room where signs want it.
fn joined<T>(
    all: &[Node],
    mut put: impl FnMut(&Node) -> T,
    mut room: impl FnMut(&mut Vec<T>),
) -> Vec<T> {
    let mut out = Vec::new();
    for (at, node) in all.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| &all[at]);
        let kind = |node: &Node| match node {
            Node::Word(_, kind) => Some(*kind),
            Node::Script { base, .. } => match &**base {
                Node::Word(_, kind) => Some(*kind),
                _ => None,
            },
            _ => None,
        };
        // A minus with nothing before it is a sign, not a taking away.
        let lone = |at: usize| {
            at == 0
                || matches!(
                    kind(&all[at - 1]),
                    Some(Kind::Between | Kind::After | Kind::Space)
                )
                || matches!(&all[at - 1], Node::Word(word, _) if matches!(word.as_str(), "(" | "[" | "{" | "|"))
        };
        let here = kind(node);
        let opens =
            matches!(node, Node::Word(word, _) if matches!(word.as_str(), "(" | "[" | ")" | "]"));
        let wants = match before.map(kind) {
            None => false,
            Some(Some(Kind::Space)) => false,
            Some(Some(Kind::Between)) => !lone(at - 1),
            Some(Some(Kind::After)) => true,
            Some(Some(Kind::Name)) => {
                !opens && !matches!(node, Node::Fence(..)) || here == Some(Kind::Between)
            }
            _ => {
                let opened = matches!(before, Some(Node::Word(word, _)) if matches!(word.as_str(), "(" | "["));
                !opened && matches!(here, Some(Kind::Between | Kind::Name))
            }
        };
        if wants && here != Some(Kind::Space) {
            room(&mut out);
        }
        out.push(put(node));
    }
    out
}

fn flat(node: &Node) -> String {
    match node {
        Node::Row(all) => joined(all, flat, |out| out.push(" ".into())).concat(),
        Node::Word(word, _) => word.clone(),
        Node::Over(top, under, true) => {
            let plain = |node: &Node| flat(node);
            match (plain(top).as_str(), plain(under).as_str()) {
                ("1", "2") => "½".into(),
                ("1", "3") => "⅓".into(),
                ("2", "3") => "⅔".into(),
                ("1", "4") => "¼".into(),
                ("3", "4") => "¾".into(),
                _ => format!("{}/{}", held(top), held(under)),
            }
        }
        Node::Over(top, under, false) => format!("{} over {}", flat(top), flat(under)),
        Node::Root(which, body) => {
            let sign = match which.as_deref().map(flat) {
                None => "√".into(),
                Some(which) if which == "3" => "∛".into(),
                Some(which) if which == "4" => "∜".into(),
                Some(which) => small(&which, HIGH).unwrap_or_else(|| format!("({which})")) + "√",
            };
            format!("{sign}{}", held(body))
        }
        Node::Script {
            base, low, high, ..
        } => {
            let mut out = if single(base) || matches!(**base, Node::Row(ref all) if all.is_empty())
            {
                flat(base)
            } else {
                held(base)
            };
            for (part, set, mark) in [(low, LOW, '_'), (high, HIGH, '^')] {
                let Some(part) = part else { continue };
                let words = flat(part);
                match small(&words, set) {
                    Some(small) => out.push_str(&small),
                    None if words.chars().count() == 1 => out.push_str(&format!("{mark}{words}")),
                    None => out.push_str(&format!("{mark}({words})")),
                }
            }
            out
        }
        Node::Grid(rows) => rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(flat)
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("; "),
        Node::Fence(open, body, close) => format!("{open}{}{close}", flat(body)),
        Node::Accent(mark, body) => accented(*mark, &flat(body)),
    }
}

fn accented(mark: char, words: &str) -> String {
    let all = matches!(mark, '\u{304}' | '\u{332}');
    let count = words.chars().count();
    let mut out = String::new();
    for (at, c) in words.chars().enumerate() {
        out.push(c);
        if all && c != ' ' || at == (count - 1) / 2 && !all {
            out.push(mark);
        }
    }
    out
}

/// Lines of the same width, and the one that lines up with the words beside it.
#[derive(Debug, Clone)]
struct Stack {
    rows: Vec<String>,
    base: usize,
    wide: usize,
}

impl Stack {
    fn of(words: String) -> Self {
        Self {
            wide: usize::from(text::width(&words)),
            rows: vec![words],
            base: 0,
        }
    }

    fn blank(wide: usize) -> String {
        " ".repeat(wide)
    }

    /// Set in the middle of a wider space.
    fn widen(self, wide: usize) -> Self {
        let left = wide.saturating_sub(self.wide) / 2;
        let right = wide.saturating_sub(self.wide + left);
        Self {
            rows: self
                .rows
                .iter()
                .map(|row| format!("{}{row}{}", Self::blank(left), Self::blank(right)))
                .collect(),
            base: self.base,
            wide: wide.max(self.wide),
        }
    }

    fn beside(parts: Vec<Stack>) -> Self {
        let base = parts.iter().map(|part| part.base).max().unwrap_or(0);
        let under = parts
            .iter()
            .map(|part| part.rows.len() - part.base)
            .max()
            .unwrap_or(1);
        let mut rows = vec![String::new(); base + under];
        let mut wide = 0;
        for part in parts {
            for (at, row) in rows.iter_mut().enumerate() {
                match (at + part.base)
                    .checked_sub(base)
                    .and_then(|at| part.rows.get(at))
                {
                    Some(words) => row.push_str(words),
                    None => row.push_str(&Self::blank(part.wide)),
                }
            }
            wide += part.wide;
        }
        Self { rows, base, wide }
    }

    fn above(parts: Vec<Stack>, base: usize) -> Self {
        let wide = parts.iter().map(|part| part.wide).max().unwrap_or(0);
        Self {
            rows: parts
                .into_iter()
                .flat_map(|part| part.widen(wide).rows)
                .collect(),
            base,
            wide,
        }
    }

    fn fenced(self, open: &str, close: &str) -> Self {
        let (high, base) = (self.rows.len(), self.base);
        let side = |sign: &str| {
            let rows: Vec<String> = match (sign, high) {
                ("", _) => return None,
                (sign, 1) => vec![sign.into()],
                (sign, high) => {
                    let (top, middle, foot, waist) = match sign {
                        "(" => ("⎛", "⎜", "⎝", "⎜"),
                        ")" => ("⎞", "⎟", "⎠", "⎟"),
                        "[" => ("⎡", "⎢", "⎣", "⎢"),
                        "]" => ("⎤", "⎥", "⎦", "⎥"),
                        "{" if high > 2 => ("⎧", "⎪", "⎩", "⎨"),
                        "}" if high > 2 => ("⎫", "⎪", "⎭", "⎬"),
                        "{" => ("⎰", "", "⎱", ""),
                        "}" => ("⎱", "", "⎰", ""),
                        other => (other, other, other, other),
                    };
                    (0..high)
                        .map(|at| {
                            if at == 0 {
                                top
                            } else if at + 1 == high {
                                foot
                            } else if at == high / 2 {
                                waist
                            } else {
                                middle
                            }
                        })
                        .map(String::from)
                        .collect()
                }
            };
            Some(Stack {
                wide: usize::from(text::width(&rows[0])),
                rows,
                base,
            })
        };
        let parts = [side(open), Some(self), side(close)];
        Self::beside(parts.into_iter().flatten().collect())
    }
}

fn stack(node: &Node) -> Stack {
    match node {
        Node::Row(all) => {
            let parts = joined(all, stack, |out| out.push(Stack::of(" ".into())));
            if parts.is_empty() {
                Stack::of(String::new())
            } else {
                Stack::beside(parts)
            }
        }
        Node::Over(top, under, bar) => {
            let (top, under) = (stack(top), stack(under));
            let wide = top.wide.max(under.wide) + if *bar { 2 } else { 0 };
            let base = top.rows.len();
            if *bar {
                Stack::above(vec![top, Stack::of("─".repeat(wide.max(1))), under], base)
            } else {
                Stack::above(vec![top, Stack::of(String::new()), under], base)
            }
        }
        Node::Root(which, body) => {
            let inside = stack(body);
            if inside.rows.len() == 1 {
                let sign = match which.as_deref() {
                    None => "√".to_string(),
                    Some(which) => flat(&Node::Root(
                        Some(Box::new(which.clone())),
                        Box::new(Node::Row(Vec::new())),
                    )),
                };
                let roof = Stack::of("_".repeat(inside.wide.max(1)));
                let wide = usize::from(text::width(&sign));
                let left = Stack {
                    rows: vec![Stack::blank(wide), sign],
                    base: 1,
                    wide,
                };
                return Stack::beside(vec![left, Stack::above(vec![roof, inside], 1)]);
            }
            let high = inside.rows.len();
            let base = inside.base + 1;
            let mut left = vec![" ┌".to_string()];
            left.extend((0..high).map(|at| {
                if at + 1 == high {
                    "╲│".into()
                } else {
                    " │".to_string()
                }
            }));
            let left = Stack {
                rows: left,
                base,
                wide: 2,
            };
            let roof = Stack::of("─".repeat(inside.wide));
            Stack::beside(vec![left, Stack::above(vec![roof, inside], base)])
        }
        Node::Script {
            base,
            low,
            high,
            limits: true,
        } => {
            let sign = stack(base);
            let mut parts = Vec::new();
            let mut line = sign.base;
            if let Some(high) = high {
                let high = stack(high);
                line += high.rows.len();
                parts.push(high);
            }
            parts.push(sign);
            parts.extend(low.as_deref().map(stack));
            Stack::above(parts, line)
        }
        Node::Script {
            base, low, high, ..
        } => {
            let one = |part: &Option<Box<Node>>, set| {
                part.as_deref()
                    .map(|part| (stack(part), small(&flat(part), set)))
            };
            let (low, high) = (one(low, LOW), one(high, HIGH));
            let body = match &**base {
                Node::Row(all) if all.is_empty() => Stack::of(String::new()),
                base if single(base) || matches!(base, Node::Word(..)) => stack(base),
                base => stack(base).fenced("(", ")"),
            };
            // Small letters sit on the same line, when there are some for it all.
            let fits = |part: &Option<(Stack, Option<String>)>| {
                part.as_ref().is_none_or(|(_, small)| small.is_some())
            };
            if body.rows.len() == 1 && fits(&low) && fits(&high) {
                let words: String = [low, high]
                    .into_iter()
                    .flatten()
                    .filter_map(|(_, small)| small)
                    .collect();
                return Stack::beside(vec![body, Stack::of(words)]);
            }
            let (above, under) = (body.base, body.rows.len() - body.base - 1);
            let mut parts = Vec::new();
            let mut line = above;
            if let Some((high, _)) = high {
                line = line.max(high.rows.len() + above.saturating_sub(1));
                let rows = high.rows.len();
                parts.push(high);
                parts.extend((rows..line).map(|_| Stack::of(String::new())));
            } else {
                parts.extend((0..line).map(|_| Stack::of(String::new())));
            }
            parts.push(Stack::of(String::new()));
            parts.extend((1..under).map(|_| Stack::of(String::new())));
            parts.extend(low.map(|(low, _)| low));
            let wide = parts.iter().map(|part| part.wide).max().unwrap_or(0);
            let rows = parts
                .into_iter()
                .flat_map(|part| {
                    let left = part.wide;
                    part.rows
                        .into_iter()
                        .map(move |row| row + &Stack::blank(wide - left))
                })
                .collect();
            Stack::beside(vec![
                body,
                Stack {
                    rows,
                    base: line,
                    wide,
                },
            ])
        }
        Node::Grid(rows) => {
            let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
            let set: Vec<Vec<Stack>> = rows
                .iter()
                .map(|row| row.iter().map(stack).collect())
                .collect();
            let wides: Vec<usize> = (0..columns)
                .map(|at| {
                    set.iter()
                        .filter_map(|row| row.get(at))
                        .map(|cell| cell.wide)
                        .max()
                        .unwrap_or(0)
                })
                .collect();
            let lines: Vec<Stack> = set
                .into_iter()
                .map(|row| {
                    let mut parts = Vec::new();
                    let mut cells = row.into_iter();
                    for (at, wide) in wides.iter().enumerate() {
                        if at > 0 {
                            parts.push(Stack::of("  ".into()));
                        }
                        parts.push(
                            cells
                                .next()
                                .unwrap_or(Stack::of(String::new()))
                                .widen(*wide),
                        );
                    }
                    Stack::beside(parts)
                })
                .collect();
            let high: usize = lines.iter().map(|line| line.rows.len()).sum();
            Stack::above(lines, high / 2)
        }
        Node::Fence(open, body, close) => stack(body).fenced(open, close),
        node => Stack::of(flat(node)),
    }
}

const NAMES: [&str; 27] = [
    "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh",
    "log", "ln", "lg", "exp", "lim", "max", "min", "sup", "inf", "det", "dim", "ker", "gcd", "deg",
    "arg",
];

use Kind::{After, Between, Letter};

const SIGNS: &[(&str, &str, Kind)] = &[
    ("alpha", "α", Letter),
    ("beta", "β", Letter),
    ("gamma", "γ", Letter),
    ("delta", "δ", Letter),
    ("epsilon", "ϵ", Letter),
    ("varepsilon", "ε", Letter),
    ("zeta", "ζ", Letter),
    ("eta", "η", Letter),
    ("theta", "θ", Letter),
    ("vartheta", "ϑ", Letter),
    ("iota", "ι", Letter),
    ("kappa", "κ", Letter),
    ("lambda", "λ", Letter),
    ("mu", "μ", Letter),
    ("nu", "ν", Letter),
    ("xi", "ξ", Letter),
    ("pi", "π", Letter),
    ("rho", "ρ", Letter),
    ("varrho", "ϱ", Letter),
    ("sigma", "σ", Letter),
    ("varsigma", "ς", Letter),
    ("tau", "τ", Letter),
    ("upsilon", "υ", Letter),
    ("phi", "ϕ", Letter),
    ("varphi", "φ", Letter),
    ("chi", "χ", Letter),
    ("psi", "ψ", Letter),
    ("omega", "ω", Letter),
    ("Gamma", "Γ", Letter),
    ("Delta", "Δ", Letter),
    ("Theta", "Θ", Letter),
    ("Lambda", "Λ", Letter),
    ("Xi", "Ξ", Letter),
    ("Pi", "Π", Letter),
    ("Sigma", "Σ", Letter),
    ("Upsilon", "Υ", Letter),
    ("Phi", "Φ", Letter),
    ("Psi", "Ψ", Letter),
    ("Omega", "Ω", Letter),
    ("sum", "∑", Letter),
    ("prod", "∏", Letter),
    ("coprod", "∐", Letter),
    ("int", "∫", Letter),
    ("iint", "∬", Letter),
    ("iiint", "∭", Letter),
    ("oint", "∮", Letter),
    ("bigcup", "⋃", Letter),
    ("bigcap", "⋂", Letter),
    ("infty", "∞", Letter),
    ("partial", "∂", Letter),
    ("nabla", "∇", Letter),
    ("hbar", "ℏ", Letter),
    ("ell", "ℓ", Letter),
    ("Re", "ℜ", Letter),
    ("Im", "ℑ", Letter),
    ("aleph", "ℵ", Letter),
    ("emptyset", "∅", Letter),
    ("varnothing", "∅", Letter),
    ("forall", "∀", Letter),
    ("exists", "∃", Letter),
    ("nexists", "∄", Letter),
    ("neg", "¬", Letter),
    ("lnot", "¬", Letter),
    ("angle", "∠", Letter),
    ("triangle", "△", Letter),
    ("square", "□", Letter),
    ("degree", "°", Letter),
    ("circ", "∘", Letter),
    ("prime", "′", Letter),
    ("dagger", "†", Letter),
    ("ldots", "…", Letter),
    ("dots", "…", Letter),
    ("cdots", "⋯", Letter),
    ("vdots", "⋮", Letter),
    ("ddots", "⋱", Letter),
    ("langle", "⟨", Letter),
    ("rangle", "⟩", Letter),
    ("lfloor", "⌊", Letter),
    ("rfloor", "⌋", Letter),
    ("lceil", "⌈", Letter),
    ("rceil", "⌉", Letter),
    ("lvert", "|", Letter),
    ("rvert", "|", Letter),
    ("vert", "|", Letter),
    ("Vert", "‖", Letter),
    ("backslash", "\\", Letter),
    ("colon", ":", After),
    ("pm", "±", Between),
    ("mp", "∓", Between),
    ("times", "×", Between),
    ("div", "÷", Between),
    ("cdot", "·", Between),
    ("ast", "∗", Between),
    ("star", "⋆", Between),
    ("oplus", "⊕", Between),
    ("ominus", "⊖", Between),
    ("otimes", "⊗", Between),
    ("odot", "⊙", Between),
    ("le", "≤", Between),
    ("leq", "≤", Between),
    ("ge", "≥", Between),
    ("geq", "≥", Between),
    ("ll", "≪", Between),
    ("gg", "≫", Between),
    ("ne", "≠", Between),
    ("neq", "≠", Between),
    ("equiv", "≡", Between),
    ("approx", "≈", Between),
    ("sim", "∼", Between),
    ("simeq", "≃", Between),
    ("cong", "≅", Between),
    ("propto", "∝", Between),
    ("in", "∈", Between),
    ("notin", "∉", Between),
    ("ni", "∋", Between),
    ("subset", "⊂", Between),
    ("subseteq", "⊆", Between),
    ("supset", "⊃", Between),
    ("supseteq", "⊇", Between),
    ("cup", "∪", Between),
    ("cap", "∩", Between),
    ("setminus", "∖", Between),
    ("land", "∧", Between),
    ("wedge", "∧", Between),
    ("lor", "∨", Between),
    ("vee", "∨", Between),
    ("perp", "⊥", Between),
    ("parallel", "∥", Between),
    ("mid", "∣", Between),
    ("vdash", "⊢", Between),
    ("models", "⊨", Between),
    ("to", "→", Between),
    ("rightarrow", "→", Between),
    ("longrightarrow", "⟶", Between),
    ("leftarrow", "←", Between),
    ("gets", "←", Between),
    ("leftrightarrow", "↔", Between),
    ("Rightarrow", "⇒", Between),
    ("implies", "⟹", Between),
    ("Leftarrow", "⇐", Between),
    ("Leftrightarrow", "⇔", Between),
    ("iff", "⟺", Between),
    ("mapsto", "↦", Between),
    ("uparrow", "↑", Between),
    ("downarrow", "↓", Between),
    ("therefore", "∴", Between),
    ("because", "∵", Between),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within_words_it_is_one_line() {
        for (source, shown) in [
            ("x^2", "x²"),
            ("E = mc^2", "E = mc²"),
            ("a_{ij}", "aᵢⱼ"),
            ("\\alpha + \\beta_1", "α + β₁"),
            ("\\frac{1}{2}", "½"),
            ("\\frac{a+b}{c}", "(a + b)/c"),
            ("\\sqrt{x+1}", "√(x + 1)"),
            ("\\sqrt[3]{x}", "∛x"),
            ("\\sum_{i=0}^n i", "∑ᵢ₌₀ⁿi"),
            ("x \\in \\mathbb{R}", "x ∈ ℝ"),
            ("e^{i\\pi} = -1", "e^(iπ) = −1"),
            ("f'(x)", "f′(x)"),
            ("\\sin x", "sin x"),
            ("\\sin(x)", "sin(x)"),
            ("(-1)^n", "(−1)ⁿ"),
            ("\\vec{v}", "v\u{20d7}"),
            ("a \\rightarrow b", "a → b"),
            ("\\left(\\frac{a}{b}\\right)^2", "(a/b)²"),
        ] {
            assert_eq!(line(source).as_deref(), Some(shown), "{source}");
        }
    }

    #[test]
    fn on_its_own_it_stands_over_many() {
        let shown = |source: &str| {
            let lines = lines(source).unwrap_or_else(|| panic!("{source} isn’t known"));
            let wide = text::width(&lines[0]);
            assert!(
                lines.iter().all(|line| text::width(line) == wide),
                "{lines:#?}"
            );
            lines
                .iter()
                .map(|line| line.trim_end().to_string())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            shown("x = \\frac{a+b}{2}"),
            "     a + b\nx = ───────\n       2"
        );
        assert_eq!(shown("\\sum_{i=1}^{n} i"), "  n\n  ∑  i\ni = 1");
        assert_eq!(
            shown("\\begin{pmatrix} a & b \\\\ c & d \\end{pmatrix}"),
            "⎛a  b⎞\n⎝c  d⎠"
        );
        assert_eq!(shown("e^{\\frac{1}{2}}"), "  1\n ───\n  2\ne");
        assert_eq!(shown("a \\\\ b"), "a\nb");
    }

    #[test]
    fn what_isnt_known_is_left_alone() {
        for source in [
            "",
            " ",
            "\\foo{x}",
            "{",
            "}",
            "\\frac{a}",
            "x^",
            "\\left( x",
            "\\begin{x}",
            "a $ b",
            "\\begin{matrix}",
        ] {
            assert_eq!(line(source), None, "{source}");
            assert_eq!(lines(source), None, "{source}");
        }
        let deep = "{".repeat(5000) + &"}".repeat(5000);
        assert_eq!(line(&deep), None);
        assert!(line(&"\\sqrt{".repeat(9000)).is_none());
        assert!(line(&"\\sqrt".repeat(90_000)).is_none());
    }
}
