//! What can be asked of Luce, and what comes back.
//!
//! Everyone (the terminal app, the CLI, plugins, scripts) holds a [`Luce`] and calls
//! named commands on it. Whether the engine is in this process or behind the CLI socket doesn't
//! show. The commands themselves are listed in `docs/COMMANDS.md`, and by the `commands` command.

use std::fmt;
use std::sync::mpsc::Receiver;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod types;
pub use types::*;

/// The one way to talk to Luce.
pub trait Luce: Send + Sync {
    /// Runs a command and waits for its answer.
    fn call(&self, command: &str, args: Value) -> Result<Value>;
    /// News of every change from now on, whoever made it. Dropping the receiver stops it.
    /// When the channel closes, the Luce that was open has closed, or you fell too far behind to be
    /// told everything: call `listen` again, and read again what you show.
    fn listen(&self) -> Result<Receiver<News>>;
}

/// `call`, with the answer read into a type.
pub fn ask<T: DeserializeOwned>(luce: &dyn Luce, command: &str, args: Value) -> Result<T> {
    serde_json::from_value(luce.call(command, args)?)
        .map_err(|error| Error::new(Code::Internal, format!("{command} answered oddly: {error}")))
}

/// Who is asking. Decides what needs approval; never trusted to raise itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    /// Luce itself, as when it finds that a file changed outside it.
    App,
    /// A person in the terminal app.
    Terminal,
    /// The headless command: a script or an outside agent.
    #[default]
    Cli,
    Plugin,
    Script,
    /// A model running inside Luce.
    Ai,
}

/// What a command does to your things.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Reads,
    Changes,
    Deletes,
    Publishes,
    Spends,
}

/// One entry of the command list.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandInfo {
    pub name: String,
    pub about: String,
    pub effect: Effect,
    pub args: Vec<ArgInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArgInfo {
    pub name: String,
    /// `text`, `number`, `yes_no`, `list`, or `object`.
    pub kind: String,
    pub required: bool,
    pub about: String,
}

/// One change, told to everyone listening after it is safely saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct News {
    /// `item.added`, `item.changed`, `item.trashed`, `item.restored`, `item.gone`, `text.changed`,
    /// `mark.added`, `mark.changed`, `mark.deleted`, `place.moved`, `import.progress`,
    /// `folder.changed`, `file.reloaded`.
    pub what: String,
    /// The item it happened to, when it happened to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub detail: Value,
    pub by: Caller,
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The command or its arguments make no sense.
    BadRequest,
    NotFound,
    /// The file is already in the library. `detail.existing` is the item.
    Duplicate,
    /// The text changed since the caller read it.
    Conflict,
    /// Needs a person's yes. `detail.effect` says why.
    NeedsApproval,
    /// Someone else has the library and doesn't answer.
    Busy,
    /// The file can't be read: damaged, locked by its store, a kind Luce doesn't know.
    Unreadable,
    Internal,
}

/// Why something didn't happen, in words a person can read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub detail: Value,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: Value::Null,
        }
    }

    pub fn with(mut self, detail: Value) -> Self {
        self.detail = detail;
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
