//! MIDI note bookkeeping for the piano-roll view.
//!
//! The GUI cannot ask a synth "which notes are sounding": the engine only
//! forwards messages. This module rebuilds that state from the event stream, so
//! that a note-on whose note-off never arrives (lost message, muted rule,
//! hand-played stuck key) cannot leave the keyboard lit forever: bars older
//! than the visible window stop counting as held.

use std::collections::VecDeque;

use signalcue_core::midi::{MidiKind, classify};
use signalcue_core::{Direction, Event, Payload};

/// Seconds of history the waterfall shows.
pub const WINDOW_S: f64 = 4.0;

/// Upper bound on retained bars: a flood of notes must not grow memory.
const MAX_BARS: usize = 4_096;

/// A sounding (or recently sounded) note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteBar {
    /// MIDI note number, 0..=127.
    pub note: u8,
    /// 1-based MIDI channel, 1..=16.
    pub channel: u8,
    pub velocity: u8,
    /// Start on the engine's monotonic clock, in seconds.
    pub start: f64,
    /// `None` while the note is held.
    pub end: Option<f64>,
    /// True for messages SignalCue sent (bridges included).
    pub outbound: bool,
}

impl NoteBar {
    /// End of the bar on the engine clock: `now` while the note is held.
    pub fn end_at(&self, now: f64) -> f64 {
        self.end.unwrap_or(now)
    }
}

/// Rolling window of note events, fed one event at a time.
#[derive(Debug, Clone, Default)]
pub struct NoteTracker {
    bars: VecDeque<NoteBar>,
}

