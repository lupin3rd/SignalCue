//! Destinations: where routed events are delivered.

pub mod midi;
pub mod osc;

use crate::config::DestinationConfig;
use crate::message::Payload;

pub use midi::MidiSink;
pub use osc::UdpSink;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkErrorKind {
    /// The payload protocol does not match this destination
    /// (e.g. MIDI event routed to an OSC destination without a bridge rule).
    Incompatible,
    Io,
    Midi,
}

#[derive(Debug, thiserror::Error)]
pub enum SinkError {
    #[error("payload incompatibile con la destinazione")]
    Incompatible,
    #[error("socket: {0}")]
    Io(#[from] std::io::Error),
    #[error("indirizzo non valido: {0}")]
    Addr(String),
    #[error("porta MIDI non trovata: {0}")]
    PortNotFound(String),
    #[error("errore MIDI: {0}")]
    Midi(String),
    #[error("argomento OSC non codificabile: {0}")]
    Unencodable(String),
}

impl SinkError {
    pub fn kind(&self) -> SinkErrorKind {
        match self {
            SinkError::Incompatible => SinkErrorKind::Incompatible,
            SinkError::Io(_) | SinkError::Addr(_) | SinkError::Unencodable(_) => SinkErrorKind::Io,
            SinkError::PortNotFound(_) | SinkError::Midi(_) => SinkErrorKind::Midi,
        }
    }
}

pub enum ActiveSink {
    Osc(UdpSink),
    Midi(MidiSink),
}

impl ActiveSink {
    pub fn open(config: &DestinationConfig) -> Result<Self, SinkError> {
        match config {
            DestinationConfig::OscUdp { host, port, .. } => {
                Ok(ActiveSink::Osc(UdpSink::open(host, *port)?))
            }
            DestinationConfig::MidiOut { port, .. } => Ok(ActiveSink::Midi(MidiSink::open(port)?)),
            DestinationConfig::MidiVirtualOut { name, .. } => {
                Ok(ActiveSink::Midi(MidiSink::open_virtual(name)?))
            }
        }
    }

    pub fn is_osc(&self) -> bool {
        matches!(self, ActiveSink::Osc(_))
    }

    pub fn send_payload(&mut self, payload: &Payload) -> Result<(), SinkError> {
        match (self, payload) {
            (ActiveSink::Osc(sink), Payload::Osc { addr, args }) => sink.send(addr, args),
            (ActiveSink::Midi(sink), Payload::Midi1 { bytes }) => sink.send(bytes),
            _ => Err(SinkError::Incompatible),
        }
    }

    pub fn sent(&self) -> u64 {
        match self {
            ActiveSink::Osc(sink) => sink.sent(),
            ActiveSink::Midi(sink) => sink.sent(),
        }
    }

    pub fn errors(&self) -> u64 {
        match self {
            ActiveSink::Osc(sink) => sink.errors(),
            ActiveSink::Midi(sink) => sink.errors(),
        }
    }
}
