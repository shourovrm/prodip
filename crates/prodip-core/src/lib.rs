//! The agent behind Prodip. The `prodip` binary draws the screen; everything
//! that talks to the model, runs tools or touches disk lives here.

pub mod account;
pub mod agent;
pub mod chat;
pub mod compact;
pub mod config;
pub mod delegate;
pub mod error;
pub mod glob;
pub mod images;
pub mod media;
pub mod message;
pub mod openrouter;
pub mod paths;
pub mod permissions;
pub mod plugins;
pub mod prompt;
pub mod sandbox;
pub mod session;
pub mod sse;
pub mod tool;
pub mod tools;
pub mod update;

#[cfg(test)]
pub(crate) mod test_server;

pub use error::{Context, Error, Result};
