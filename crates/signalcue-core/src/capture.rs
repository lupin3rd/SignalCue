//! Session capture: every inbound event is appended to a JSONL file.
//!
//! Writing happens on a dedicated thread behind a bounded queue, so a slow disk
//! can never stall the engine (same policy as the GUI snapshot queue). Replay
//! reads the file back as an ordinary source: see `source::replay`.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, bounded};

use crate::message::Event;

const QUEUE_CAPACITY: usize = 16_384;
const BUFFER_BYTES: usize = 64 * 1024;

pub struct Capture {
    tx: Option<Sender<Event>>,
    handle: Option<JoinHandle<()>>,
    written: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    path: PathBuf,
}

impl Capture {
    pub fn start(path: PathBuf) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(&path)?;

        let (tx, rx) = bounded(QUEUE_CAPACITY);
        let written = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));

        let counter = Arc::clone(&written);
        let handle = thread::Builder::new()
            .name("signalcue-capture".to_string())
            .spawn(move || writer_loop(file, rx, counter))?;

        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
            written,
            dropped,
            path,
        })
    }

    pub fn write(&self, event: &Event) {
        if let Some(tx) = &self.tx
            && tx.try_send(event.clone()).is_err()
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn stop(&mut self) {
        // Closing the channel ends the writer loop, which flushes on exit.
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn writer_loop(file: File, rx: Receiver<Event>, written: Arc<AtomicU64>) {
    let mut out = BufWriter::with_capacity(BUFFER_BYTES, file);
    while let Ok(event) = rx.recv() {
        if serde_json::to_writer(&mut out, &event).is_ok() && out.write_all(b"\n").is_ok() {
            written.fetch_add(1, Ordering::Relaxed);
        }
    }
    let _ = out.flush();
}

/// `2026-12-08_1659` in UTC, for capture file names.
pub fn timestamp_slug() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let days = secs / 86_400;
    let mut remainder = secs % 86_400;
    let hour = remainder / 3_600;
    remainder %= 3_600;
    let minute = remainder / 60;

    // Civil date from days since epoch (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}_{hour:02}{minute:02}")
}

/// Default capture location, resolved by whichever process owns the engine.
pub fn suggested_path() -> Option<std::path::PathBuf> {
    crate::platform::data_dir().map(|dir| {
        dir.join("captures")
            .join(format!("signalcue-{}.jsonl", timestamp_slug()))
    })
}

/// Read a capture file into memory. Malformed lines are skipped, not fatal: a
/// truncated file (killed process) is still worth replaying.
pub fn read_capture(path: &Path) -> std::io::Result<Vec<Event>> {
    let text = std::fs::read_to_string(path)?;
    Ok(text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Event>(line).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Direction, Payload};

    fn event(addr: &str) -> Event {
        Event::new(
            "test".to_string(),
            Direction::In,
            Payload::Osc {
                addr: addr.to_string(),
                args: vec![],
            },
        )
    }

    #[test]
    fn writes_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.jsonl");
        {
            let capture = Capture::start(path.clone()).unwrap();
            capture.write(&event("/a"));
            capture.write(&event("/b"));
        }
        let events = read_capture(&path).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].payload.osc_addr(), Some("/a"));
        assert_eq!(events[1].payload.osc_addr(), Some("/b"));
    }

    #[test]
    fn counters_track_written_events() {
        let dir = tempfile::tempdir().unwrap();
        let mut capture = Capture::start(dir.path().join("c.jsonl")).unwrap();
        for i in 0..50 {
            capture.write(&event(&format!("/{i}")));
        }
        capture.stop();
        assert_eq!(capture.written(), 50);
        assert_eq!(capture.dropped(), 0);
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.jsonl");
        std::fs::write(&path, "{\"non\":\"un evento\"}\n\nroba\n").unwrap();
        assert!(read_capture(&path).unwrap().is_empty());
    }

    #[test]
    fn timestamp_slug_looks_like_a_date() {
        let slug = timestamp_slug();
        assert_eq!(slug.len(), 15, "{slug}");
        assert_eq!(slug.as_bytes()[4], b'-');
        assert_eq!(slug.as_bytes()[7], b'-');
        assert_eq!(slug.as_bytes()[10], b'_');
    }

    #[test]
    fn suggested_path_is_absolute_when_a_data_dir_exists() {
        if let Some(path) = suggested_path() {
            assert!(path.is_absolute());
            assert!(path.to_string_lossy().ends_with(".jsonl"));
        }
    }

    #[test]
    fn creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/dir/c.jsonl");
        let _capture = Capture::start(path.clone()).unwrap();
        assert!(path.exists());
    }
}
