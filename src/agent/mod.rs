//! The agent layer: the places of the shared file, project detection and what an agent may do.

#[cfg(not(target_family = "wasm"))]
pub mod caller;
pub mod memory;
#[cfg(not(target_family = "wasm"))]
pub mod project;

pub use memory::{
    Actors, Draft, EmbedModel, Memory, Place, default_data, near_duplicate_floor, preview,
};
