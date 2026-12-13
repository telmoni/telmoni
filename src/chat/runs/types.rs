//! Runs, tests and snapshots need the same paths into a checkout.

use std::ffi::OsString;
use std::path::PathBuf;

use serde_json::Value;

use crate::acp::{RpcError, protocol};

/// How Git is started to read a run's checkout, and where it then finds
/// the chat's store, the checkout and the run's own folder.
#[derive(Debug, Clone)]
pub struct View {
    /// The program, then its first arguments.
    pub start: Vec<OsString>,
    pub store: PathBuf,
    pub work: PathBuf,
    pub own: PathBuf,
}

/// What a run is started with.
#[derive(Debug, Clone)]
pub struct Start {
    /// Its number among what works beside the chat.
    pub id: usize,
    /// Its agent, by id, and the model the person named, by its id.
    pub agent: String,
    pub model: Option<String>,
    /// Its first message: the task, opened by the memories it is given.
    pub task: String,
    /// The snapshot of the chat's folder that its checkout begins as.
    pub base: String,
    /// The run's own folder, which its checkout is made in.
    pub home: PathBuf,
    /// The chat's store of snapshots.
    pub store: PathBuf,
    /// The developer's repository: the top of its working tree, the chat's
    /// folder from there, and the commit it is at, once it has one.
    pub top: PathBuf,
    pub within: PathBuf,
    pub head: Option<String>,
    /// The ignore rules the checkout is listed by, beyond its own files'.
    pub rules: Vec<u8>,
}

/// What a run says of itself.
#[derive(Debug)]
pub enum Update {
    /// Its agent has opened a session: its name, and its model's when it
    /// says.
    Working {
        title: String,
        model: Option<String>,
    },
    /// One update of its session, as its agent sent it.
    Heard(Box<protocol::SessionUpdate>),
    IncompleteUsage(Option<protocol::Meta>),
    Revised(Vec<protocol::ContentChunk>),
    Withdrawn(Value),
    /// Its agent asks permission: the request's id, and what it asks.
    Asks(Value, Box<protocol::RequestPermissionRequest>),
    /// Its turn ended, with its agent's answer or refusal; and its files
    /// then, by their snapshot, or why none was taken.
    Ended {
        result: Result<protocol::PromptResponse, RpcError>,
        files: Result<String, String>,
        retired: bool,
    },
    /// Its agent is gone, and how the run stands for it; and its files as
    /// that left them, where its checkout had been made.
    Gone {
        state: String,
        files: Option<Result<String, String>>,
    },
}
