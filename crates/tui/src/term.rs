//! The terminal itself: what it can do, what it is set to while Luce runs, and putting it back
//! as it was however Luce ends.

use std::io::{self, BufWriter, Stdout, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::clipboard::CopyToClipboard;
use crossterm::cursor::{SetCursorStyle, Show};
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyModifiers,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::style::Print;
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    SetTitle, disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement,
};
use crossterm::{execute, queue};
use luce_api::{Caller, Luce, News};
use ratatui::Terminal as Screen;
use ratatui::backend::CrosstermBackend;
use ratatui::style::Color;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::picker::{Capability, Picker};
use serde_json::Value;

use crate::app::{App, Terminal};
use crate::keys::Can;
use crate::room::Out;
use crate::worker::Msg;

/// Set while the terminal isn't as we found it.
static CHANGED: AtomicBool = AtomicBool::new(false);
static KEYBOARD: AtomicBool = AtomicBool::new(false);

/// Puts the terminal back when dropped, whatever ended us.
struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        restore();
    }
}

fn restore() {
    if !CHANGED.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut out = io::stdout();
    if KEYBOARD.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    // Any one of these may fail on an odd terminal; the rest must still be sent.
    let _ = execute!(
        out,
        EndSynchronizedUpdate,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange
    );
    let _ = execute!(
        out,
        Print("\x1b]112\x07"),
        SetCursorStyle::DefaultUserShape,
        Show,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
}

fn wall() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

/// Keys pressed while Luce was starting. The questions to the terminal would swallow them.
fn typed_already() -> Vec<Event> {
    let mut out = Vec::new();
    while event::poll(Duration::ZERO).unwrap_or(false)
        && let Ok(event) = event::read()
    {
        out.push(match event {
            // Before we asked for keys as they are, Enter came as a new line.
            Event::Key(key) if key == KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL) => {
                Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            }
            event => event,
        });
    }
    out
}

/// Asks the terminal what it is. Needs raw mode, and no one else reading the keyboard.
fn known() -> Terminal {
    let options = QueryStdioOptions {
        timeout_ms: 1000,
        terminal_background_color_osc: true,
        ..Default::default()
    };
    let picker =
        Picker::from_query_stdio_with_options(options).unwrap_or_else(|_| Picker::halfblocks());
    let back = picker.capabilities().iter().find_map(|one| match one {
        Capability::Background(r, g, b) => Some([*r, *g, *b]),
        _ => None,
    });
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    Terminal {
        dark: back.is_none_or(|[r, g, b]| {
            299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000
        }),
        truecolor: truecolor(&var("COLORTERM"), &var("TERM"), &var("TERM_PROGRAM")),
        // These put right-to-left words in order themselves.
        orders: var("TERM") == "xterm-kitty" || var("TERM_PROGRAM") == "Apple_Terminal",
        picker,
        can: Can {
            kitty: false,
            tmux: std::env::var_os("TMUX").is_some(),
        },
        clip: Arc::new(crate::clip::read),
    }
}

fn truecolor(colorterm: &str, term: &str, program: &str) -> bool {
    matches!(colorterm, "truecolor" | "24bit")
        || ["kitty", "ghostty", "direct", "alacritty", "wezterm"]
            .iter()
            .any(|name| term.contains(name))
        || ["ghostty", "iTerm.app", "WezTerm", "rex", "vscode"].contains(&program)
}

pub fn run(luce: Arc<dyn Luce>) -> io::Result<()> {
    // The workers catch their own trips. Only ours ends the app, and it must leave the
    // terminal usable before it says what happened.
    let ui = std::thread::current().id();
    let before = Arc::new(std::panic::take_hook());
    let hook = before.clone();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == ui {
            restore();
            hook(info);
        }
    }));
    let done = within(&luce);
    drop(std::panic::take_hook());
    std::panic::set_hook(Box::new(move |info| before(info)));
    done
}

