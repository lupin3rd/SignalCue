//! Protocol bridges: MIDI 1.0 <-> OSC.
//!
//! A bridge belongs to a rule and is applied per destination, so one rule can
//! feed an OSC application and a synth at the same time. Order of operations is
//! documented in SPEC §6.2: **bridge first, then transform**.

use crate::config::{BridgeConfig, BridgeField, MidiMessageKind};
use crate::message::{OscArg, Payload};
use crate::midi::{self, MidiInfo};
use crate::template::expand;

/// Numeric view of a MIDI 1.0 message field, with its natural maximum.
struct Field {
    value: f32,
    max: f32,
}

fn fields(info: &MidiInfo) -> Vec<(&'static str, Field)> {
    let pitch = ((info.data2 as i32) << 7) | info.data1 as i32;
    let value = match info.kind {
        midi::MidiKind::ControlChange
        | midi::MidiKind::NoteOn
        | midi::MidiKind::NoteOff
        | midi::MidiKind::PolyPressure
        | midi::MidiKind::ChannelPressure => Field {
            value: info.data2 as f32,
            max: 127.0,
        },
        midi::MidiKind::ProgramChange => Field {
            value: info.data1 as f32,
            max: 127.0,
        },
        midi::MidiKind::PitchBend => Field {
            value: pitch as f32,
            max: 16_383.0,
        },
        _ => Field {
            value: info.data1 as f32,
            max: 127.0,
        },
    };

    vec![
        ("val", value),
        (
            "note",
            Field {
                value: info.data1 as f32,
                max: 127.0,
            },
        ),
        (
            "vel",
            Field {
                value: info.data2 as f32,
                max: 127.0,
            },
        ),
        (
            "cc",
            Field {
                value: info.data1 as f32,
                max: 127.0,
            },
        ),
        (
            "ch",
            Field {
                value: info.channel.unwrap_or(0) as f32,
                max: 16.0,
            },
        ),
    ]
}

