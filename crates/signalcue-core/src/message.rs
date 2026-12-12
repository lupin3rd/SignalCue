//! Core message model.
//!
//! See `docs/adr/0003-modello-messaggi-payload.md`: the payload enum carries
//! UMP from day one even though Linux never produces it, so that the router,
//! the UI and the capture format do not need to change when Windows lands.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::midi;

pub type SourceId = String;
pub type DestinationId = String;
pub type RuleId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    Osc,
    Midi,
    Ump,
}

impl Protocol {
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Osc => "OSC",
            Protocol::Midi => "MIDI",
            Protocol::Ump => "UMP",
        }
    }
}

/// OSC argument, owned by us so that the domain does not depend on the codec
/// crate's type. Unknown/exotic types are preserved as `Other(tag, debug)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    Str(String),
    Blob(Vec<u8>),
    Long(i64),
    Double(f64),
    Char(char),
    Bool(bool),
    Nil,
    Impulse,
    Other(String),
}

impl OscArg {
    pub fn type_tag(&self) -> char {
        match self {
            OscArg::Int(_) => 'i',
            OscArg::Float(_) => 'f',
            OscArg::Str(_) => 's',
            OscArg::Blob(_) => 'b',
            OscArg::Long(_) => 'h',
            OscArg::Double(_) => 'd',
            OscArg::Char(_) => 'c',
            OscArg::Bool(_) => 'T',
            OscArg::Nil => 'N',
            OscArg::Impulse => 'I',
            OscArg::Other(_) => '?',
        }
    }

    pub fn display(&self) -> String {
        match self {
            OscArg::Int(v) => v.to_string(),
            OscArg::Float(v) => format!("{v:.4}"),
            OscArg::Str(v) => format!("{v:?}"),
            OscArg::Blob(v) => format!("{}B", v.len()),
            OscArg::Long(v) => v.to_string(),
            OscArg::Double(v) => format!("{v:.4}"),
            OscArg::Char(v) => v.to_string(),
            OscArg::Bool(v) => v.to_string(),
            OscArg::Nil => "nil".to_string(),
            OscArg::Impulse => "impulse".to_string(),
            OscArg::Other(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Payload {
    /// Complete MIDI 1.0 message, SysEx included, treated as an opaque blob.
    Midi1 { bytes: Vec<u8> },
    /// Universal MIDI Packet words. Reserved: never produced on Linux (ADR-0003).
    Ump { words: Vec<u32> },
    /// Single OSC message. Bundles are flattened at the source.
    Osc { addr: String, args: Vec<OscArg> },
}

impl Payload {
    pub fn protocol(&self) -> Protocol {
        match self {
            Payload::Midi1 { .. } => Protocol::Midi,
            Payload::Ump { .. } => Protocol::Ump,
            Payload::Osc { .. } => Protocol::Osc,
        }
    }

    /// OSC type tag string, empty for non-OSC payloads.
    pub fn type_tags(&self) -> String {
        match self {
            Payload::Osc { args, .. } => args.iter().map(OscArg::type_tag).collect(),
            _ => String::new(),
        }
    }

    /// The OSC address, or an empty string for non-OSC payloads.
    pub fn osc_addr(&self) -> Option<&str> {
        match self {
            Payload::Osc { addr, .. } => Some(addr),
            _ => None,
        }
    }

    /// Short one-line summary for the log table.
    pub fn summary(&self) -> String {
        match self {
            Payload::Osc { addr, args } => {
                if args.is_empty() {
                    addr.clone()
                } else {
                    let joined: Vec<String> = args.iter().take(4).map(OscArg::display).collect();
                    let ellipsis = if args.len() > 4 { " ..." } else { "" };
                    format!("{addr} {}{ellipsis}", joined.join(" "))
                }
            }
            Payload::Midi1 { bytes } => midi::describe(bytes),
            Payload::Ump { words } => {
                let hex: Vec<String> = words.iter().take(4).map(|w| format!("{w:08X}")).collect();
                format!("UMP {}", hex.join(" "))
            }
        }
    }

    /// Raw representation for the detail pane (hex for MIDI/UMP).
    pub fn raw(&self) -> String {
        match self {
            Payload::Midi1 { bytes } => midi::hex(bytes),
            Payload::Ump { words } => words
                .iter()
                .map(|w| format!("{w:08X}"))
                .collect::<Vec<_>>()
                .join(" "),
            Payload::Osc { .. } => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Monotonic id, unique for the process lifetime.
    pub id: u64,
    /// Nanoseconds since process start, for latency measurements.
    pub ts_mono_ns: u64,
    /// Microseconds since Unix epoch, for display and capture.
    pub ts_wall_us: u64,
    pub source: SourceId,
    pub direction: Direction,
    /// Incremented on every forward; used as a loop safety net.
    pub hop_count: u8,
    pub payload: Payload,
}

fn start_instant() -> &'static Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now)
}

fn next_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

pub fn now_mono_ns() -> u64 {
    start_instant().elapsed().as_nanos() as u64
}

pub fn now_wall_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

impl Event {
    pub fn new(source: SourceId, direction: Direction, payload: Payload) -> Self {
        Self {
            id: next_id(),
            ts_mono_ns: now_mono_ns(),
            ts_wall_us: now_wall_us(),
            source,
            direction,
            hop_count: 0,
            payload,
        }
    }

    /// Clock time of the event as `HH:MM:SS.mmm`.
    pub fn time_label(&self) -> String {
        let secs_total = self.ts_wall_us / 1_000_000;
        let millis = (self.ts_wall_us / 1_000) % 1_000;
        let secs = secs_total % 60;
        let mins = (secs_total / 60) % 60;
        let hours = (secs_total / 3600) % 24;
        format!("{hours:02}:{mins:02}:{secs:02}.{millis:03}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ids_are_unique_and_monotonic() {
        let a = Event::new(
            "s".into(),
            Direction::In,
            Payload::Midi1 { bytes: vec![0x90] },
        );
        let b = Event::new(
            "s".into(),
            Direction::In,
            Payload::Midi1 { bytes: vec![0x90] },
        );
        assert!(b.id > a.id);
        assert!(b.ts_mono_ns >= a.ts_mono_ns);
    }

    #[test]
    fn osc_type_tags_follow_arguments() {
        let p = Payload::Osc {
            addr: "/x".into(),
            args: vec![OscArg::Float(1.0), OscArg::Int(2)],
        };
        assert_eq!(p.type_tags(), "fi");
    }

    #[test]
    fn summary_truncates_many_arguments() {
        let p = Payload::Osc {
            addr: "/x".into(),
            args: vec![OscArg::Int(1); 8],
        };
        let s = p.summary();
        assert!(s.contains("..."));
    }
}
