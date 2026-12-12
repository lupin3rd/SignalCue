//! Routing rules: matching and destination resolution.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use crate::bridge;
use crate::config::{BridgeConfig, MidiMatchConfig, RuleConfig};
use crate::message::{DestinationId, Event, Payload, RuleId};
use crate::midi::{self, MidiKind};
use crate::pattern::{glob_match, osc_match};
use crate::transform::Transform;

/// Upper bound for the throttle state map before it is reset wholesale.
const THROTTLE_ENTRIES: usize = 8_192;

/// A rule compiled from [`RuleConfig`], with runtime statistics.
#[derive(Debug, Clone)]
pub struct Rule {
    pub id: RuleId,
    pub name: String,
    pub enabled: bool,
    pub stop: bool,
    pub to: Vec<DestinationId>,
    pub when: Matcher,
    pub bridge: Option<BridgeConfig>,
    pub transform: Option<Transform>,
    pub hits: u64,
    /// Hits since the last snapshot, used to compute the per-rule rate.
    pub hits_window: u64,
    /// Last time each discriminator was forwarded, for `throttle_ms`.
    throttle: HashMap<u64, Instant>,
}

#[derive(Debug, Clone, Default)]
pub struct Matcher {
    pub source: Option<String>,
    pub osc: Option<String>,
    pub osc_types: Option<String>,
    pub midi: Option<MidiMatcher>,
}

#[derive(Debug, Clone, Default)]
pub struct MidiMatcher {
    pub status: Option<Vec<MidiKind>>,
    pub channel: Option<(u8, u8)>,
    pub cc: Option<(u8, u8)>,
    pub note: Option<(u8, u8)>,
}

impl From<&MidiMatchConfig> for MidiMatcher {
    fn from(cfg: &MidiMatchConfig) -> Self {
        Self {
            status: cfg.status.clone(),
            channel: cfg.channel.map(|r| (r[0], r[1])),
            cc: cfg.cc.map(|r| (r[0], r[1])),
            note: cfg.note.map(|r| (r[0], r[1])),
        }
    }
}

impl Matcher {
    pub fn from_config(cfg: &crate::config::MatchConfig) -> Self {
        Self {
            source: cfg.source.clone(),
            osc: cfg.osc.clone(),
            osc_types: cfg.osc_types.clone(),
            midi: cfg.midi.as_ref().map(MidiMatcher::from),
        }
    }

    /// True when the matcher only applies to OSC payloads.
    pub fn is_osc_only(&self) -> bool {
        (self.osc.is_some() || self.osc_types.is_some()) && self.midi.is_none()
    }

    /// True when the matcher only applies to MIDI payloads.
    pub fn is_midi_only(&self) -> bool {
        self.midi.is_some() && self.osc.is_none() && self.osc_types.is_none()
    }

    pub fn matches(&self, event: &Event) -> bool {
        if let Some(pattern) = &self.source
            && !glob_match(pattern, &event.source)
        {
            return false;
        }

        match &event.payload {
            Payload::Osc { addr, .. } => {
                if self.midi.is_some() {
                    return false;
                }
                if let Some(pattern) = &self.osc
                    && !osc_match(pattern, addr)
                {
                    return false;
                }
                if let Some(pattern) = &self.osc_types
                    && !osc_match(pattern, &event.payload.type_tags())
                {
                    return false;
                }
                true
            }
            Payload::Midi1 { bytes } => {
                if self.osc.is_some() || self.osc_types.is_some() {
                    return false;
                }
                match &self.midi {
                    None => true,
                    Some(matcher) => matcher.matches(bytes),
                }
            }
            Payload::Ump { .. } => self.osc.is_none() && self.osc_types.is_none(),
        }
    }
}

