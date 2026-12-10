//! Generic memory engine on SQLite. See `docs/specs/clio-memory-spec-v0.2.md`.
//!
//! Content can only enter through [`Engine::propose`]: the storage layer is not public, so
//! nothing can skip the quota, the secret detector or the quarantine rules.
//!
//! ```compile_fail
//! use clio_memory::SqliteStore;
//! ```
//!
//! ```compile_fail
//! use clio_memory::Store;
//! ```

#[macro_use]
mod telemetry;
mod clock;
mod decider;
mod embed;
mod engine;
mod error;
mod format;
#[cfg(feature = "granite")]
mod granite;
mod idle;
mod model;
#[cfg(feature = "model2vec")]
mod model2vec;
mod normalize;
#[cfg(feature = "granite")]
mod onnx;
mod platform;
mod privacy;
mod recall;
mod rules;
mod secrets;
mod sqlite;
mod stem;
mod store;
mod token;
mod transfer;
mod vector;

pub mod agent;
pub mod cloud;
pub mod daemon;
pub mod mcp;
pub mod setup;
pub mod sleep;
pub mod temis;
#[cfg(feature = "granite")]
pub mod temis_local;
pub mod tools;

pub use clock::{Clock, FixedClock, SystemClock};
pub use decider::{Decider, NearDuplicateDecider};
pub use embed::{Embedder, GRANITE_ID, GRANITE_Q8_ID, relevance_floor};
pub use engine::{
    Engine, Judge, Judged, SLEEP_PURGE_DAYS, SLEEP_REASON, SLEEP_SECRET, SLEEP_SECRET_DAYS,
    Sureness, Vectors,
};
pub use error::{Error, Result};
#[cfg(feature = "granite")]
pub use granite::Granite;
pub use model::*;
#[cfg(feature = "model2vec")]
pub use model2vec::Model2VecEmbedder;
pub use privacy::{ORT_TELEMETRY_VAR, private_runtime};
#[cfg(feature = "telemetry")]
pub use telemetry::TraceIdProvider;
pub use token::{ApproxTokens, TokenCounter};
pub use transfer::EXPORT_FORMAT_VERSION;