impl NoteTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.bars.clear();
    }

    /// Bars still inside the window, oldest first.
    pub fn bars(&self) -> impl DoubleEndedIterator<Item = &NoteBar> {
        self.bars.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    /// Notes held at `now`, oldest first.
    pub fn held(&self, now: f64) -> impl DoubleEndedIterator<Item = &NoteBar> {
        self.bars
            .iter()
            .rev()
            .filter(move |bar| bar.end.is_none() && bar.start >= now - WINDOW_S)
    }

    /// True if the event was a note message and has been recorded.
    pub fn ingest(&mut self, event: &Event) -> bool {
        let Payload::Midi1 { bytes } = &event.payload else {
            return false;
        };
        let Some(info) = classify(bytes) else {
            return false;
        };
        let Some(channel) = info.channel else {
            return false;
        };

        let note_on = match info.kind {
            // Velocity 0 is the running-status idiom for note-off.
            MidiKind::NoteOn => info.data2 > 0,
            MidiKind::NoteOff => false,
            _ => return false,
        };

        let now = event.ts_mono_ns as f64 / 1e9;
        self.prune(now);

        if !note_on {
            self.release(channel, info.data1, now);
            return true;
        }

        // A re-strike without an intervening note-off must close the old bar,
        // otherwise the keyboard would show one note for two strikes.
        self.release(channel, info.data1, now);
        self.bars.push_back(NoteBar {
            note: info.data1,
            channel,
            velocity: info.data2,
            start: now,
            end: None,
            outbound: event.direction == Direction::Out,
        });
        while self.bars.len() > MAX_BARS {
            self.bars.pop_front();
        }
        true
    }

    /// Drop bars that can no longer be drawn. Cheap enough to call per event.
    pub fn prune(&mut self, now: f64) {
        while let Some(front) = self.bars.front() {
            let expired = match front.end {
                Some(end) => end < now - WINDOW_S,
                // A held note with no note-off is given one extra window to
                // reappear before we stop trusting it.
                None => front.start < now - 2.0 * WINDOW_S,
            };
            if !expired {
                break;
            }
            self.bars.pop_front();
        }
    }

    fn release(&mut self, channel: u8, note: u8, at: f64) {
        if let Some(bar) = self
            .bars
            .iter_mut()
            .rev()
            .find(|bar| bar.end.is_none() && bar.channel == channel && bar.note == note)
        {
            // Out-of-order timestamps must not produce negative lengths.
            bar.end = Some(at.max(bar.start));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn midi_event(direction: Direction, bytes: &[u8], t: f64) -> Event {
        let mut event = Event::new(
            "midi-test".into(),
            direction,
            Payload::Midi1 {
                bytes: bytes.to_vec(),
            },
        );
        event.ts_mono_ns = (t * 1e9) as u64;
        event
    }

    fn note_on(channel: u8, note: u8, velocity: u8, t: f64) -> Event {
        midi_event(Direction::In, &[0x90 | (channel - 1), note, velocity], t)
    }

    fn note_off(channel: u8, note: u8, t: f64) -> Event {
        let mut event = midi_event(Direction::In, &[0x80 | (channel - 1), note, 0], t);
        event.ts_mono_ns = (t * 1e9) as u64;
        event
    }

    #[test]
    fn note_on_then_off_produces_one_closed_bar() {
        let mut tracker = NoteTracker::new();
        assert!(tracker.ingest(&note_on(1, 60, 100, 10.0)));
        assert!(tracker.ingest(&note_off(1, 60, 10.5)));

        let bars: Vec<_> = tracker.bars().copied().collect();
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].note, 60);
        assert_eq!(bars[0].channel, 1);
        assert_eq!(bars[0].end, Some(10.5));
        assert!((bars[0].end_at(11.0) - bars[0].start - 0.5).abs() < 1e-9);
    }

    #[test]
    fn velocity_zero_note_on_is_a_note_off() {
        let mut tracker = NoteTracker::new();
        tracker.ingest(&note_on(2, 64, 90, 1.0));
        tracker.ingest(&midi_event(Direction::In, &[0x91, 64, 0], 1.2));

        let bars: Vec<_> = tracker.bars().copied().collect();
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].end, Some(1.2));
    }

    #[test]
    fn held_notes_are_reported_until_the_window_expires() {
        let mut tracker = NoteTracker::new();
        tracker.ingest(&note_on(1, 60, 100, 100.0));

        assert_eq!(tracker.held(100.5).count(), 1);
        // No note-off arrived: after the window it is no longer trusted.
        assert_eq!(tracker.held(100.0 + WINDOW_S + 0.1).count(), 0);
    }

    #[test]
    fn a_re_strike_closes_the_previous_bar() {
        let mut tracker = NoteTracker::new();
        tracker.ingest(&note_on(1, 60, 100, 1.0));
        tracker.ingest(&note_on(1, 60, 40, 1.5));

        let bars: Vec<_> = tracker.bars().copied().collect();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].end, Some(1.5));
        assert_eq!(bars[1].end, None);
        assert_eq!(tracker.held(1.6).count(), 1);
    }

    #[test]
    fn channels_are_one_based_and_kept_apart() {
        let mut tracker = NoteTracker::new();
        tracker.ingest(&note_on(3, 60, 10, 1.0));
        tracker.ingest(&note_off(3, 60, 1.1));

        let bars: Vec<_> = tracker.bars().copied().collect();
        assert_eq!(bars[0].channel, 3);
    }

    #[test]
    fn non_note_messages_are_ignored() {
        let mut tracker = NoteTracker::new();
        assert!(!tracker.ingest(&midi_event(Direction::In, &[0xB0, 7, 64], 1.0)));
        assert!(!tracker.ingest(&midi_event(Direction::In, &[0xF0, 0x7D], 1.0)));
        assert!(!tracker.ingest(&Event::new(
            "osc".into(),
            Direction::In,
            Payload::Osc {
                addr: "/x".into(),
                args: vec![],
            },
        )));
        assert!(tracker.is_empty());
    }

    #[test]
    fn outbound_notes_are_flagged() {
        let mut tracker = NoteTracker::new();
        tracker.ingest(&midi_event(Direction::Out, &[0x90, 72, 80], 1.0));
        let bars: Vec<_> = tracker.bars().copied().collect();
        assert!(bars[0].outbound);
    }

    #[test]
    fn bars_are_pruned_to_the_window() {
        let mut tracker = NoteTracker::new();
        tracker.ingest(&note_on(1, 60, 10, 1.0));
        tracker.ingest(&note_off(1, 60, 1.1));
        tracker.ingest(&note_on(1, 62, 10, 20.0));
        tracker.ingest(&note_off(1, 62, 20.1));

        let bars: Vec<_> = tracker.bars().copied().collect();
        assert_eq!(bars.len(), 1, "la nota vecchia deve sparire");
        assert_eq!(bars[0].note, 62);
    }

    #[test]
    fn retention_is_bounded() {
        let mut tracker = NoteTracker::new();
        for i in 0..(MAX_BARS * 2) {
            let note = (i % 128) as u8;
            tracker.ingest(&note_on(1, note, 64, i as f64 * 0.001));
        }
        assert!(tracker.bars().count() <= MAX_BARS);
    }
}
