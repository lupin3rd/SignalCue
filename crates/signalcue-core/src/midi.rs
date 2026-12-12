//! MIDI 1.0 message classification and human-readable description.
//!
//! SignalCue never rewrites MIDI payloads: classification is only used for
//! matching rules, display and statistics. SysEx is treated as an opaque blob.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MidiKind {
    NoteOff,
    NoteOn,
    PolyPressure,
    ControlChange,
    ProgramChange,
    ChannelPressure,
    PitchBend,
    SysEx,
    SystemCommon,
    SystemRealtime,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiInfo {
    pub kind: MidiKind,
    /// 1-based channel, `None` for system messages.
    pub channel: Option<u8>,
    pub status: u8,
    /// Controller number for control change, note number for note messages.
    pub data1: u8,
    pub data2: u8,
}

/// Classify a complete MIDI 1.0 message. Returns `None` for malformed input.
pub fn classify(bytes: &[u8]) -> Option<MidiInfo> {
    let &status = bytes.first()?;

    if status == 0xF0 {
        // SysEx start: tolerate truncated or missing terminator.
        return Some(MidiInfo {
            kind: MidiKind::SysEx,
            channel: None,
            status,
            data1: 0,
            data2: 0,
        });
    }

    if status >= 0xF8 {
        return Some(MidiInfo {
            kind: MidiKind::SystemRealtime,
            channel: None,
            status,
            data1: *bytes.get(1).unwrap_or(&0),
            data2: 0,
        });
    }

    if status >= 0xF0 {
        return Some(MidiInfo {
            kind: MidiKind::SystemCommon,
            channel: None,
            status,
            data1: *bytes.get(1).unwrap_or(&0),
            data2: *bytes.get(2).unwrap_or(&0),
        });
    }

    let kind = match status & 0xF0 {
        0x80 => MidiKind::NoteOff,
        0x90 => MidiKind::NoteOn,
        0xA0 => MidiKind::PolyPressure,
        0xB0 => MidiKind::ControlChange,
        0xC0 => MidiKind::ProgramChange,
        0xD0 => MidiKind::ChannelPressure,
        0xE0 => MidiKind::PitchBend,
        _ => MidiKind::Other,
    };

    Some(MidiInfo {
        kind,
        channel: Some((status & 0x0F) + 1),
        status,
        data1: *bytes.get(1).unwrap_or(&0),
        data2: *bytes.get(2).unwrap_or(&0),
    })
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Scientific pitch notation for a MIDI note number (`60` -> `C4`).
pub fn note_name(note: u8) -> String {
    let octave = (note as i16 / 12) - 1;
    format!("{}{}", NOTE_NAMES[(note % 12) as usize], octave)
}

/// Single-line description used in the message log.
pub fn describe(bytes: &[u8]) -> String {
    let Some(info) = classify(bytes) else {
        return "<invalid>".to_string();
    };
    let ch = info.channel.unwrap_or(0);
    match info.kind {
        MidiKind::NoteOff => format!(
            "Note Off   ch{} {} v{}",
            ch,
            note_name(info.data1),
            info.data2
        ),
        MidiKind::NoteOn => format!(
            "Note On    ch{} {} v{}",
            ch,
            note_name(info.data1),
            info.data2
        ),
        MidiKind::PolyPressure => {
            format!(
                "Poly AT    ch{} {} {}",
                ch,
                note_name(info.data1),
                info.data2
            )
        }
        MidiKind::ControlChange => format!("CC         ch{} #{} {}", ch, info.data1, info.data2),
        MidiKind::ProgramChange => format!("Prog Chg   ch{} {}", ch, info.data1),
        MidiKind::ChannelPressure => format!("Chan AT    ch{} {}", ch, info.data1),
        MidiKind::PitchBend => {
            let value = ((info.data2 as i32) << 7) | info.data1 as i32;
            format!("Pitch Bend ch{} {}", ch, value - 8192)
        }
        MidiKind::SysEx => format!("SysEx      {} bytes", bytes.len()),
        MidiKind::SystemCommon => format!("System     {:02X}", info.status),
        MidiKind::SystemRealtime => format!("Realtime   {:02X}", info.status),
        MidiKind::Other => format!("Raw        {}", hex(bytes)),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&format!("{b:02X}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_channel_messages() {
        let info = classify(&[0x93, 60, 100]).unwrap();
        assert_eq!(info.kind, MidiKind::NoteOn);
        assert_eq!(info.channel, Some(4));

        let info = classify(&[0xB0, 7, 64]).unwrap();
        assert_eq!(info.kind, MidiKind::ControlChange);
        assert_eq!(info.data1, 7);
    }

    #[test]
    fn classifies_sysex_as_opaque_blob() {
        let info = classify(&[0xF0, 0x7D, 0x01, 0xF7]).unwrap();
        assert_eq!(info.kind, MidiKind::SysEx);
        assert_eq!(info.channel, None);
    }

    #[test]
    fn empty_input_is_not_a_message() {
        assert!(classify(&[]).is_none());
    }

    #[test]
    fn note_names_use_scientific_pitch() {
        assert_eq!(note_name(60), "C4");
        assert_eq!(note_name(69), "A4");
        assert_eq!(note_name(0), "C-1");
    }

    #[test]
    fn describe_never_panics_on_short_messages() {
        for len in 0..=4 {
            let bytes = vec![0x90; len];
            let _ = describe(&bytes);
        }
    }
}