impl MidiMatcher {
    pub fn matches(&self, bytes: &[u8]) -> bool {
        let Some(info) = midi::classify(bytes) else {
            return false;
        };

        if let Some(kinds) = &self.status
            && !kinds.contains(&info.kind)
        {
            return false;
        }
        if let Some((lo, hi)) = self.channel {
            match info.channel {
                Some(ch) if ch >= lo && ch <= hi => {}
                _ => return false,
            }
        }
        if let Some((lo, hi)) = self.cc
            && (info.kind != MidiKind::ControlChange || info.data1 < lo || info.data1 > hi)
        {
            return false;
        }
        if let Some((lo, hi)) = self.note {
            let note_kind = matches!(
                info.kind,
                MidiKind::NoteOn | MidiKind::NoteOff | MidiKind::PolyPressure
            );
            if !note_kind || info.data1 < lo || info.data1 > hi {
                return false;
            }
        }
        true
    }
}

impl Rule {
    pub fn from_config(cfg: &RuleConfig, previous_hits: u64) -> Self {
        Self {
            id: cfg.id.clone(),
            name: cfg.name.clone(),
            enabled: cfg.enabled,
            stop: cfg.stop,
            to: cfg.to.clone(),
            when: Matcher::from_config(&cfg.when),
            bridge: cfg.bridge.clone(),
            transform: cfg.then.as_ref().and_then(Transform::from_config),
            hits: previous_hits,
            hits_window: 0,
            throttle: HashMap::new(),
        }
    }

    /// `false` when the rule's throttle window has not elapsed yet.
    ///
    /// The key is the "identity" of the message inside the rule: the address for
    /// OSC, status+data1 for MIDI. So `throttle_ms = 30` limits a fader stream
    /// per address without starving the other addresses.
    pub fn allow(&mut self, event: &Event, now: Instant) -> bool {
        let Some(ms) = self.transform.as_ref().and_then(|t| t.throttle_ms) else {
            return true;
        };
        let key = discriminator(&event.payload);
        if let Some(last) = self.throttle.get(&key)
            && now.duration_since(*last) < Duration::from_millis(u64::from(ms))
        {
            return false;
        }
        if self.throttle.len() >= THROTTLE_ENTRIES {
            self.throttle.clear();
        }
        self.throttle.insert(key, now);
        true
    }

    /// The payload as it must leave towards this destination: bridge first (only
    /// when the protocols differ), then transform. Returns `None` when a bridge
    /// is required but missing or not applicable.
    pub fn outbound<'a>(
        &self,
        event: &'a Event,
        destination_is_osc: bool,
    ) -> Option<Cow<'a, Payload>> {
        let needs_bridge = match &event.payload {
            Payload::Midi1 { .. } => destination_is_osc,
            Payload::Osc { .. } => !destination_is_osc,
            Payload::Ump { .. } => false,
        };

        if needs_bridge {
            let bridge_config = self.bridge.as_ref()?;
            let converted = match &event.payload {
                Payload::Midi1 { bytes } => bridge::midi_to_osc(bytes, bridge_config)?,
                Payload::Osc { args, .. } => bridge::osc_to_midi(args, bridge_config)?,
                Payload::Ump { .. } => return None,
            };
            let payload = match &self.transform {
                Some(transform) if transform.changes_payload() => {
                    Cow::Owned(transform.apply(&converted))
                }
                _ => Cow::Owned(converted),
            };
            return Some(payload);
        }

        match &self.transform {
            Some(transform) if transform.changes_payload() => {
                Some(Cow::Owned(transform.apply(&event.payload)))
            }
            _ => Some(Cow::Borrowed(&event.payload)),
        }
    }

    /// Human-readable one-line description of the matcher, for the UI.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(source) = &self.when.source {
            parts.push(source.clone());
        }
        if let Some(osc) = &self.when.osc {
            parts.push(osc.clone());
        }
        if let Some(types) = &self.when.osc_types {
            parts.push(format!("[{types}]"));
        }
        if let Some(midi) = &self.when.midi {
            if let Some(kinds) = &midi.status {
                let names: Vec<&str> = kinds.iter().map(midi_kind_label).collect();
                parts.push(names.join("|"));
            }
            if let Some((lo, hi)) = midi.channel {
                parts.push(if lo == hi {
                    format!("ch{lo}")
                } else {
                    format!("ch{lo}-{hi}")
                });
            }
            if let Some((lo, hi)) = midi.cc {
                parts.push(format!("cc{lo}-{hi}"));
            }
            if let Some((lo, hi)) = midi.note {
                parts.push(format!("note{lo}-{hi}"));
            }
        }
        if parts.is_empty() {
            "tutto".to_string()
        } else {
            parts.join(" ")
        }
    }
}

