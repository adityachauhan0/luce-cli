//! HTTPS downloads with resume and sha256, for model files.
//!
//! Files come in ranged requests with a short overall timeout. ureq has no
//! per-read timeout, so this is how a dropped connection surfaces in seconds
//! instead of hanging. Bytes that did arrive are kept, so slow links still finish.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};
use ureq::Agent;

/// Why a file didn't arrive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// The host could not be reached.
    NoNetwork(String),
    /// The server's answer, or what arrived, was wrong.
    BadDownload { file: String, detail: String },
    /// Stopped on request. What arrived stays in the `.part` file.
    Cancelled,
    /// The disk.
    Io(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoNetwork(detail) => write!(f, "No network: {detail}"),
            Self::BadDownload { file, detail } => write!(f, "Bad download of {file}: {detail}"),
            Self::Cancelled => write!(f, "Cancelled"),
            Self::Io(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for FetchError {}

impl From<io::Error> for FetchError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, FetchError>;

const RANGE_BYTES: u64 = 64 << 20;
const ATTEMPT: Duration = Duration::from_secs(30);
/// Attempts in a row that may bring nothing before giving up.
const DRY_ATTEMPTS: u32 = 2;

/// What to fetch and how to check it.
#[derive(Clone, Debug)]
pub struct Fetch<'a> {
    pub url: String,
    pub dest: PathBuf,
    pub bytes: u64,
    pub sha256: &'a str,
}

/// The URL of a pinned file on the Hub.
pub fn hub_url(repo: &str, revision: &str, file: &str) -> String {
    format!("https://huggingface.co/{repo}/resolve/{revision}/{file}")
}

fn agent(url: &str) -> Agent {
    let config = Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(ATTEMPT))
        .http_status_as_error(false);
    // A system proxy can't reach this machine's own loopback.
    let config = if url.contains("//127.0.0.1") {
        config.proxy(None)
    } else {
        config
    };
    config.build().into()
}

/// Whether Hugging Face answers at all. Run before starting a download.
pub fn check_network(url: &str) -> Result<()> {
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into();
    match agent.head(url).call() {
        Ok(_) => Ok(()),
        Err(error) => Err(FetchError::NoNetwork(error.to_string())),
    }
}

/// Fetches one file, picking up from `<dest>.part`. `progress` gets the bytes
/// of this file held so far. A file already whole and matching costs one hash.
pub fn fetch(job: &Fetch<'_>, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Result<()> {
    if job.dest.exists() {
        if sha256_of(&job.dest, cancel)? == job.sha256 {
            progress(job.bytes);
            return Ok(());
        }
        fs::remove_file(&job.dest)?;
    }
    if let Some(parent) = job.dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(&job.dest);
    download(job, &part, cancel, progress)?;

    let digest = sha256_of(&part, cancel)?;
    if digest != job.sha256 {
        let _ = fs::remove_file(&part);
        return Err(FetchError::BadDownload {
            file: name_of(&job.dest),
            detail: format!("sha256 was {digest}, expected {}", job.sha256),
        });
    }
    fs::rename(&part, &job.dest)?;
    Ok(())
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn download(
    job: &Fetch<'_>,
    part: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(part)?;
    let mut have = file.seek(SeekFrom::End(0))?;
    if have > job.bytes {
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        have = 0;
    }
    progress(have);

    let agent = agent(&job.url);
    let mut dry = 0;
    while have < job.bytes {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let before = have;
        let outcome = fetch_range(&agent, job, &mut file, &mut have, cancel, progress);
        match outcome {
            Ok(()) => dry = 0,
            Err(FetchError::NoNetwork(detail)) => {
                dry = if have > before { 0 } else { dry + 1 };
                if dry >= DRY_ATTEMPTS {
                    return Err(FetchError::NoNetwork(detail));
                }
            }
            Err(error) => return Err(error),
        }
    }
    file.sync_all()?;
    Ok(())
}

fn fetch_range(
    agent: &Agent,
    job: &Fetch<'_>,
    file: &mut File,
    have: &mut u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    let last = (*have + RANGE_BYTES).min(job.bytes) - 1;
    let response = agent
        .get(&job.url)
        .header("Range", format!("bytes={have}-{last}"))
        .call()
        .map_err(|error| FetchError::NoNetwork(error.to_string()))?;
    let status = response.status().as_u16();
    match status {
        206 => {}
        // The server ignored the range and is sending the whole file.
        200 => {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            *have = 0;
            progress(0);
        }
        _ => {
            return Err(FetchError::BadDownload {
                file: name_of(&job.dest),
                detail: format!("server answered {status}"),
            });
        }
    }
    let mut body = response.into_body().into_reader();
    let mut buffer = vec![0; 256 << 10];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let read = match body.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(FetchError::NoNetwork(error.to_string())),
        };
        file.write_all(&buffer[..read])?;
        *have += read as u64;
        progress(*have);
    }
}

