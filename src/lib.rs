//! Telmoni runs your installed coding agents in one conversation, in the terminal or in an ACP editor.
//!
//! [`agents`] finds agents on this machine. [`chat`] keeps their sessions and the local chat record
//! as you switch between them. [`acp_editor`] serves that chat over the Agent Client Protocol.
//! [`client`] handles sign-in and workspace access for users who connect to a Telmoni server.

#![forbid(unsafe_code)]

pub mod acp;
pub mod acp_editor;
pub mod agents;
pub mod auth;
pub mod chat;
mod checkout;
pub mod client;
pub mod commands;
pub mod config;
#[cfg(unix)]
mod editor;
mod output;
mod storage;
#[cfg(unix)]
mod terminal;
pub mod transport;

pub(crate) fn text<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}
