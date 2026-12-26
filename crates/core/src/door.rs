//! The door: how everyone outside this process reaches the engine, and how a library has one
//! engine at a time.
//!
//! Whoever opens the library first holds its lock. A Luce that stays open (the terminal
//! app) also listens on a private socket, and anyone who comes later talks to it there. When nobody
//! is home, `connect` starts the engine right here. Callers can't tell which it was.
//!
//! On the socket, each line is one JSON message:
//! `{"hello":1,"caller":"cli"}`, then `{"id":1,"command":"search","args":{…}}`, answered by
//! `{"id":1,"ok":…}` or `{"id":1,"error":…}`. After `{"listen":true}` that connection carries only
//! news, one line each.

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel, sync_channel};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use interprocess::local_socket::traits::{ListenerExt, Stream as _};
use interprocess::local_socket::{GenericFilePath, ListenerOptions, Stream, ToFsName};
use luce_api::{Caller, Code, Error, Luce, News, Result};
use notify::Watcher;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::engine::{Engine, WAITING};
use crate::oops;

const PROTOCOL: u32 = 1;
/// The longest message taken. A whole pasted book fits; an endless line doesn't.
const LONGEST: u64 = 64 << 20;

#[derive(Serialize, Deserialize)]
struct Hello {
    hello: u32,
    #[serde(default)]
    caller: Caller,
}

#[derive(Default, Serialize, Deserialize)]
struct Request {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    command: String,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    listen: bool,
}

#[derive(Serialize, Deserialize)]
struct Answer {
    id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ok: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<Error>,
}

/// The one who has the library open, and lets others in.
struct Host {
    engine: Arc<Engine>,
    socket: Option<PathBuf>,
    _watcher: Option<notify::RecommendedWatcher>,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some(socket) = &self.socket {
            std::fs::remove_file(socket).ok();
            std::fs::remove_file(self.engine.home.join(".index/door")).ok();
        }
    }
}

/// Opens the library at `home`, or joins the Luce that has it open. `stay`: this process will stay
/// a while, so let others in through the socket.
pub fn connect(home: &Path, caller: Caller, stay: bool) -> Result<Arc<dyn Luce>> {
    connect_within(home, caller, stay, Duration::from_secs(15))
}

pub fn connect_within(
    home: &Path,
    caller: Caller,
    stay: bool,
    patience: Duration,
) -> Result<Arc<dyn Luce>> {
    let link = Link {
        home: home.to_path_buf(),
        caller,
        stay,
        patience,
        to: RwLock::new(None),
    };
    link.reach()?;
    Ok(Arc::new(link))
}

enum To {
    Here(Arc<dyn Luce>, #[allow(dead_code)] Arc<Host>),
    There(Arc<Remote>),
}

impl Clone for To {
    fn clone(&self) -> Self {
        match self {
            To::Here(luce, host) => To::Here(luce.clone(), host.clone()),
            To::There(remote) => To::There(remote.clone()),
        }
    }
}

/// The way to the engine, found again when the Luce that had it closes.
struct Link {
    home: PathBuf,
    caller: Caller,
    stay: bool,
    patience: Duration,
    to: RwLock<Option<To>>,
}

impl Link {
    fn reach(&self) -> Result<To> {
        if let Some(to) = &*self
            .to
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            return Ok(to.clone());
        }
        let mut place = self
            .to
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(to) = &*place {
            return Ok(to.clone());
        }
        let to = open(&self.home, self.caller, self.stay, self.patience)?;
        *place = Some(to.clone());
        Ok(to)
    }

    fn lost(&self, remote: &Arc<Remote>) {
        let mut place = self
            .to
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if matches!(&*place, Some(To::There(now)) if Arc::ptr_eq(now, remote)) {
            *place = None;
        }
    }
}

