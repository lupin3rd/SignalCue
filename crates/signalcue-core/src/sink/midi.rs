//! MIDI destination: existing output port or a virtual port we create.

use midir::MidiOutputConnection;

use super::SinkError;
use crate::source::{clean_port_name, name_matches};

const CLIENT_NAME: &str = "SignalCue";

pub struct MidiSink {
    connection: MidiOutputConnection,
    label: String,
    sent: u64,
    errors: u64,
}

impl std::fmt::Debug for MidiSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MidiSink")
            .field("label", &self.label)
            .field("sent", &self.sent)
            .field("errors", &self.errors)
            .finish()
    }
}

impl MidiSink {
    /// Connect to an existing output port selected by name pattern (glob).
    pub fn open(pattern: &str) -> Result<Self, SinkError> {
        let output =
            midir::MidiOutput::new(CLIENT_NAME).map_err(|err| SinkError::Midi(err.to_string()))?;

        let port = output
            .ports()
            .into_iter()
            .find(|port| {
                output
                    .port_name(port)
                    .map(|name| name_matches(pattern, &clean_port_name(&name)))
                    .unwrap_or(false)
            })
            .ok_or_else(|| SinkError::PortNotFound(pattern.to_string()))?;

        let label = output
            .port_name(&port)
            .map(|name| clean_port_name(&name))
            .unwrap_or_else(|_| pattern.to_string());

        let connection = output
            .connect(&port, "signalcue-out")
            .map_err(|err| SinkError::Midi(err.to_string()))?;

        Ok(Self {
            connection,
            label,
            sent: 0,
            errors: 0,
        })
    }

    /// Create a virtual output port: other applications see it as a MIDI *input*.
    #[cfg(target_os = "linux")]
    pub fn open_virtual(name: &str) -> Result<Self, SinkError> {
        use midir::ext::VirtualOutput;

        let output =
            midir::MidiOutput::new(CLIENT_NAME).map_err(|err| SinkError::Midi(err.to_string()))?;
        let connection = output
            .create_virtual(name)
            .map_err(|err| SinkError::Midi(err.to_string()))?;

        Ok(Self {
            connection,
            label: name.to_string(),
            sent: 0,
            errors: 0,
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn open_virtual(name: &str) -> Result<Self, SinkError> {
        Err(SinkError::Midi(format!(
            "porte virtuali non disponibili su questa piattaforma ({name})"
        )))
    }

    pub fn send(&mut self, bytes: &[u8]) -> Result<(), SinkError> {
        match self.connection.send(bytes) {
            Ok(()) => {
                self.sent += 1;
                Ok(())
            }
            Err(err) => {
                self.errors += 1;
                Err(SinkError::Midi(err.to_string()))
            }
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    pub fn errors(&self) -> u64 {
        self.errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_output_port_is_reported() {
        // Su un container senza ALSA sequencer il backend non si apre proprio, e
        // l'errore sarebbe "backend non disponibile": non è il caso che questo
        // test descrive (porta mancante, backend presente).
        if midir::MidiOutput::new("SignalCue").is_err() {
            eprintln!("backend MIDI non disponibile: test saltato");
            return;
        }
        let err = MidiSink::open("porta-inesistente-0123456789").expect_err("atteso un errore");
        assert!(matches!(err, SinkError::PortNotFound(_)));
    }
}
