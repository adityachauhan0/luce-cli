//! What was copied, as more than plain words: pictures, files, and text with its shape. The
//! terminal only hands over words, so the computer's own clipboard is asked, by the program each
//! system has for it. Over ssh that is another computer's, and there the words are all there is.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Copied {
    /// A picture, as the file it would be, and how that file's name ends.
    pub picture: Option<(Vec<u8>, &'static str)>,
    pub files: Vec<PathBuf>,
    pub html: Option<String>,
    pub text: String,
}

/// Longer than any of these programs takes, unless it hangs.
const PATIENCE: Duration = Duration::from_secs(5);

/// Runs a program and gives what it prints. Nothing when it isn't there, fails or hangs.
fn said(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    let reading = std::thread::spawn(move || {
        let mut out = Vec::new();
        pipe.read_to_end(&mut out).ok().map(|_| out)
    });
    let until = Instant::now() + PATIENCE;
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if Instant::now() > until => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let out = reading.join().ok()??;
    (status.success() && !out.is_empty()).then_some(out)
}

fn words(out: Option<Vec<u8>>) -> String {
    String::from_utf8_lossy(&out.unwrap_or_default()).into_owned()
}

/// Reads the clipboard of the computer Luce runs on.
pub fn read() -> Copied {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return Copied::default();
    }
    if cfg!(target_os = "macos") {
        mac()
    } else if cfg!(windows) {
        windows()
    } else {
        linux()
    }
}

/// AppleScript prints what it holds as `«data PNGf89504E47…»`, so no file is needed between.
fn mac() -> Copied {
    let info = words(said("osascript", &["-e", "clipboard info"]));
    let has = |kind: &str| info.contains(kind);
    let data = |kind: &str| {
        let ask = format!("the clipboard as «class {kind}»");
        let out = words(said("osascript", &["-e", &ask]));
        unhex(
            out.trim()
                .strip_prefix("«data ")?
                .get(4..)?
                .strip_suffix('»')?,
        )
    };
    let mut out = Copied {
        // Without a language set it would write every é as a question mark.
        text: words(said(
            "env",
            &["LC_CTYPE=UTF-8", "pbpaste", "-Prefer", "txt"],
        )),
        ..Default::default()
    };
    if has("«class furl»") {
        // AppleScript gives only the first of several.
        let ask = "ObjC.import('AppKit');
            const items = $.NSPasteboard.generalPasteboard.pasteboardItems, out = [];
            for (let at = 0; at < items.count; at++) {
                const url = items.objectAtIndex(at).stringForType('public.file-url');
                if (url.js) out.push($.NSURL.URLWithString(url).path.js);
            }
            out.join('\\u0001')";
        let paths = words(said("osascript", &["-l", "JavaScript", "-e", ask]));
        let paths = paths.trim_end_matches('\n').split('\u{1}');
        out.files = paths
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    if has("«class PNGf»") {
        out.picture = data("PNGf").map(|bytes| (bytes, "png"));
    } else if has("TIFF picture") || has("«class TIFF»") {
        out.picture = words(said("osascript", &["-e", "the clipboard as TIFF picture"]))
            .trim()
            .strip_prefix("«data TIFF")
            .and_then(|hex| unhex(hex.strip_suffix('»')?))
            .and_then(|bytes| Some((as_png(&bytes)?, "png")));
    }
    if has("«class HTML»") {
        out.html = data("HTML").map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    }
    out
}

fn linux() -> Copied {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let kinds = if wayland {
        words(said("wl-paste", &["--list-types"]))
    } else {
        words(said(
            "xclip",
            &["-selection", "clipboard", "-t", "TARGETS", "-o"],
        ))
    };
    let get = |kind: &str| {
        if !kinds.lines().any(|line| line == kind) {
            return None;
        }
        if wayland {
            said("wl-paste", &["--no-newline", "--type", kind])
        } else {
            said("xclip", &["-selection", "clipboard", "-t", kind, "-o"])
        }
    };
    let mut out = Copied {
        text: words(get("text/plain;charset=utf-8").or_else(|| get("UTF8_STRING"))),
        html: get("text/html").map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        ..Default::default()
    };
    if out.text.is_empty() {
        out.text = words(get("text/plain"));
    }
    out.files = words(get("text/uri-list"))
        .lines()
        .filter_map(|line| line.trim().strip_prefix("file://"))
        .map(|path| crate::app::unescape(path).into())
        .collect();
    out.picture = get("image/png")
        .map(|bytes| (bytes, "png"))
        .or_else(|| get("image/jpeg").map(|bytes| (bytes, "jpg")));
    out
}

fn windows() -> Copied {
    let run = |script: &str| {
        words(said(
            "powershell",
            &["-NoProfile", "-STA", "-Command", script],
        ))
    };
    let picture = run(
        "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \
         $p=[Windows.Forms.Clipboard]::GetImage(); if($p){$m=New-Object IO.MemoryStream; \
         $p.Save($m,[Drawing.Imaging.ImageFormat]::Png); \
         [BitConverter]::ToString($m.ToArray()).Replace('-','')}",
    );
    let files = run("Add-Type -AssemblyName System.Windows.Forms; \
         [Console]::OutputEncoding=[Text.Encoding]::UTF8; \
         [Windows.Forms.Clipboard]::GetFileDropList()");
    let html = run("Add-Type -AssemblyName System.Windows.Forms; \
         [Console]::OutputEncoding=[Text.Encoding]::UTF8; \
         [Windows.Forms.Clipboard]::GetText('Html')");
    Copied {
        picture: unhex(picture.trim()).map(|bytes| (bytes, "png")),
        files: files
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect(),
        // It begins with where its parts are, in lines of their own.
        html: html.find('<').map(|at| html[at..].to_string()),
        text: run("[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Clipboard -Raw"),
    }
}

fn unhex(hex: &str) -> Option<Vec<u8>> {
    let hex = hex.as_bytes();
    let digit = |byte: u8| char::from(byte).to_digit(16);
    (!hex.is_empty() && hex.len().is_multiple_of(2))
        .then(|| {
            hex.chunks(2)
                .map(|two| Some((digit(two[0])? * 16 + digit(two[1])?) as u8))
                .collect()
        })
        .flatten()
}

fn as_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::load_from_memory(bytes)
        .ok()?
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

/// A picture as a file, for as long as it takes to give it to Luce. Gone when dropped.
pub struct Passing {
    folder: PathBuf,
    pub path: PathBuf,
}

impl Passing {
    pub fn new(bytes: &[u8], end: &str) -> std::io::Result<Self> {
        let folder = std::env::temp_dir().join(format!("luce-{}", crate::writer::new_id()));
        std::fs::create_dir(&folder)?;
        let passing = Self {
            path: folder.join(format!("Picture.{end}")),
            folder,
        };
        std::fs::write(&passing.path, bytes)?;
        Ok(passing)
    }
}

impl Drop for Passing {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.folder);
    }
}

