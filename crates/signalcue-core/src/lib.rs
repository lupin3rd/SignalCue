//! SignalCue core.
//!
//! Headless engine: sources feed events into a single channel, the engine
//! evaluates routing rules, sends to sinks, keeps a ring buffer and publishes
//! snapshots for the GUI. No GUI dependency, no `main`: the same crate will be
//! reused by the future headless daemon (ADR-0002).

#![deny(unsafe_code)]

pub mod bridge;
pub mod capture;
pub mod config;
pub mod engine;
pub mod ipc;
pub mod message;
pub mod midi;
pub mod pattern;
pub mod platform;
pub mod presets;
pub mod router;
pub mod sink;
pub mod source;
pub mod template;
pub mod transform;

pub use config::{Config, ConfigError};
pub use engine::{Command, EngineHandle, Snapshot, start};
pub use message::{DestinationId, Direction, Event, OscArg, Payload, Protocol, SourceId};
