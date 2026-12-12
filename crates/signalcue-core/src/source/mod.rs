//! Message sources: they own a thread (or a driver callback) and push events
//! into the engine channel. They know nothing about routing.

pub mod midi;
pub mod osc;
pub mod replay;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;

use crossbeam_channel::Sender;

use crate::message::Event;

pub type EventSender = Sender<Event>;

/// Counters shared between a source thread and the engine.
///
/// `received` counts what the driver delivered, `dropped` what we had to discard
/// because the engine channel was full. Never block a listener: see SPEC §4.
#[derive(Debug, Clone, Default)]
pub struct Counters {
    pub received: Arc<AtomicU64>,
    pub dropped: Arc<AtomicU64>,
}

impl Counters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, tx: &EventSender, event: Event) {
        self.received.fetch_add(1, Ordering::Relaxed);
        if tx.try_send(event).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Handle to a running source. Dropping it stops the source and joins the thread,
/// which also destroys any virtual MIDI port owned by the connection.
#[derive(Debug)]
pub struct RunningSource {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl RunningSource {
    pub fn new(stop: Arc<AtomicBool>, handle: JoinHandle<()>) -> Self {
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl RunningSource {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RunningSource {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("socket: {0}")]
    Io(#[from] std::io::Error),
    #[error("indirizzo non valido: {0}")]
    Addr(String),
    #[error("porta MIDI non trovata: {0}")]
    PortNotFound(String),
    #[error("errore MIDI: {0}")]
    Midi(String),
    #[error("non supportato: {0}")]
    Unsupported(String),
    #[error("replay: {0}")]
    Replay(String),
}

/// Strip the trailing ` NUM:PORT` that ALSA appends to port names.
///
/// Spike finding: the visible name is `client:port 128:0` and the numeric suffix
/// changes at every launch, so it must not take part in matching or display.
pub fn clean_port_name(raw: &str) -> String {
    let trimmed = raw.trim_end();
    let mut chars = trimmed.char_indices().rev();
    // Walk back over "PORT:NUM" and require a separating space before it.
    let mut digits = 0;
    let mut colons = 0;
    let mut cut = None;
    for (idx, ch) in chars.by_ref() {
        match ch {
            '0'..='9' => digits += 1,
            ':' if colons == 0 => colons += 1,
            ' ' if digits > 0 && colons == 1 => {
                cut = Some(idx);
                break;
            }
            _ => break,
        }
    }
    match cut {
        Some(idx) => trimmed[..idx].to_string(),
        None => trimmed.to_string(),
    }
}

/// Match a user pattern against an ALSA-style `Client:Port` name.
///
/// Users think in terms of the port ("SignalCue A"), ALSA shows
/// `SignalCue:SignalCue A`, so both forms must match the same pattern.
pub fn name_matches(pattern: &str, cleaned_name: &str) -> bool {
    if crate::pattern::glob_match(pattern, cleaned_name) {
        return true;
    }
    match cleaned_name.split_once(':') {
        Some((_client, port)) => crate::pattern::glob_match(pattern, port.trim()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_alsa_numeric_suffix() {
        assert_eq!(clean_port_name("SignalCue:Bus A 128:0"), "SignalCue:Bus A");
        assert_eq!(
            clean_port_name("Midi Through:Midi Through Port-0 14:0"),
            "Midi Through:Midi Through Port-0"
        );
    }

    #[test]
    fn leaves_names_without_suffix_untouched() {
        assert_eq!(clean_port_name("Arturia KeyStep 37"), "Arturia KeyStep 37");
        assert_eq!(clean_port_name(""), "");
    }

    /// WinMM (Windows) restituisce il solo nome del dispositivo: nessun suffisso
    /// numerico. La pulizia deve essere invisibile, altrimenti il nome su cui
    /// l'utente scrive il pattern non e quello che vede nel menu.
    #[test]
    fn winmm_device_names_pass_through() {
        assert_eq!(
            clean_port_name("Microsoft GS Wavetable Synth"),
            "Microsoft GS Wavetable Synth"
        );
        assert_eq!(clean_port_name("loopMIDI Port"), "loopMIDI Port");
        assert_eq!(
            clean_port_name("SignalCue A"),
            "SignalCue A",
            "un nome che finisce con testo non va toccato"
        );
    }

    #[test]
    fn pattern_matches_both_full_name_and_port() {
        assert!(name_matches(
            "SignalCue:SignalCue A",
            "SignalCue:SignalCue A"
        ));
        assert!(name_matches("SignalCue A", "SignalCue:SignalCue A"));
        assert!(name_matches("*Cue A", "SignalCue:SignalCue A"));
        assert!(!name_matches("SignalCue B", "SignalCue:SignalCue A"));
        assert!(name_matches("*", "qualsiasi"));
    }

    #[test]
    fn counters_count_received_and_dropped() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let counters = Counters::new();
        let a = Event::new(
            "s".into(),
            crate::message::Direction::In,
            crate::message::Payload::Midi1 { bytes: vec![0x90] },
        );
        let b = Event::new(
            "s".into(),
            crate::message::Direction::In,
            crate::message::Payload::Midi1 { bytes: vec![0x91] },
        );
        counters.publish(&tx, a);
        counters.publish(&tx, b); // channel full -> dropped
        assert_eq!(counters.received(), 2);
        assert_eq!(counters.dropped(), 1);
        assert!(rx.try_recv().is_ok());
    }
}
