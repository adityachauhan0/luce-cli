//! The whole app, driven as a person drives it.

mod blocks;
mod fuzz;
mod library;
mod media;
mod reading;
mod rig;
mod screens;
mod writing;

use std::cell::OnceCell;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

/// A home folder with a few things in it, the same on every computer. Each test, which is a thread,
/// has its own: some save files there.
pub fn home() -> PathBuf {
    thread_local!(static HOME: OnceCell<Home> = const { OnceCell::new() });
    HOME.with(|home| home.get_or_init(make_home).0.clone())
}

/// Gone when its test is over.
struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn make_home() -> Home {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let nth = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("luce-tui-home-{}-{nth}", std::process::id()));
    for folder in ["Desktop", "Documents/Drafts", "Downloads", "Pictures"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    let picture = |wide, high| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_fn(wide, high, |x, y| {
            image::Rgb([(x * 200 / wide) as u8, (y * 200 / high) as u8, 120])
        })
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
        out.into_inner()
    };
    for (nth, (name, data)) in [
        ("Downloads/Lamp 2.png", picture(48, 32)),
        ("Downloads/Lamp 10.png", picture(32, 48)),
        ("Downloads/a tale.epub", b"a book".to_vec()),
        ("Downloads/letter.pdf", b"%PDF-1.4".to_vec()),
        ("Downloads/rain.mp3", vec![0; 41_000]),
        ("Downloads/walk.mp4", vec![0; 1_300_000]),
        ("Downloads/data.bin", vec![1; 900]),
        ("Downloads/.hidden", b"x".to_vec()),
        ("Documents/notes.md", b"# Notes".to_vec()),
    ]
    .into_iter()
    .enumerate()
    {
        let path = home.join(name);
        std::fs::write(&path, data).unwrap();
        let then = crate::fake::NOW as u64 - 86_400_000 * (nth as u64 + 3);
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(UNIX_EPOCH + Duration::from_millis(then)))
            .unwrap();
    }
    Home(home)
}
