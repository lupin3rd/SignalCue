//! Replay source: a capture file played back as if it were live traffic.
//!
//! Replay is deliberately a *source* and not a separate mode: it exercises the
//! very same matching, bridging and forwarding path, which is the whole point of
//! being able to test a routing configuration away from the venue.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::{Counters, EventSender, RunningSource, SourceError};
use crate::capture::read_capture;
use crate::message::{Direction, Event};

const STOP_POLL: Duration = Duration::from_millis(50);

pub fn spawn(
    id: &str,
    file: &str,
    speed: f32,
    repeat: bool,
    tx: EventSender,
    counters: Counters,
) -> Result<RunningSource, SourceError> {
    let path = Path::new(file);
    let events = read_capture(path)
        .map_err(|err| SourceError::Replay(format!("{}: {err}", path.display())))?;
    if events.is_empty() {
        return Err(SourceError::Replay(format!(
            "{}: nessun evento da riprodurre",
            path.display()
        )));
    }

    let speed = speed.clamp(0.1, 20.0);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let label = id.to_string();

    let handle = thread::Builder::new()
        .name(format!("replay-{id}"))
        .spawn(move || {
            let mut queue: Vec<Event> = events;
            loop {
                let base = queue[0].ts_mono_ns;
                let started = Instant::now();
                let mut played = 0usize;

                for event in &queue {
                    if stop_thread.load(Ordering::Relaxed) {
                        tracing::debug!(target: "signalcue::replay", %label, "replay interrotto");
                        return;
                    }
                    let offset = event.ts_mono_ns.saturating_sub(base);
                    let due = Duration::from_secs_f64(offset as f64 / 1e9 / speed as f64);
                    if !sleep_until(started, due, &stop_thread) {
                        return;
                    }
                    let replayed = Event::new(
                        event.source.clone(),
                        Direction::In,
                        event.payload.clone(),
                    );
                    counters.publish(&tx, replayed);
                    played += 1;
                }

                tracing::info!(target: "signalcue::replay", %label, events = played, "replay completato");
                if !repeat || queue.is_empty() {
                    return;
                }
                // Loop: shift the timeline so the next pass starts immediately.
                for event in &mut queue {
                    event.ts_mono_ns %= 1_000_000_000;
                }
            }
        })?;

    Ok(RunningSource::new(stop, handle))
}

/// Sleep until `started + due`, waking often enough to honour `stop`.
fn sleep_until(started: Instant, due: Duration, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = started.elapsed();
        if now >= due {
            return true;
        }
        thread::sleep((due - now).min(STOP_POLL));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{OscArg, Payload};

    fn write_capture(dir: &Path, events: &[Event]) -> std::path::PathBuf {
        let path = dir.join("capture.jsonl");
        let mut text = String::new();
        for event in events {
            text.push_str(&serde_json::to_string(event).unwrap());
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn missing_file_is_reported() {
        let (tx, _rx) = crossbeam_channel::bounded(4);
        let err = spawn("r", "/non/esiste.jsonl", 1.0, false, tx, Counters::new())
            .expect_err("atteso un errore");
        assert!(matches!(err, SourceError::Replay(_)));
    }

    #[test]
    fn playing_back_preserves_payloads_and_relative_timing() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Event::new(
            "src".into(),
            Direction::In,
            Payload::Osc {
                addr: "/a".into(),
                args: vec![OscArg::Int(1)],
            },
        );
        let mut b = Event::new(
            "src".into(),
            Direction::Out,
            Payload::Osc {
                addr: "/b".into(),
                args: vec![],
            },
        );
        // 20 ms apart, and a stale monotonic timestamp on purpose.
        a.ts_mono_ns = 1_000_000_000_000;
        b.ts_mono_ns = a.ts_mono_ns + 20_000_000;
        let path = write_capture(dir.path(), &[a, b]);

        let (tx, rx) = crossbeam_channel::bounded(8);
        let counters = Counters::new();
        let started = Instant::now();
        let running = spawn(
            "r",
            path.to_str().unwrap(),
            1.0,
            false,
            tx,
            counters.clone(),
        )
        .unwrap();

        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let elapsed = started.elapsed();

        assert_eq!(first.payload.osc_addr(), Some("/a"));
        assert_eq!(second.payload.osc_addr(), Some("/b"));
        // Everything is replayed as inbound traffic, whatever the capture said.
        assert_eq!(first.direction, Direction::In);
        assert_eq!(second.direction, Direction::In);
        assert!(elapsed >= Duration::from_millis(15), "elapsed {elapsed:?}");
        assert_eq!(counters.received(), 2);

        drop(running);
    }
}
