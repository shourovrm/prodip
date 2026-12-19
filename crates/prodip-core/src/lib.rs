//! The agent behind Prodip. The `prodip` binary draws the screen; everything
//! that talks to the model, runs tools or touches disk lives here.

pub mod config;
pub mod error;
pub mod message;
pub mod openrouter;
pub mod paths;
pub mod tool;

pub use error::{Context, Error, Result};