impl Luce for Link {
    fn call(&self, command: &str, args: Value) -> Result<Value> {
        let mut tries = 0;
        loop {
            let remote = match self.reach()? {
                To::Here(luce, _) => return luce.call(command, args),
                To::There(remote) => remote,
            };
            let mut done = remote.call(command, &args);
            if let Err(Broken::InUse) = done {
                // While one command is being done, another goes by a line of its own.
                done = Remote::open(&self.home, self.caller)
                    .map_err(|_| Broken::BeforeSending)
                    .and_then(|own| own.call(command, &args));
            }
            match done {
                Ok(answer) => return answer,
                Err(broken) => {
                    self.lost(&remote);
                    // Once a command was sent it may have been done, so it isn't sent twice.
                    tries += 1;
                    if matches!(broken, Broken::AfterSending) || tries > 2 {
                        return Err(Error::new(
                            Code::Busy,
                            "The Luce that was open closed just now. Look whether that was done, then try again.",
                        ));
                    }
                }
            }
        }
    }

    fn listen(&self) -> Result<Receiver<News>> {
        let first = loop {
            match self.reach()? {
                To::Here(luce, _) => return luce.listen(),
                To::There(remote) => {
                    match Remote::open(&self.home, self.caller).and_then(Remote::into_news) {
                        Ok(first) => break first,
                        // That Luce has closed. `reach` finds the next one, or becomes it, or gives up.
                        Err(_) => self.lost(&remote),
                    }
                }
            }
        };
        // When full this waits, so whoever doesn't listen is let go by the engine, here as there.
        let (send, receive) = sync_channel(WAITING);
        std::thread::spawn(move || {
            // Until that Luce closes. Whoever listens then asks again: a closed channel says so.
            for line in first.lines().map_while(io::Result::ok) {
                let Ok(news) = serde_json::from_str::<News>(&line) else {
                    continue;
                };
                if send.send(news).is_err() {
                    break;
                }
            }
        });
        Ok(receive)
    }
}