/// How long a download may bring nothing before it is begun again.
const STALL: Duration = Duration::from_secs(15);

/// Fetches something small enough to hold, whose size nobody says beforehand. Begins again, twice,
/// when the connection drops or stands still. `progress` gets the bytes held so far.
pub fn get(url: &str, most: u64, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>> {
    let mut tries = 3;
    loop {
        tries -= 1;
        match get_once(url, most, progress) {
            Err(FetchError::NoNetwork(_)) if tries > 0 => {
                std::thread::sleep(Duration::from_millis(400))
            }
            done => return done,
        }
    }
}

fn get_once(url: &str, most: u64, progress: &mut dyn FnMut(u64)) -> Result<Vec<u8>> {
    let lost = |detail: &dyn fmt::Display| FetchError::NoNetwork(detail.to_string());
    let (send, parts) = std::sync::mpsc::sync_channel::<Result<Vec<u8>>>(16);
    let address = url.to_string();
    // ureq can't say that a download stands still, so it reads in a thread that can be left behind.
    std::thread::spawn(move || {
        let config = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(600)))
            .user_agent("luce")
            .http_status_as_error(false);
        let config = if address.contains("//127.0.0.1") {
            config.proxy(None)
        } else {
            config
        };
        let agent: Agent = config.build().into();
        let answer = match agent.get(&address).call() {
            Ok(answer) => answer,
            Err(error) => {
                let _ = send.send(Err(FetchError::NoNetwork(error.to_string())));
                return;
            }
        };
        let status = answer.status().as_u16();
        if status != 200 {
            let detail = format!("server answered {status}");
            // A server that is busy may not be in a moment.
            let _ = send.send(Err(if status == 429 || status >= 500 {
                FetchError::NoNetwork(detail)
            } else {
                FetchError::BadDownload {
                    file: address,
                    detail,
                }
            }));
            return;
        }
        let mut body = answer.into_body().into_reader();
        loop {
            let mut part = vec![0; 64 << 10];
            let part = match body.read(&mut part) {
                Ok(read) => {
                    part.truncate(read);
                    Ok(part)
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => Err(FetchError::NoNetwork(error.to_string())),
            };
            // An empty part is the end.
            let last = part.as_ref().map_or(true, Vec::is_empty);
            if send.send(part).is_err() || last {
                return;
            }
        }
    });
    let mut out = Vec::new();
    loop {
        let part = parts
            .recv_timeout(STALL)
            .map_err(|_| lost(&"the download stood still"))??;
        if part.is_empty() {
            return Ok(out);
        }
        out.extend_from_slice(&part);
        if out.len() as u64 > most {
            return Err(FetchError::BadDownload {
                file: url.to_string(),
                detail: "it is larger than it should be".into(),
            });
        }
        progress(out.len() as u64);
    }
}