fn discriminator(payload: &Payload) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match payload {
        Payload::Osc { addr, .. } => addr.hash(&mut hasher),
        Payload::Midi1 { bytes } => match midi::classify(bytes) {
            Some(info) => {
                info.status.hash(&mut hasher);
                info.data1.hash(&mut hasher);
            }
            None => bytes.hash(&mut hasher),
        },
        Payload::Ump { words } => words.hash(&mut hasher),
    }
    hasher.finish()
}

pub fn midi_kind_label(kind: &MidiKind) -> &'static str {
    match kind {
        MidiKind::NoteOff => "note-off",
        MidiKind::NoteOn => "note-on",
        MidiKind::PolyPressure => "poly-at",
        MidiKind::ControlChange => "cc",
        MidiKind::ProgramChange => "prog",
        MidiKind::ChannelPressure => "chan-at",
        MidiKind::PitchBend => "bend",
        MidiKind::SysEx => "sysex",
        MidiKind::SystemCommon => "system",
        MidiKind::SystemRealtime => "realtime",
        MidiKind::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MatchConfig, MidiMatchConfig};
    use crate::message::{Direction, OscArg};

    fn rule(when: MatchConfig) -> Rule {
        Rule {
            id: "r".into(),
            name: "r".into(),
            enabled: true,
            stop: false,
            to: vec!["d".into()],
            when: Matcher::from_config(&when),
            bridge: None,
            transform: None,
            hits: 0,
            hits_window: 0,
            throttle: HashMap::new(),
        }
    }

    fn midi_event(bytes: &[u8]) -> Event {
        Event::new(
            "midi-keys".into(),
            Direction::In,
            Payload::Midi1 {
                bytes: bytes.to_vec(),
            },
        )
    }

    fn osc_event(addr: &str) -> Event {
        Event::new(
            "osc-main".into(),
            Direction::In,
            Payload::Osc {
                addr: addr.into(),
                args: vec![OscArg::Float(0.5)],
            },
        )
    }

    #[test]
    fn empty_matcher_matches_everything() {
        let r = rule(MatchConfig::default());
        assert!(r.when.matches(&midi_event(&[0x90, 60, 100])));
        assert!(r.when.matches(&osc_event("/x")));
    }

    #[test]
    fn osc_pattern_only_matches_osc() {
        let r = rule(MatchConfig {
            osc: Some("/mixer/*".into()),
            ..Default::default()
        });
        assert!(r.when.matches(&osc_event("/mixer/1")));
        assert!(!r.when.matches(&osc_event("/video/1")));
        assert!(!r.when.matches(&midi_event(&[0x90, 60, 100])));
    }

    #[test]
    fn midi_matcher_only_matches_midi() {
        let r = rule(MatchConfig {
            midi: Some(MidiMatchConfig {
                status: Some(vec![MidiKind::ControlChange]),
                ..Default::default()
            }),
            ..Default::default()
        });
        assert!(r.when.matches(&midi_event(&[0xB0, 7, 64])));
        assert!(!r.when.matches(&midi_event(&[0x90, 60, 100])));
        assert!(!r.when.matches(&osc_event("/x")));
    }

    #[test]
    fn channel_range_is_one_based_and_inclusive() {
        let r = rule(MatchConfig {
            midi: Some(MidiMatchConfig {
                channel: Some([2, 3]),
                ..Default::default()
            }),
            ..Default::default()
        });
        assert!(!r.when.matches(&midi_event(&[0x90, 60, 1]))); // ch1
        assert!(r.when.matches(&midi_event(&[0x91, 60, 1]))); // ch2
        assert!(r.when.matches(&midi_event(&[0x92, 60, 1]))); // ch3
        assert!(!r.when.matches(&midi_event(&[0x93, 60, 1]))); // ch4
    }

    #[test]
    fn cc_range_does_not_leak_to_other_kinds() {
        let r = rule(MatchConfig {
            midi: Some(MidiMatchConfig {
                cc: Some([7, 7]),
                ..Default::default()
            }),
            ..Default::default()
        });
        assert!(r.when.matches(&midi_event(&[0xB0, 7, 1])));
        assert!(!r.when.matches(&midi_event(&[0xB0, 8, 1])));
        // note 7 is not a CC
        assert!(!r.when.matches(&midi_event(&[0x90, 7, 1])));
    }

    #[test]
    fn source_glob_restricts_by_source_id() {
        let r = rule(MatchConfig {
            source: Some("osc-*".into()),
            ..Default::default()
        });
        assert!(r.when.matches(&osc_event("/x")));
        assert!(!r.when.matches(&midi_event(&[0x90, 1, 1])));
    }

    #[test]
    fn type_tag_pattern_matches() {
        let r = rule(MatchConfig {
            osc_types: Some("f*".into()),
            ..Default::default()
        });
        assert!(r.when.matches(&osc_event("/x")));
    }

    fn bridge_rule() -> Rule {
        let mut r = rule(MatchConfig {
            source: Some("midi-*".into()),
            midi: Some(MidiMatchConfig {
                status: Some(vec![MidiKind::ControlChange]),
                ..Default::default()
            }),
            ..Default::default()
        });
        r.bridge = Some(BridgeConfig::MidiToOsc {
            address: "/fader/{ch}".into(),
            range: Some([0.0, 1.0]),
            args: vec![crate::config::BridgeField::Value],
        });
        r
    }

    #[test]
    fn midi_is_bridged_for_osc_destinations_only() {
        let r = bridge_rule();
        let event = midi_event(&[0xB0, 7, 64]);

        let to_osc = r.outbound(&event, true).unwrap();
        assert_eq!(to_osc.osc_addr(), Some("/fader/1"));

        let to_midi = r.outbound(&event, false).unwrap();
        assert!(matches!(&*to_midi, Payload::Midi1 { .. }));
    }

    #[test]
    fn protocol_mismatch_without_bridge_is_none() {
        let r = rule(MatchConfig::default());
        let event = midi_event(&[0x90, 60, 1]);
        assert!(r.outbound(&event, true).is_none());
    }

    #[test]
    fn throttle_blocks_repeats_but_not_other_addresses() {
        let mut r = rule(MatchConfig::default());
        r.transform = Some(crate::transform::Transform {
            throttle_ms: Some(50),
            ..Default::default()
        });
        let now = Instant::now();
        assert!(r.allow(&osc_event("/a"), now));
        assert!(!r.allow(&osc_event("/a"), now + Duration::from_millis(10)));
        assert!(r.allow(&osc_event("/b"), now + Duration::from_millis(10)));
        assert!(r.allow(&osc_event("/a"), now + Duration::from_millis(60)));
    }

    #[test]
    fn without_throttle_every_event_is_allowed() {
        let mut r = rule(MatchConfig::default());
        let now = Instant::now();
        for _ in 0..3 {
            assert!(r.allow(&osc_event("/a"), now));
        }
    }

    #[test]
    fn transform_is_applied_to_the_outgoing_payload() {
        let mut r = rule(MatchConfig::default());
        r.transform = Some(crate::transform::Transform {
            address: Some("/rewritten".into()),
            ..Default::default()
        });
        let event = osc_event("/original");
        assert_eq!(
            r.outbound(&event, true).unwrap().osc_addr(),
            Some("/rewritten")
        );
    }

    #[test]
    fn describe_is_never_empty() {
        assert_eq!(rule(MatchConfig::default()).describe(), "tutto");
        assert!(
            rule(MatchConfig {
                osc: Some("/a".into()),
                ..Default::default()
            })
            .describe()
            .contains("/a")
        );
    }
}
