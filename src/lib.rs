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

// shortcut: on wasm32 the SQL host store does not yet reach everything the file store does (the
// prototype of the hive), so code only those parts use looks dead there; delivery 2 removes this.
#![cfg_attr(target_family = "wasm", allow(dead_code))]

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
#[cfg(not(target_family = "wasm"))]
mod idle;
mod model;
#[cfg(feature = "model2vec")]
mod model2vec;
mod normalize;
#[cfg(feature = "granite")]
mod onnx;
#[cfg(not(target_family = "wasm"))]
mod platform;
#[cfg(not(target_family = "wasm"))]
mod privacy;
mod recall;
mod rules;
mod secrets;
mod sql;
mod sqlhost;
#[cfg(not(target_family = "wasm"))]
mod sqlite;
mod stem;
mod store;
mod token;
mod transfer;
mod vector;

#[cfg(not(target_family = "wasm"))]
pub mod agent;
#[cfg(not(target_family = "wasm"))]
pub mod cloud;
#[cfg(not(target_family = "wasm"))]
pub mod daemon;
#[cfg(not(target_family = "wasm"))]
pub mod mcp;
#[cfg(not(target_family = "wasm"))]
pub mod setup;
#[cfg(not(target_family = "wasm"))]
pub mod sleep;
#[cfg(not(target_family = "wasm"))]
pub mod temis;
#[cfg(feature = "granite")]
pub mod temis_local;
#[cfg(not(target_family = "wasm"))]
pub mod tools;

#[cfg(not(target_family = "wasm"))]
pub use clock::SystemClock;
pub use clock::{Clock, FixedClock};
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
#[cfg(not(target_family = "wasm"))]
pub use privacy::{ORT_TELEMETRY_VAR, private_runtime};
pub use sqlhost::{SqlHost, SqlValue};
#[cfg(feature = "telemetry")]
pub use telemetry::TraceIdProvider;
pub use token::{ApproxTokens, TokenCounter};
pub use transfer::EXPORT_FORMAT_VERSION;