fn open(home: &Path, caller: Caller, stay: bool, patience: Duration) -> Result<To> {
    let inside = home.join(".index");
    let new = !home.exists();
    std::fs::create_dir_all(&inside).map_err(oops)?;
    // What someone reads and writes is theirs alone, on a computer others use too.
    #[cfg(unix)]
    if new {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).map_err(oops)?;
    }
    #[cfg(not(unix))]
    let _ = new;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o700)).map_err(oops)?;
    }
    let home = home.canonicalize().map_err(oops)?;
    let started = Instant::now();
    loop {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(inside.join("lock"))
            .map_err(oops)?;
        if lock.try_lock().is_ok() {
            let engine = Engine::open(&home, lock)?;
            let (socket, watcher) = if stay {
                (Some(serve(&engine)?), watch(&engine))
            } else {
                (None, None)
            };
            let hand = engine.hand_to(caller);
            return Ok(To::Here(
                hand,
                Arc::new(Host {
                    engine,
                    socket,
                    _watcher: watcher,
                }),
            ));
        }
        if let Ok(remote) = Remote::open_within(&home, caller, patience) {
            return Ok(To::There(Arc::new(remote)));
        }
        // A command that is almost done, or a Luce that is just opening.
        if started.elapsed() > patience {
            return Err(Error::new(
                Code::Busy,
                "Another Luce has this library and isn't answering.",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Reads the folder again when something in it changes behind Luce's back.
fn watch(engine: &Arc<Engine>) -> Option<notify::RecommendedWatcher> {
    let (send, changed) = channel::<()>();
    let inside = engine.home.join(".index");
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !event.kind.is_access()
            && event.paths.iter().any(|path| !path.starts_with(&inside))
        {
            send.send(()).ok();
        }
    })
    .ok()?;
    watcher
        .watch(&engine.home, notify::RecursiveMode::Recursive)
        .ok()?;
    let engine = Arc::downgrade(engine);
    std::thread::spawn(move || {
        while changed.recv().is_ok() {
            // Let a copy finish, and take a burst of changes as one. But our own saves come here
            // too, and someone typing never stops for long.
            let first = Instant::now();
            while first.elapsed() < Duration::from_secs(2)
                && changed.recv_timeout(Duration::from_millis(300)).is_ok()
            {}
            let Some(engine) = engine.upgrade() else {
                return;
            };
            engine.look_again(false).ok();
        }
    });
    Some(watcher)
}

/// Where the socket goes. A socket's path must be short, so a deep library puts it elsewhere.
fn socket_place(home: &Path) -> io::Result<PathBuf> {
    if cfg!(windows) {
        return Ok(PathBuf::from(format!(r"\\.\pipe\luce-{}", crate::new_id())));
    }
    let near = home.join(".index/luce.sock");
    if near.as_os_str().len() < 100 {
        return Ok(near);
    }
    let folder = std::env::temp_dir().join(format!("luce-{}", crate::new_id()));
    std::fs::create_dir(&folder)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(folder.join("s"))
}

fn serve(engine: &Arc<Engine>) -> Result<PathBuf> {
    let place = socket_place(&engine.home).map_err(oops)?;
    // We hold the lock, so a socket still there is a dead one's.
    std::fs::remove_file(&place).ok();
    let name = place
        .as_path()
        .to_fs_name::<GenericFilePath>()
        .map_err(oops)?;
    let listener = ListenerOptions::new()
        .name(name)
        .create_sync()
        .map_err(oops)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&place, std::fs::Permissions::from_mode(0o600)).map_err(oops)?;
    }
    // Written whole, so nobody reads half a path.
    let note = engine.home.join(".index/door");
    std::fs::write(
        note.with_extension("new"),
        place.to_string_lossy().as_bytes(),
    )
    .map_err(oops)?;
    std::fs::rename(note.with_extension("new"), note).map_err(oops)?;
    let engine = Arc::downgrade(engine);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if engine.strong_count() == 0 {
                return;
            }
            let Ok(stream) = stream else {
                // Too many files open, most likely. Trying again at once would only spin.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let engine = engine.clone();
            // With no thread to be had, this visitor is turned away, and the door stays open.
            std::thread::Builder::new()
                .spawn(move || welcome(&engine, stream).ok())
                .ok();
        }
    });
    Ok(place)
}

fn line(from: &mut impl BufRead, into: &mut String) -> io::Result<bool> {
    into.clear();
    let read = from.take(LONGEST).read_line(into)?;
    if read as u64 == LONGEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(read > 0)
}

fn send(to: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut text = serde_json::to_string(message)?;
    text.push('\n');
    to.write_all(text.as_bytes())?;
    to.flush()
}

/// Serves one visitor. Holds the engine only while it works, so a visitor who lingers doesn't keep
/// a closed library open.
fn welcome(engine: &Weak<Engine>, stream: Stream) -> io::Result<()> {
    let mut read = BufReader::new(&stream);
    let mut write = &stream;
    let mut text = String::new();
    if !line(&mut read, &mut text)? {
        return Ok(());
    }
    let hello: Hello = serde_json::from_str(&text)?;
    if hello.hello != PROTOCOL {
        let error = Error::new(
            Code::Busy,
            "The open Luce is another version. Close it and try again.",
        );
        return send(
            &mut write,
            &Answer {
                id: 0,
                ok: None,
                error: Some(error),
            },
        );
    }
    send(&mut write, &json!({ "hello": PROTOCOL }))?;
    // Only Luce itself speaks as Luce, and it doesn't come through here.
    let caller = if hello.caller == Caller::App {
        Caller::Cli
    } else {
        hello.caller
    };
    while line(&mut read, &mut text)? {
        let request: Request = match serde_json::from_str(&text) {
            Ok(request) => request,
            Err(error) => {
                let error = Error::new(
                    Code::BadRequest,
                    format!("That message makes no sense: {error}."),
                );
                send(
                    &mut write,
                    &Answer {
                        id: 0,
                        ok: None,
                        error: Some(error),
                    },
                )?;
                continue;
            }
        };
        let Some(open) = engine.upgrade() else {
            return Ok(());
        };
        if request.listen {
            let news = open.listen();
            drop(open);
            send(&mut write, &json!({ "listening": true }))?;
            loop {
                match news.recv_timeout(Duration::from_secs(10)) {
                    Ok(news) => send(&mut write, &news)?,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                    // Nothing to tell. Has the listener gone meanwhile? They never say anything, so
                    // an answer of any kind but "not yet" is the end of the line.
                    Err(RecvTimeoutError::Timeout) => {
                        stream.set_recv_timeout(Some(Duration::from_millis(1)))?;
                        match (&stream).read(&mut [0]) {
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                                ) => {}
                            _ => return Ok(()),
                        }
                    }
                }
            }
        }
        let answer = match open.hand_to(caller).call(&request.command, request.args) {
            Ok(value) => Answer {
                id: request.id,
                ok: Some(value),
                error: None,
            },
            Err(error) => Answer {
                id: request.id,
                ok: None,
                error: Some(error),
            },
        };
        // A visitor who doesn't read the answer doesn't keep the library open either.
        drop(open);
        send(&mut write, &answer)?;
    }
    Ok(())
}

