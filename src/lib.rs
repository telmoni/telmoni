//! Telmoni runs your installed coding agents in one conversation, in the terminal or in Zed.
//!
//! [`agents`] finds agents on this machine. [`chat`] keeps their sessions and the local chat record
//! as you switch between them. [`zed`] serves that chat over the Agent Client Protocol.
//! [`client`] handles sign-in and workspace access for users who connect to a Telmoni server.

#![forbid(unsafe_code)]

pub mod acp;
pub mod agents;
pub mod auth;
pub mod chat;
pub mod client;
pub mod commands;
pub mod config;
#[cfg(unix)]
mod editor;
pub mod transport;
pub mod zed;
