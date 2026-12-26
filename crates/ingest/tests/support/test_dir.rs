//! Unique scratch directories for tests, shared by the crates through `#[path]`.
//!
//! Each `TestDir` is `<tmp>/luce-<name>-<pid>-<counter>`, so tests in one process, and test
//! runs in different worktrees at the same time, never share a path. It's removed on drop,
//! also when the test panics.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub struct TestDir(PathBuf);

impl TestDir {
    /// A fresh, empty directory.
    pub fn new(name: &str) -> Self {
        let dir = Self::unborn(name);
        std::fs::create_dir_all(&*dir).expect("test dir");
        dir
    }

    /// A unique path that doesn't exist yet; whatever ends up there is removed on drop.
    pub fn unborn(name: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("luce-{name}-{}-{unique}", std::process::id())))
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One file inside its own `TestDir`; the directory goes when this drops.
pub struct TestFile {
    path: PathBuf,
    _dir: TestDir,
}

impl TestFile {
    pub fn new(dir_name: &str, file: &str) -> Self {
        let dir = TestDir::new(dir_name);
        Self {
            path: dir.join(file),
            _dir: dir,
        }
    }
}

impl Deref for TestFile {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestFile {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}