/// A photo in a format only the system can read, as one that anything can. `None` for all others,
/// and where there is no program to do it.
pub fn known_picture(path: &std::path::Path) -> Option<Passing> {
    let end = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(end.as_str(), "heic" | "heif" | "avif" | "jxl") {
        return None;
    }
    let passing = Passing::new(b"", "jpg").ok()?;
    let (from, to) = (path.to_str()?, passing.path.to_str()?);
    if cfg!(target_os = "macos") {
        said("sips", &["-s", "format", "jpeg", from, "--out", to])?;
    } else {
        // These say nothing when all goes well.
        let _ = said("magick", &[from, to]).or_else(|| said("heif-convert", &[from, to]));
    }
    let made = std::fs::metadata(&passing.path).is_ok_and(|about| about.len() > 0);
    made.then_some(passing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_applescript_prints_is_read() {
        assert_eq!(unhex("89504E47"), Some(vec![0x89, 0x50, 0x4e, 0x47]));
        assert_eq!(unhex("8"), None);
        assert_eq!(unhex(""), None);
        assert_eq!(unhex("zz"), None);
    }

    #[test]
    fn nothing_is_left_behind() {
        let passing = Passing::new(b"x", "png").unwrap();
        let (path, folder) = (passing.path.clone(), passing.folder.clone());
        assert!(path.is_file());
        drop(passing);
        assert!(!path.exists() && !folder.exists());
    }

    #[test]
    fn a_program_that_isnt_there_says_nothing() {
        assert_eq!(said("no-such-program-at-all", &[]), None);
    }
}