fn field_by_name<'a>(list: &'a [(&'static str, Field)], name: BridgeField) -> Option<&'a Field> {
    let key = match name {
        BridgeField::Value | BridgeField::Kind => return None,
        BridgeField::Note => "note",
        BridgeField::Velocity => "vel",
        BridgeField::Cc => "cc",
        BridgeField::Channel => "ch",
    };
    list.iter().find(|(k, _)| *k == key).map(|(_, f)| f)
}

/// Convert a MIDI 1.0 message into an OSC message, or `None` if the rule is not
/// a MIDI-to-OSC bridge or the payload is not classifiable.
pub fn midi_to_osc(bytes: &[u8], config: &BridgeConfig) -> Option<Payload> {
    let BridgeConfig::MidiToOsc {
        address,
        range,
        args,
    } = config
    else {
        return None;
    };
    let info = midi::classify(bytes)?;
    // SysEx is an opaque blob and system/realtime messages have no numeric
    // payload: turning them into an OSC address would be invention, not
    // conversion. They are reported as "incompatible" instead.
    if matches!(
        info.kind,
        midi::MidiKind::SysEx
            | midi::MidiKind::SystemCommon
            | midi::MidiKind::SystemRealtime
            | midi::MidiKind::Other
    ) {
        return None;
    }
    let list = fields(&info);

    let mut vars: Vec<(&str, String)> = vec![
        ("kind", midi_kind_slug(info.kind).to_string()),
        ("raw", midi::hex(bytes)),
    ];
    for (name, field) in &list {
        vars.push((name, format!("{}", field.value as i64)));
    }
    if let Some(ch) = info.channel {
        vars.push(("channel", ch.to_string()));
    }

    let mut osc_args = Vec::with_capacity(args.len());
    for wanted in args {
        match wanted {
            BridgeField::Kind => osc_args.push(OscArg::Str(midi_kind_slug(info.kind).to_string())),
            BridgeField::Value => {
                let value = list.first()?.1.value;
                push_arg(&mut osc_args, value, list.first()?.1.max, range);
            }
            other => {
                let field = field_by_name(&list, *other)?;
                push_arg(&mut osc_args, field.value, field.max, range);
            }
        }
    }

    Some(Payload::Osc {
        addr: expand(address, &vars),
        args: osc_args,
    })
}

fn push_arg(out: &mut Vec<OscArg>, value: f32, max: f32, range: &Option<[f32; 2]>) {
    match range {
        Some([lo, hi]) => {
            let normalized = if max > 0.0 { value / max } else { 0.0 };
            out.push(OscArg::Float(lo + normalized * (hi - lo)));
        }
        None => out.push(OscArg::Int(value.round().clamp(0.0, 127.0) as i32)),
    }
}

/// Convert an OSC message into a MIDI 1.0 message.
pub fn osc_to_midi(args: &[OscArg], config: &BridgeConfig) -> Option<Payload> {
    let BridgeConfig::OscToMidi {
        channel,
        message,
        note_arg,
        velocity_arg,
        cc_arg,
        value_arg,
    } = config
    else {
        return None;
    };
    let channel = (*channel).clamp(1, 16) - 1;

    let bytes = match message {
        MidiMessageKind::NoteOn | MidiMessageKind::NoteOff => {
            let note = to_7bit(args.get((*note_arg)?)?)?;
            let velocity = match velocity_arg {
                Some(index) => to_7bit(args.get(*index)?)?,
                None if matches!(message, MidiMessageKind::NoteOn) => 100,
                None => 0,
            };
            let status = if matches!(message, MidiMessageKind::NoteOn) {
                0x90
            } else {
                0x80
            };
            vec![status | channel, note, velocity]
        }
        MidiMessageKind::ControlChange => {
            let cc = to_7bit(args.get((*cc_arg)?)?)?;
            let value = to_7bit(args.get((*value_arg)?)?)?;
            vec![0xB0 | channel, cc, value]
        }
        MidiMessageKind::ProgramChange => {
            let program = to_7bit(args.get((*value_arg)?)?)?;
            vec![0xC0 | channel, program]
        }
        MidiMessageKind::PitchBend => {
            let raw = args.get((*value_arg)?)?;
            let bend = to_14bit(raw)?;
            vec![0xE0 | channel, (bend & 0x7F) as u8, (bend >> 7) as u8]
        }
    };

    Some(Payload::Midi1 { bytes })
}

/// `Int`/`Long` are taken as already in the 0..127 domain, `Float`/`Double` as
/// normalized 0..1. Anything else is not convertible.
fn to_7bit(arg: &OscArg) -> Option<u8> {
    let value = match arg {
        OscArg::Int(v) => *v as f32,
        OscArg::Long(v) => *v as f32,
        OscArg::Float(v) => (v * 127.0).round(),
        OscArg::Double(v) => (*v as f32 * 127.0).round(),
        OscArg::Bool(v) => {
            if *v {
                127.0
            } else {
                0.0
            }
        }
        _ => return None,
    };
    Some(value.clamp(0.0, 127.0) as u8)
}

fn to_14bit(arg: &OscArg) -> Option<u16> {
    let value = match arg {
        OscArg::Int(v) => *v as f32 * 128.0,
        OscArg::Long(v) => *v as f32 * 128.0,
        OscArg::Float(v) => v * 16_383.0,
        OscArg::Double(v) => (*v as f32) * 16_383.0,
        _ => return None,
    };
    Some(value.clamp(0.0, 16_383.0) as u16)
}

pub fn midi_kind_slug(kind: midi::MidiKind) -> &'static str {
    match kind {
        midi::MidiKind::NoteOff => "note-off",
        midi::MidiKind::NoteOn => "note-on",
        midi::MidiKind::PolyPressure => "poly-pressure",
        midi::MidiKind::ControlChange => "cc",
        midi::MidiKind::ProgramChange => "program-change",
        midi::MidiKind::ChannelPressure => "channel-pressure",
        midi::MidiKind::PitchBend => "pitch-bend",
        midi::MidiKind::SysEx => "sysex",
        midi::MidiKind::SystemCommon => "system-common",
        midi::MidiKind::SystemRealtime => "system-realtime",
        midi::MidiKind::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc_bridge() -> BridgeConfig {
        BridgeConfig::MidiToOsc {
            address: "/fader/{ch}".to_string(),
            range: Some([0.0, 1.0]),
            args: vec![BridgeField::Value],
        }
    }

    #[test]
    fn cc_becomes_normalized_float() {
        let payload = midi_to_osc(&[0xB2, 7, 64], &cc_bridge()).unwrap();
        match payload {
            Payload::Osc { addr, args } => {
                assert_eq!(addr, "/fader/3");
                match args[0] {
                    OscArg::Float(v) => assert!((v - 64.0 / 127.0).abs() < 1e-6),
                    ref other => panic!("atteso float, trovato {other:?}"),
                }
            }
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn without_range_values_stay_integers() {
        let bridge = BridgeConfig::MidiToOsc {
            address: "/note/{ch}".to_string(),
            range: None,
            args: vec![BridgeField::Note, BridgeField::Velocity],
        };
        match midi_to_osc(&[0x90, 60, 100], &bridge).unwrap() {
            Payload::Osc { addr, args } => {
                assert_eq!(addr, "/note/1");
                assert_eq!(args, vec![OscArg::Int(60), OscArg::Int(100)]);
            }
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn kind_is_usable_in_the_address() {
        let bridge = BridgeConfig::MidiToOsc {
            address: "/midi/{kind}".to_string(),
            range: None,
            args: vec![],
        };
        match midi_to_osc(&[0xB0, 7, 1], &bridge).unwrap() {
            Payload::Osc { addr, .. } => assert_eq!(addr, "/midi/cc"),
            _ => panic!("atteso OSC"),
        }
    }

    #[test]
    fn sysex_is_not_bridged() {
        assert!(midi_to_osc(&[0xF0, 0x7D, 0xF7], &cc_bridge()).is_none());
    }

    fn note_bridge() -> BridgeConfig {
        BridgeConfig::OscToMidi {
            channel: 1,
            message: MidiMessageKind::NoteOn,
            note_arg: Some(0),
            velocity_arg: Some(1),
            cc_arg: None,
            value_arg: None,
        }
    }

    #[test]
    fn osc_ints_become_note_on() {
        let payload = osc_to_midi(&[OscArg::Int(60), OscArg::Int(100)], &note_bridge()).unwrap();
        assert_eq!(
            payload,
            Payload::Midi1 {
                bytes: vec![0x90, 60, 100]
            }
        );
    }

    #[test]
    fn osc_floats_are_normalized() {
        let payload =
            osc_to_midi(&[OscArg::Float(0.5), OscArg::Float(1.0)], &note_bridge()).unwrap();
        assert_eq!(
            payload,
            Payload::Midi1 {
                bytes: vec![0x90, 64, 127]
            }
        );
    }

    #[test]
    fn note_on_defaults_velocity_when_not_mapped() {
        let bridge = BridgeConfig::OscToMidi {
            channel: 2,
            message: MidiMessageKind::NoteOn,
            note_arg: Some(0),
            velocity_arg: None,
            cc_arg: None,
            value_arg: None,
        };
        assert_eq!(
            osc_to_midi(&[OscArg::Int(60)], &bridge).unwrap(),
            Payload::Midi1 {
                bytes: vec![0x91, 60, 100]
            }
        );
    }

    #[test]
    fn cc_and_program_change() {
        let cc = BridgeConfig::OscToMidi {
            channel: 1,
            message: MidiMessageKind::ControlChange,
            note_arg: None,
            velocity_arg: None,
            cc_arg: Some(0),
            value_arg: Some(1),
        };
        assert_eq!(
            osc_to_midi(&[OscArg::Int(7), OscArg::Int(64)], &cc).unwrap(),
            Payload::Midi1 {
                bytes: vec![0xB0, 7, 64]
            }
        );

        let program = BridgeConfig::OscToMidi {
            channel: 3,
            message: MidiMessageKind::ProgramChange,
            note_arg: None,
            velocity_arg: None,
            cc_arg: None,
            value_arg: Some(0),
        };
        assert_eq!(
            osc_to_midi(&[OscArg::Int(5)], &program).unwrap(),
            Payload::Midi1 {
                bytes: vec![0xC2, 5]
            }
        );
    }

    #[test]
    fn missing_argument_is_not_converted() {
        assert!(osc_to_midi(&[], &note_bridge()).is_none());
        assert!(osc_to_midi(&[OscArg::Str("x".into())], &note_bridge()).is_none());
    }

    #[test]
    fn wrong_bridge_direction_returns_none() {
        assert!(osc_to_midi(&[OscArg::Int(1)], &cc_bridge()).is_none());
        assert!(midi_to_osc(&[0x90, 60, 1], &note_bridge()).is_none());
    }
}