fn within(luce: &Arc<dyn Luce>) -> io::Result<()> {
    CHANGED.store(true, Ordering::SeqCst);
    let _restore = Restore;
    enable_raw_mode()?;
    let early = typed_already();
    let mut terminal = known();
    let mut out = BufWriter::with_capacity(1 << 16, io::stdout());
    execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange,
        SetCursorStyle::SteadyBar,
        SetTitle("Luce")
    )?;
    // So Ctrl-I isn't Tab and Shift-Enter isn't Enter, where the terminal can say.
    if supports_keyboard_enhancement().unwrap_or(false) {
        KEYBOARD.store(true, Ordering::SeqCst);
        terminal.can.kitty = true;
        execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    let (send, inbox) = channel();
    let mut app = App::new(luce, &send, terminal, Instant::now(), wall());

    asked_to_end(&send);
    for event in early {
        let _ = send.send(Msg::Input(event));
    }
    let keys = send.clone();
    std::thread::spawn(move || {
        while let Ok(event) = event::read() {
            if keys.send(Msg::Input(event)).is_err() {
                return;
            }
        }
        // The window is gone.
        let _ = keys.send(Msg::Lost);
    });
    let (listen, news) = (luce.clone(), send);
    std::thread::spawn(move || {
        loop {
            if let Ok(heard) = listen.listen() {
                while let Ok(one) = heard.recv() {
                    if news.send(Msg::News(one)).is_err() {
                        return;
                    }
                }
            }
            // The Luce that had the library closed. Another takes over, or this one does.
            std::thread::sleep(Duration::from_millis(500));
            let missed = News {
                what: "missed".into(),
                item: None,
                detail: Value::Null,
                by: Caller::Terminal,
            };
            if news.send(Msg::News(missed)).is_err() {
                return;
            }
        }
    });

    let mut screen = Screen::new(CrosstermBackend::new(out))?;
    let mut lamp = None;
    // With no window left there is nothing to draw on, but still words to save.
    let mut gone = false;
    loop {
        app.tick(Instant::now(), wall());
        if app.done {
            break;
        }
        if !gone && show(&mut screen, &mut app, &mut lamp).is_err() {
            gone = true;
            app.handle(Msg::Lost);
        }
        let wait = app.next_wake().map_or(Duration::from_secs(60), |at| {
            at.saturating_duration_since(Instant::now())
        });
        match inbox.recv_timeout(wait) {
            Ok(msg) => {
                app.tick(Instant::now(), wall());
                app.handle(msg);
                // All that came meanwhile is drawn once.
                while let Ok(msg) = inbox.try_recv() {
                    app.handle(msg);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if gone {
        return Ok(());
    }
    if app.is_kitty() && std::env::var_os("TMUX").is_none() {
        // The terminal would keep the pictures otherwise.
        execute!(screen.backend_mut(), Print("\x1b_Ga=d,d=A,q=2\x1b\\"))?;
    }
    flush(screen.backend_mut())
}

/// Draws what there is, and does what was asked of the terminal.
fn show(
    screen: &mut Screen<CrosstermBackend<BufWriter<Stdout>>>,
    app: &mut App,
    lamp: &mut Option<Color>,
) -> io::Result<()> {
    if *lamp != Some(app.theme.accent) {
        *lamp = Some(app.theme.accent);
        if let Color::Rgb(r, g, b) = app.theme.accent {
            queue!(
                screen.backend_mut(),
                Print(format!("\x1b]12;#{r:02x}{g:02x}{b:02x}\x07"))
            )?;
        }
    }
    queue!(screen.backend_mut(), BeginSynchronizedUpdate)?;
    screen.draw(|frame| app.draw(frame))?;
    execute!(screen.backend_mut(), EndSynchronizedUpdate)?;
    for one in std::mem::take(&mut app.room.out) {
        match one {
            Out::Copy(words) => execute!(
                screen.backend_mut(),
                CopyToClipboard::to_clipboard_from(words)
            )?,
            Out::Browse(url) => browse(&url, app),
            Out::Show(path) => {
                if !start(path.as_os_str()) {
                    app.room.say(format!("It is at {}", path.display()));
                }
            }
        }
    }
    Ok(())
}

/// Told to end by the system, or the window closed: save, put the terminal back, then go. Told
/// twice, go at once.
#[cfg(unix)]
fn asked_to_end(send: &std::sync::mpsc::Sender<Msg>) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let send = send.clone();
    let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT]) else {
        return;
    };
    std::thread::spawn(move || {
        for (nth, signal) in signals.forever().enumerate() {
            if nth > 0 || send.send(Msg::Lost).is_err() {
                restore();
                std::process::exit(128 + signal);
            }
        }
    });
}

#[cfg(not(unix))]
fn asked_to_end(_: &std::sync::mpsc::Sender<Msg>) {}

fn flush(out: &mut CrosstermBackend<BufWriter<Stdout>>) -> io::Result<()> {
    Write::flush(out)
}

/// Opens a web address in the browser. Nothing else: a book's link could name anything.
fn browse(url: &str, app: &mut App) {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        app.room
            .say(format!("Luce doesn’t open links like this one: {url}"));
        return;
    }
    if start(url.as_ref()) {
        app.room.say(format!("Opened {url}"));
    } else {
        // Over ssh, or with no browser: the address itself is still of use.
        app.room.say(url);
    }
}

/// Hands an address or a file to the program that opens such things. False when there is none.
fn start(what: &std::ffi::OsStr) -> bool {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let ran = Command::new(program)
        .arg(what)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match ran {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}
