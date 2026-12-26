//! `init.lua` and JavaScript plugins. Each runs in a process of its own and comes in through the
//! socket like everyone else, so one that crashes or hangs takes nothing with it.
//!
//! The process is this same program, started again as a host: a program that opens Luce calls
//! [`host_if_asked`] first thing in `main`, and [`start`] once it has the library.
//!
//! Both languages get the same three things:
//! `luce.call(command, args)`, `luce.on(what, function)` for news (`"*"` hears all), `luce.log(…)`.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use luce_api::{Caller, Luce, News};
use mlua::LuaSerdeExt;
use serde::Deserialize;
use serde_json::{Value, json};

const HOST: &str = "--luce-script-host";

/// A plugin's `plugin.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// The file that runs, inside the plugin's folder.
    #[serde(default = "main_js")]
    pub main: String,
}

fn main_js() -> String {
    "main.js".into()
}

/// When this process was started to host a script, runs it and never comes back.
pub fn host_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|arg| arg != HOST) {
        return;
    }
    let (Some(home), Some(script)) = (args.next(), args.next()) else {
        std::process::exit(2)
    };
    let script = PathBuf::from(script);
    // One that hangs never hears that Luce has gone, even if Luce was killed.
    #[cfg(unix)]
    {
        let luce = std::os::unix::process::parent_id();
        std::thread::spawn(move || {
            while std::os::unix::process::parent_id() == luce {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            std::process::exit(0);
        });
    }
    let done = if script.extension().is_some_and(|end| end == "lua") {
        lua(home.as_ref(), &script)
    } else {
        js(home.as_ref(), &script)
    };
    if let Err(error) = done {
        eprintln!("{}: {error}", script.display());
        std::process::exit(1);
    }
    std::process::exit(0);
}

/// The scripts running beside an open library. Stops them when dropped.
pub struct Scripts {
    running: Vec<Child>,
}

