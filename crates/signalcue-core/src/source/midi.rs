//! MIDI sources: real input ports and virtual ports created by SignalCue.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use midir::MidiInput;

use super::{Counters, EventSender, RunningSource, SourceError, clean_port_name, name_matches};
use crate::message::{Direction, Event, Payload};

const CLIENT_NAME: &str = "SignalCue";
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Names of the input ports currently available, cleaned of ALSA suffixes.
pub fn available_input_ports() -> Vec<String> {
    let Ok(input) = MidiInput::new(CLIENT_NAME) else {
        return Vec::new();
    };
    input
        .ports()
        .iter()
        .filter_map(|port| input.port_name(port).ok())
        .map(|name| clean_port_name(&name))
        .collect()
}

/// Names of the output ports currently available, cleaned of ALSA suffixes.
pub fn available_output_ports() -> Vec<String> {
    let Ok(output) = midir::MidiOutput::new(CLIENT_NAME) else {
        return Vec::new();
    };
    output
        .ports()
        .iter()
        .filter_map(|port| output.port_name(port).ok())
        .map(|name| clean_port_name(&name))
        .collect()
}

/// Connect to an existing input port selected by name pattern (glob).
pub fn spawn_input(
    id: &str,
    pattern: &str,
    tx: EventSender,
    counters: Counters,
) -> Result<RunningSource, SourceError> {
    let input = MidiInput::new(CLIENT_NAME).map_err(|err| SourceError::Midi(err.to_string()))?;
    let port = input
        .ports()
        .into_iter()
        .find(|port| {
            input
                .port_name(port)
                .map(|name| name_matches(pattern, &clean_port_name(&name)))
                .unwrap_or(false)
        })
        .ok_or_else(|| SourceError::PortNotFound(pattern.to_string()))?;

    let source_id = id.to_string();
    let callback_counters = counters.clone();
    let connection = input
        .connect(
            &port,
            "signalcue-in",
            move |timestamp_us, message, _| {
                let event = Event::new(
                    source_id.clone(),
                    Direction::In,
                    Payload::Midi1 {
                        bytes: message.to_vec(),
                    },
                );
                tracing::trace!(target: "signalcue::midi", timestamp_us, len = message.len(), "midi in");
                callback_counters.publish(&tx, event);
            },
            (),
        )
        .map_err(|err| SourceError::Midi(err.to_string()))?;

    Ok(park_thread(id, connection))
}

/// Create a virtual input port: other applications see it as a MIDI *output*.
///
/// Spike finding: the port lives as long as this connection. Dropping the
/// `RunningSource` removes it from every other client's port list.
#[cfg(target_os = "linux")]
pub fn spawn_virtual_input(
    id: &str,
    name: &str,
    tx: EventSender,
    counters: Counters,
) -> Result<RunningSource, SourceError> {
    use midir::ext::VirtualInput;

    let input = MidiInput::new(CLIENT_NAME).map_err(|err| SourceError::Midi(err.to_string()))?;
    let source_id = id.to_string();
    let callback_counters = counters.clone();

    let connection = input
        .create_virtual(
            name,
            move |_timestamp_us, message, _| {
                let event = Event::new(
                    source_id.clone(),
                    Direction::In,
                    Payload::Midi1 {
                        bytes: message.to_vec(),
                    },
                );
                callback_counters.publish(&tx, event);
            },
            (),
        )
        .map_err(|err| SourceError::Midi(err.to_string()))?;

    Ok(park_thread(id, connection))
}

#[cfg(not(target_os = "linux"))]
pub fn spawn_virtual_input(
    _id: &str,
    _name: &str,
    _tx: EventSender,
    _counters: Counters,
) -> Result<RunningSource, SourceError> {
    Err(SourceError::Unsupported(
        "porte MIDI virtuali non disponibili su questa piattaforma".to_string(),
    ))
}

/// Keep the driver connection alive on a parked thread until stopped.
///
/// The connection must not be dropped while the callback may still fire, and it
/// must not move to another thread, so the owning thread holds it and only polls
/// the stop flag.
fn park_thread<C: Send + 'static>(id: &str, connection: C) -> RunningSource {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let name = format!("midi-{id}");
    let label = id.to_string();
    let handle = thread::Builder::new()
        .name(name)
        .spawn(move || {
            let _connection = connection;
            while !stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
                thread::sleep(POLL_INTERVAL);
            }
            tracing::debug!(target: "signalcue::midi", id = %label, "porta MIDI chiusa");
        })
        .expect("spawn del thread MIDI");
    RunningSource::new(stop, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_ports_never_panics() {
        // The result depends on the machine; this must simply not crash.
        let _ = available_input_ports();
        let _ = available_output_ports();
    }

    #[test]
    fn missing_port_is_reported_not_panicked() {
        // Vedi il gemello in sink/midi.rs: senza ALSA sequencer il backend non
        // si apre, e l'errore non sarebbe quello della porta mancante.
        if midir::MidiInput::new("SignalCue").is_err() {
            eprintln!("backend MIDI non disponibile: test saltato");
            return;
        }
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let err = spawn_input(
            "test",
            "porta-che-non-esiste-0123456789",
            tx,
            Counters::new(),
        )
        .expect_err("atteso un errore");
        assert!(matches!(err, SourceError::PortNotFound(_)));
    }
}
