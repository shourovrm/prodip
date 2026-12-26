//! The agent behind Prodip. The `prodip` binary draws the screen; everything
//! that talks to the model, runs tools or touches disk lives here.

pub mod account;
pub mod agent;
pub mod anonrouter;
pub mod auto_commit;
pub mod chat;
pub mod checkpoints;
pub mod client;
pub mod compact;
pub mod config;
pub mod credentials;
pub mod dangerous;
pub mod delegate;
pub mod doctor;
pub mod edit_history;
pub mod error;
pub mod git;
pub mod glob;
pub mod highlight;
pub mod images;
pub mod login;
pub mod markdown;
pub mod media;
pub mod memory;
pub mod message;
pub mod messages;
pub mod models;
pub mod paths;
pub mod peers;
pub mod permissions;
pub mod plugins;
pub mod prompt;
pub mod providers;
pub mod question;
pub mod responses;
pub mod reviewer;
pub mod sandbox;
pub mod session;
pub mod sse;
pub mod sudo;
pub mod title;
pub mod tool;
pub mod tools;
pub mod undo;
pub mod update;
pub mod width;
pub mod worktree;

#[cfg(test)]
pub(crate) mod test_server;

pub use error::{Context, Error, Result};