impl Drop for Scripts {
    fn drop(&mut self) {
        for child in &mut self.running {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

/// Starts `init.lua` and every plugin in `plugins/`, when this process holds the library (else the
/// Luce that does has them running). What they say goes to `.index/scripts.log`.
pub fn start(luce: &dyn Luce) -> io::Result<Scripts> {
    let mut scripts = Scripts {
        running: Vec::new(),
    };
    let info = luce.call("info", Value::Null).map_err(io::Error::other)?;
    if info["host"] != std::process::id() {
        return Ok(scripts);
    }
    let home = PathBuf::from(info["home"].as_str().unwrap_or_default());
    let log = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(home.join(".index/scripts.log"))?;
    let mut found = Vec::new();
    if home.join("init.lua").is_file() {
        found.push(home.join("init.lua"));
    }
    for entry in std::fs::read_dir(home.join("plugins"))
        .into_iter()
        .flatten()
        .flatten()
    {
        match main_of(&entry.path()) {
            Ok(main) => found.push(main),
            Err(error) => writeln!(&log, "{}: {error}", entry.path().display())?,
        }
    }
    found.sort();
    for script in found {
        // One that doesn't start doesn't stop the rest.
        match run(&home, &script, &log) {
            Ok(child) => scripts.running.push(child),
            Err(error) => writeln!(&log, "{}: {error}", script.display())?,
        }
    }
    Ok(scripts)
}

fn main_of(folder: &Path) -> io::Result<PathBuf> {
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(folder.join("plugin.json"))?)?;
    let main = folder.join(&manifest.main).canonicalize()?;
    if !main.starts_with(folder.canonicalize()?) {
        return Err(io::Error::other("its main file is outside its folder"));
    }
    Ok(main)
}

fn run(home: &Path, script: &Path, log: &File) -> io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .arg(HOST)
        .args([home, script])
        .current_dir(script.parent().unwrap_or(home))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .spawn()
}

type Fault = Box<dyn std::error::Error>;

/// Joins the open library, and listens before the script runs, so it misses nothing it causes.
fn join(
    home: &Path,
    caller: Caller,
) -> Result<(Arc<dyn Luce>, std::sync::mpsc::Receiver<News>), Fault> {
    let luce = luce_core::connect(home, caller, false)?;
    let news = luce.listen()?;
    Ok((luce, news))
}

fn lua(home: &Path, script: &Path) -> Result<(), Fault> {
    let (luce, news) = join(home, Caller::Script)?;
    let lua = mlua::Lua::new();
    let ears = lua.create_table()?;
    let api = lua.create_table()?;
    let door = luce.clone();
    api.set(
        "call",
        lua.create_function(move |lua, (command, args): (String, Option<mlua::Value>)| {
            let args = args
                .map(|args| lua.from_value::<Value>(args))
                .transpose()?
                .unwrap_or(Value::Null);
            // An empty Lua table could be a list or an object; here it is always arguments.
            let args = if args == json!([]) { json!({}) } else { args };
            lua.to_value(&door.call(&command, args).map_err(mlua::Error::external)?)
        })?,
    )?;
    let kept = ears.clone();
    api.set(
        "on",
        lua.create_function(move |_, (what, heard): (String, mlua::Function)| {
            kept.push(what)?;
            kept.push(heard)
        })?,
    )?;
    api.set(
        "log",
        lua.create_function(|_, words: mlua::Variadic<String>| {
            println!("{}", words.join(" "));
            Ok(())
        })?,
    )?;
    lua.globals().set("luce", api)?;
    lua.load(std::fs::read(script)?)
        .set_name(script.to_string_lossy())
        .exec()?;
    if ears.is_empty() {
        return Ok(());
    }
    for news in news {
        let told = lua.to_value(&news)?;
        for at in (1..=ears.raw_len()).step_by(2) {
            let (what, heard): (String, mlua::Function) = (ears.get(at)?, ears.get(at + 1)?);
            if (what == "*" || what == news.what)
                && let Err(error) = heard.call::<()>(told.clone())
            {
                eprintln!("{error}");
            }
        }
    }
    Ok(())
}

fn js(home: &Path, script: &Path) -> Result<(), Fault> {
    use rquickjs::{CatchResultExt, Context, Ctx, Function, Module, Runtime};
    let (luce, news) = join(home, Caller::Plugin)?;
    let runtime = Runtime::new()?;
    // A plugin that runs away with memory ends itself, not the computer.
    runtime.set_memory_limit(512 << 20);
    let context = Context::full(&runtime)?;
    let settle = || {
        context.with(|ctx| {
            // Each failed promise ends the run of the queue; the rest still get their turn.
            while ctx.drain_jobs().is_err() {
                eprintln!("a promise failed and nobody caught it");
            }
        })
    };
    let source = std::fs::read(script)?;
    context.with(|ctx| -> Result<(), Fault> {
        let door = luce.clone();
        // Text crosses, not objects: one small bridge, and JavaScript's own JSON on the other side.
        let call = Function::new(ctx.clone(), move |command: String, args: String| {
            let args = serde_json::from_str(&args).unwrap_or(Value::Null);
            match door.call(&command, args) {
                Ok(value) => json!({ "ok": value }).to_string(),
                Err(error) => json!({ "error": error }).to_string(),
            }
        })?;
        ctx.globals().set("__call", call)?;
        ctx.globals().set(
            "__log",
            Function::new(ctx.clone(), |line: String| println!("{line}"))?,
        )?;
        ctx.eval::<(), _>(BRIDGE)
            .catch(&ctx)
            .map_err(|error| error.to_string())?;
        let done = Module::evaluate(ctx.clone(), script.to_string_lossy().into_owned(), source);
        done.and_then(|promise| promise.finish::<()>())
            .catch(&ctx)
            .map_err(|error| error.to_string().into())
    })?;
    settle();
    let ears: usize = context.with(|ctx| ctx.eval("__ears.length"))?;
    if ears == 0 {
        return Ok(());
    }
    for news in news {
        let told = serde_json::to_string(&news)?;
        context.with(|ctx: Ctx| {
            let tell = ctx
                .globals()
                .get::<_, Function>("__tell")
                .and_then(|tell| tell.call::<_, ()>((told,)));
            if let Err(error) = tell.catch(&ctx) {
                eprintln!("{error}");
            }
        });
        settle();
    }
    Ok(())
}

const BRIDGE: &str = r#"
globalThis.__ears = [];
globalThis.luce = {
  call(command, args = {}) {
    const answer = JSON.parse(__call(command, JSON.stringify(args)));
    if (answer.error) throw Object.assign(new Error(answer.error.message), answer.error);
    return answer.ok;
  },
  on(what, heard) { __ears.push([what, heard]); },
  log(...words) { __log(words.map(w => typeof w === "string" ? w : JSON.stringify(w)).join(" ")); },
};
globalThis.__tell = text => {
  const news = JSON.parse(text);
  for (const [what, heard] of __ears) {
    if (what !== "*" && what !== news.what) continue;
    try {
      const done = heard(news);
      if (done && done.catch) done.catch(error => __log(String(error)));
    } catch (error) { __log(String(error) + "\n" + (error.stack || "")); }
  }
};
"#;