/// A connection to the Luce that has the library.
struct Remote {
    line: Mutex<(BufReader<Wire>, u64)>,
    stream: Arc<Stream>,
}

/// Why a command got no answer.
enum Broken {
    InUse,
    BeforeSending,
    AfterSending,
}

/// Reading from a stream that is also written to.
struct Wire(Arc<Stream>);

impl Read for Wire {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(into)
    }
}

impl Remote {
    fn open(home: &Path, caller: Caller) -> io::Result<Self> {
        Self::open_within(home, caller, Duration::from_secs(15))
    }

    /// Only the greeting has to come in time. A command may take as long as it takes.
    fn open_within(home: &Path, caller: Caller, patience: Duration) -> io::Result<Self> {
        let place = std::fs::read_to_string(home.join(".index/door"))?;
        let stream = Arc::new(Stream::connect(
            Path::new(&place).to_fs_name::<GenericFilePath>()?,
        )?);
        stream.set_recv_timeout(Some(patience.max(Duration::from_millis(100))))?;
        let mut read = BufReader::new(Wire(stream.clone()));
        send(
            &mut &*stream,
            &Hello {
                hello: PROTOCOL,
                caller,
            },
        )?;
        let mut text = String::new();
        if !line(&mut read, &mut text)? || !text.contains("\"hello\"") {
            return Err(io::Error::other(text));
        }
        stream.set_recv_timeout(None)?;
        Ok(Self {
            line: Mutex::new((read, 0)),
            stream,
        })
    }

    fn call(&self, command: &str, args: &Value) -> std::result::Result<Result<Value>, Broken> {
        use Broken::{AfterSending, BeforeSending};
        let mut held = self.line.try_lock().map_err(|_| Broken::InUse)?;
        held.1 += 1;
        let id = held.1;
        send(
            &mut &*self.stream,
            &json!({ "id": id, "command": command, "args": args }),
        )
        .map_err(|_| BeforeSending)?;
        let mut text = String::new();
        if !line(&mut held.0, &mut text).map_err(|_| AfterSending)? {
            return Err(AfterSending);
        }
        let answer: Answer = serde_json::from_str(&text).map_err(|_| AfterSending)?;
        if answer.id != id {
            return Err(AfterSending);
        }
        Ok(match answer.error {
            Some(error) => Err(error),
            None => Ok(answer.ok.unwrap_or(Value::Null)),
        })
    }

    fn into_news(self) -> io::Result<BufReader<Wire>> {
        send(&mut &*self.stream, &json!({ "listen": true }))?;
        let (mut read, _) = self.line.into_inner().map_err(|_| io::ErrorKind::Other)?;
        let mut text = String::new();
        line(&mut read, &mut text)?;
        Ok(read)
    }
}