/// The lowercase hex sha256 of a file.
pub fn sha256_of(path: &Path, cancel: &AtomicBool) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../ingest/tests/support/test_dir.rs"]
mod test_dir;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    struct TestServer {
        url: String,
        requests: Arc<AtomicUsize>,
    }

    /// A tiny HTTP server. `drop_after` cuts each response short after that many bytes.
    fn serve(body: Vec<u8>, ranges: bool, drop_after: Option<usize>) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/file", listener.local_addr().expect("addr"));
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = io::BufReader::new(stream.try_clone().expect("clone"));
                let mut start = 0;
                let mut end = body.len();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                    if let Some(range) = line.to_lowercase().strip_prefix("range: bytes=") {
                        let mut parts = range.trim().split('-');
                        start = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
                        end = parts
                            .next()
                            .and_then(|n| n.parse::<usize>().ok())
                            .map_or(body.len(), |n| n + 1);
                    }
                }
                count.fetch_add(1, Ordering::SeqCst);
                let (status, slice) = if ranges {
                    ("206 Partial Content", &body[start..end.min(body.len())])
                } else {
                    ("200 OK", &body[..])
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let cut = drop_after.unwrap_or(slice.len()).min(slice.len());
                let _ = stream.write_all(&slice[..cut]);
            }
        });
        TestServer { url, requests }
    }

    fn body(len: usize) -> Vec<u8> {
        (0..len).map(|index| (index % 251) as u8).collect()
    }

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    fn scratch(name: &str) -> crate::test_dir::TestDir {
        crate::test_dir::TestDir::new(&format!("fetch-{name}"))
    }

    #[test]
    fn gets_something_whole_or_not_at_all() {
        let bytes = body(300_000);
        let server = serve(bytes.clone(), false, None);
        let mut seen = 0;
        assert_eq!(
            get(&server.url, 1 << 20, &mut |have| seen = have),
            Ok(bytes.clone())
        );
        assert_eq!(seen, 300_000);
        assert!(matches!(
            get(&server.url, 1000, &mut |_| ()),
            Err(FetchError::BadDownload { .. })
        ));
        // Cut short each time: tried three times, and never handed over as if it were whole.
        let server = serve(bytes, false, Some(1000));
        assert!(matches!(
            get(&server.url, 1 << 20, &mut |_| ()),
            Err(FetchError::NoNetwork(_))
        ));
        assert_eq!(server.requests.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn resumes_from_a_part_file() {
        let bytes = body(100_000);
        let server = serve(bytes.clone(), true, None);
        let dir = scratch("resume");
        let dest = dir.join("model.bin");
        fs::write(part_path(&dest), &bytes[..40_000]).expect("part");
        let sha = sha(&bytes);
        let job = Fetch {
            url: server.url,
            dest: dest.clone(),
            bytes: bytes.len() as u64,
            sha256: &sha,
        };
        let mut first = None;
        fetch(&job, &AtomicBool::new(false), &mut |have| {
            first.get_or_insert(have);
        })
        .expect("fetch");
        assert_eq!(first, Some(40_000));
        assert_eq!(fs::read(&dest).expect("read"), bytes);
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn a_server_without_ranges_restarts_cleanly() {
        let bytes = body(50_000);
        let server = serve(bytes.clone(), false, None);
        let dir = scratch("norange");
        let dest = dir.join("model.bin");
        fs::write(part_path(&dest), &bytes[..10_000]).expect("part");
        let sha = sha(&bytes);
        let job = Fetch {
            url: server.url,
            dest: dest.clone(),
            bytes: bytes.len() as u64,
            sha256: &sha,
        };
        fetch(&job, &AtomicBool::new(false), &mut |_| {}).expect("fetch");
        assert_eq!(fs::read(&dest).expect("read"), bytes);
    }

    #[test]
    fn a_dropped_connection_keeps_going_from_where_it_got_to() {
        let bytes = body(30_000);
        let server = serve(bytes.clone(), true, Some(8_000));
        let dir = scratch("drop");
        let dest = dir.join("model.bin");
        let sha = sha(&bytes);
        let job = Fetch {
            url: server.url,
            dest: dest.clone(),
            bytes: bytes.len() as u64,
            sha256: &sha,
        };
        fetch(&job, &AtomicBool::new(false), &mut |_| {}).expect("fetch");
        assert_eq!(fs::read(&dest).expect("read"), bytes);
        assert!(server.requests.load(Ordering::SeqCst) >= 4);
    }

    #[test]
    fn a_wrong_hash_is_rejected_and_not_kept() {
        let bytes = body(1_000);
        let server = serve(bytes.clone(), true, None);
        let dir = scratch("hash");
        let dest = dir.join("model.bin");
        let wrong = "0".repeat(64);
        let job = Fetch {
            url: server.url,
            dest: dest.clone(),
            bytes: bytes.len() as u64,
            sha256: &wrong,
        };
        let outcome = fetch(&job, &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(outcome, Err(FetchError::BadDownload { .. })));
        assert!(!dest.exists());
        assert!(!part_path(&dest).exists());
    }

    #[test]
    fn a_whole_file_is_not_fetched_again() {
        let bytes = body(1_000);
        let server = serve(bytes.clone(), true, None);
        let dir = scratch("whole");
        let dest = dir.join("model.bin");
        fs::write(&dest, &bytes).expect("write");
        let sha = sha(&bytes);
        let job = Fetch {
            url: server.url,
            dest,
            bytes: bytes.len() as u64,
            sha256: &sha,
        };
        fetch(&job, &AtomicBool::new(false), &mut |_| {}).expect("fetch");
        assert_eq!(server.requests.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn cancel_stops_and_leaves_the_part_file() {
        let bytes = body(10_000);
        let server = serve(bytes.clone(), true, None);
        let dir = scratch("cancel");
        let dest = dir.join("model.bin");
        fs::write(part_path(&dest), &bytes[..100]).expect("part");
        let sha = sha(&bytes);
        let job = Fetch {
            url: server.url,
            dest: dest.clone(),
            bytes: bytes.len() as u64,
            sha256: &sha,
        };
        let outcome = fetch(&job, &AtomicBool::new(true), &mut |_| {});
        assert_eq!(outcome, Err(FetchError::Cancelled));
        assert!(part_path(&dest).exists());
    }

    #[test]
    fn no_server_means_no_network() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}/file", listener.local_addr().expect("addr"));
        drop(listener);
        let dir = scratch("offline");
        let sha = "0".repeat(64);
        let job = Fetch {
            url,
            dest: dir.join("model.bin"),
            bytes: 10,
            sha256: &sha,
        };
        let outcome = fetch(&job, &AtomicBool::new(false), &mut |_| {});
        assert!(matches!(outcome, Err(FetchError::NoNetwork(_))));
    }
}
