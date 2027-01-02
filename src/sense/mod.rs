pub mod cli;
pub mod model;

mod dedup;
mod directory_cycles;
mod documentation;
mod drag;
mod engine;
mod export;
mod graph;
pub(crate) mod headroom;
mod hypothesis;
pub mod library;
mod metrics;
mod resolver;
mod rules;
pub(crate) mod scope;

pub use engine::{GoModuleViews, SenseEngine, SenseOptions, SenseRequest};
