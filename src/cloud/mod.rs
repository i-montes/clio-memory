//! clio-memory in the cloud: the local config and the link code that carries it to another machine,
//! and the pass that uploads what the cloud lacks.

mod config;
pub mod http;
mod sync;

pub use config::*;
pub use sync::*;
