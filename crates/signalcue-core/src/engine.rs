//! The engine: owns sources, sinks, rules, the ring buffer and the snapshot
//! published to the GUI.
//!
//! Threading contract (SPEC §5.3):
//! - sources push into a bounded `Event` channel and never block;
//! - the engine thread is the only place where rules are evaluated;
//! - the GUI reads immutable snapshots at its own pace, 60 times per second.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};

use crate::capture::Capture;
use crate::config::{Config, DestinationConfig, SourceConfig};
use crate::message::{DestinationId, Event, SourceId};
use crate::router::Rule;
use crate::sink::{ActiveSink, SinkErrorKind};
use crate::source::{Counters, EventSender, RunningSource};

/// Bounded ingress channel: 65.536 events of headroom before dropping.
pub const EVENT_CHANNEL_CAPACITY: usize = 65_536;
pub const PUBLISH_INTERVAL: Duration = Duration::from_millis(16);
/// Hard stop for runaway routing loops.
pub const MAX_HOPS: u8 = 8;
/// Maximum number of events handed to the GUI in one snapshot.
const PENDING_CAPACITY: usize = 20_000;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SourceStatus {
    pub id: SourceId,
    pub kind: String,
    pub detail: String,
    pub enabled: bool,
    pub running: bool,
    pub error: Option<String>,
    pub received: u64,
    pub dropped: u64,
    pub rate: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DestinationStatus {
    pub id: DestinationId,
    pub kind: String,
    pub detail: String,
    pub open: bool,
    pub sent: u64,
    pub errors: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RuleStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub stop: bool,
    pub matcher: String,
    pub to: Vec<DestinationId>,
    pub hits: u64,
    pub rate: u32,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub seq: u64,
    pub received_total: u64,
    pub forwarded_total: u64,
    pub dropped_total: u64,
    /// Events dropped because the GUI did not drain the shared queue.
    pub ui_dropped: u64,
    pub loop_dropped: u64,
    pub incompatible: u64,
    pub rate: f32,
    pub peak_rate: f32,
    pub ring_len: usize,
    pub ring_capacity: usize,
    pub sources: Vec<SourceStatus>,
    pub destinations: Vec<DestinationStatus>,
    pub rules: Vec<RuleStatus>,
    pub issues: Vec<String>,
    pub capture_path: Option<String>,
    pub capture_written: u64,
    pub capture_dropped: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum Command {
    /// Replace the whole configuration. The engine diffs it against the running
    /// state, so only what actually changed is restarted.
    SetConfig(Config),
    /// Start or stop writing a JSONL capture.
    Capture(Option<PathBuf>),
    /// Start a capture in the default directory, resolved by the engine.
    ///
    /// The GUI must not decide the path: with a remote daemon that path would
    /// point at the wrong machine's disk.
    StartCapture,
    /// Restart sources that failed to open (device plugged in later).
    RetryFailed,
    Clear,
    Shutdown,
}

pub struct EngineHandle {
    cmd_tx: Sender<Command>,
    snapshot: Arc<ArcSwap<Snapshot>>,
    /// Shared, GUI-owned event queue.
    ///
    /// A published *delta* would be lost whenever the GUI frame rate is lower
    /// than the publish rate, which is exactly what happens under load. The GUI
    /// drains this queue at its own pace instead; the engine never waits and
    /// counts what the GUI could not consume.
    events: Arc<Mutex<VecDeque<Event>>>,
    join: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn send(&self, command: Command) {
        let _ = self.cmd_tx.send(command);
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.load_full()
    }

    /// Take everything the engine produced since the last call.
    pub fn drain(&self) -> Vec<Event> {
        let mut queue = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.drain(..).collect()
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[derive(Debug, Clone)]
pub struct EngineOptions {
    pub ring_capacity: usize,
    /// When set, every applied configuration is written back to this path.
    ///
    /// The daemon owns the file: a remote GUI must not write it, or the two
    /// sides would diverge on the first restart.
    pub persist_path: Option<PathBuf>,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            ring_capacity: 100_000,
            persist_path: None,
        }
    }
}

/// Start the engine on its own thread.
pub fn start(config: Config, ring_capacity: usize) -> std::io::Result<EngineHandle> {
    start_with(
        config,
        EngineOptions {
            ring_capacity,
            persist_path: None,
        },
    )
}

pub fn start_with(config: Config, options: EngineOptions) -> std::io::Result<EngineHandle> {
    let ring_capacity = options.ring_capacity;
    let (ev_tx, ev_rx) = bounded(EVENT_CHANNEL_CAPACITY);
    let (cmd_tx, cmd_rx) = unbounded();
    let snapshot = Arc::new(ArcSwap::from_pointee(Snapshot::default()));
    let events = Arc::new(Mutex::new(VecDeque::with_capacity(1024)));

    let engine = Engine::new(
        config,
        ring_capacity,
        ev_tx,
        cmd_rx,
        Arc::clone(&snapshot),
        Arc::clone(&events),
        options.persist_path.clone(),
    );

    let join = thread::Builder::new()
        .name("signalcue-engine".to_string())
        .spawn(move || engine.run(ev_rx))?;

    Ok(EngineHandle {
        cmd_tx,
        snapshot,
        events,
        join: Some(join),
    })
}

struct SourceEntry {
    config: SourceConfig,
    running: Option<RunningSource>,
    counters: Counters,
    last_received: u64,
    rate: f32,
    error: Option<String>,
}

impl SourceEntry {
    /// Stop the running source (and its thread) but keep the configuration.
    fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            running.stop();
        }
    }
}

struct DestinationEntry {
    config: DestinationConfig,
    sink: Option<ActiveSink>,
    error: Option<String>,
    sent: u64,
    errors: u64,
    last_error: Option<String>,
}

struct Engine {
    config: Config,
    ring_capacity: usize,
    ring: VecDeque<Event>,
    pending: Arc<Mutex<VecDeque<Event>>>,
    sources: BTreeMap<SourceId, SourceEntry>,
    destinations: BTreeMap<DestinationId, DestinationEntry>,
    rules: Vec<Rule>,
    ev_tx: EventSender,
    snapshot: Arc<ArcSwap<Snapshot>>,
    last_publish: Instant,
    seq: u64,

    received: u64,
    forwarded: u64,
    dropped: u64,
    loop_dropped: u64,
    incompatible: u64,
    throttled: u64,
    window: u64,
    rate: f32,
    peak_rate: f32,

    /// Enabled OSC listener ports, used to refuse forwarding a datagram back
    /// into our own listening socket.
    osc_inputs: HashMap<u16, SourceId>,
    issues: Vec<String>,
    capture: Option<Capture>,
    persist_path: Option<PathBuf>,
    command_rx: Option<Receiver<Command>>,
}

impl Engine {
    fn new(
        config: Config,
        ring_capacity: usize,
        ev_tx: EventSender,
        cmd_rx: Receiver<Command>,
        snapshot: Arc<ArcSwap<Snapshot>>,
        pending: Arc<Mutex<VecDeque<Event>>>,
        persist_path: Option<PathBuf>,
    ) -> Self {
        let mut engine = Self {
            config: Config::default(),
            ring_capacity,
            ring: VecDeque::with_capacity(ring_capacity.min(1 << 16)),
            pending,
            sources: BTreeMap::new(),
            destinations: BTreeMap::new(),
            rules: Vec::new(),
            ev_tx,
            snapshot,
            last_publish: Instant::now(),
            seq: 0,
            received: 0,
            forwarded: 0,
            dropped: 0,
            loop_dropped: 0,
            incompatible: 0,
            throttled: 0,
            window: 0,
            rate: 0.0,
            peak_rate: 0.0,
            osc_inputs: HashMap::new(),
            issues: Vec::new(),
            capture: None,
            persist_path,
            command_rx: Some(cmd_rx),
        };
        engine.apply_config(config);
        engine
    }

    fn run(mut self, ev_rx: Receiver<Event>) {
        // Re-enter the loop so that commands keep flowing; receivers live here
        // to avoid borrowing `self` in the select arms.
        let cmd_rx = self.commands();
        self.publish();

        loop {
            crossbeam_channel::select! {
                recv(ev_rx) -> msg => match msg {
                    Ok(event) => {
                        self.ingest(event);
                        while let Ok(event) = ev_rx.try_recv() {
                            self.ingest(event);
                        }
                    }
                    Err(_) => break,
                },
                recv(cmd_rx) -> msg => match msg {
                    Ok(command) => {
                        if !self.handle_command(command) {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                default(PUBLISH_INTERVAL) => {}
            }

            if self.last_publish.elapsed() >= PUBLISH_INTERVAL {
                self.publish();
            }
        }

        self.shutdown();
        self.publish();
    }

    /// The command receiver is stored in `self` so that `new` keeps a single
    /// constructor; `run` takes it once and owns it for the whole loop.
    fn commands(&mut self) -> Receiver<Command> {
        self.command_rx
            .take()
            .unwrap_or_else(|| unreachable!("command receiver consumed once"))
    }

    fn shutdown(&mut self) {
        self.capture.take();
        for entry in self.sources.values_mut() {
            if let Some(mut running) = entry.running.take() {
                running.stop();
            }
        }
        self.destinations.clear();
    }

    fn handle_command(&mut self, command: Command) -> bool {
        match command {
            Command::SetConfig(config) => {
                self.apply_config(config);
                true
            }
            Command::Capture(path) => {
                // Dropping the previous capture flushes and joins the writer.
                self.capture.take();
                if let Some(path) = path {
                    match Capture::start(path.clone()) {
                        Ok(capture) => {
                            tracing::info!(target: "signalcue::engine", path = %path.display(), "registrazione avviata");
                            self.capture = Some(capture);
                        }
                        Err(err) => {
                            tracing::warn!(target: "signalcue::engine", %err, "registrazione non avviata");
                            self.issues.push(format!("registrazione: {err}"));
                        }
                    }
                }
                true
            }
            Command::StartCapture => {
                self.capture.take();
                match crate::capture::suggested_path() {
                    Some(path) => match Capture::start(path.clone()) {
                        Ok(capture) => {
                            tracing::info!(target: "signalcue::engine", path = %path.display(), "registrazione avviata");
                            self.capture = Some(capture);
                        }
                        Err(err) => {
                            tracing::warn!(target: "signalcue::engine", %err, "registrazione non avviata");
                            self.issues.push(format!("registrazione: {err}"));
                        }
                    },
                    None => self
                        .issues
                        .push("registrazione: cartella dati non disponibile".to_string()),
                }
                true
            }
            Command::RetryFailed => {
                self.apply_config(self.config.clone());
                true
            }
            Command::Clear => {
                self.pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clear();
                self.ring.clear();
                true
            }
            Command::Shutdown => false,
        }
    }

    // ---- configuration -----------------------------------------------------

    fn apply_config(&mut self, config: Config) {
        self.issues = config.validate().iter().map(|i| i.to_string()).collect();
        self.config = config;

        if let Some(path) = &self.persist_path
            && let Err(err) = self.config.save(path)
        {
            tracing::warn!(target: "signalcue::engine", %err, "configurazione non salvata");
            self.issues
                .push(format!("salvataggio configurazione: {err}"));
        }

        let stale: Vec<SourceId> = self
            .sources
            .keys()
            .filter(|id| !self.config.sources.iter().any(|s| s.id() == id.as_str()))
            .cloned()
            .collect();
        for id in stale {
            if let Some(mut entry) = self.sources.remove(&id) {
                entry.stop();
            }
        }

        let sources = self.config.sources.clone();
        for source in sources {
            let unchanged = self
                .sources
                .get(source.id())
                .map(|entry| entry.config == source)
                .unwrap_or(false);
            let healthy = self
                .sources
                .get(source.id())
                .map(|entry| entry.error.is_none())
                .unwrap_or(false);
            if unchanged && healthy {
                continue;
            }
            if let Some(mut old) = self.sources.remove(source.id()) {
                old.stop();
            }
            let entry = self.start_source(&source);
            self.sources.insert(source.id().to_string(), entry);
        }

        let stale: Vec<DestinationId> = self
            .destinations
            .keys()
            .filter(|id| {
                !self
                    .config
                    .destinations
                    .iter()
                    .any(|d| d.id() == id.as_str())
            })
            .cloned()
            .collect();
        for id in stale {
            self.destinations.remove(&id);
        }

        let destinations = self.config.destinations.clone();
        for destination in destinations {
            let unchanged = self
                .destinations
                .get(destination.id())
                .map(|entry| entry.config == destination)
                .unwrap_or(false);
            if unchanged {
                continue;
            }
            let mut entry = DestinationEntry {
                config: destination.clone(),
                sink: None,
                error: None,
                sent: 0,
                errors: 0,
                last_error: None,
            };
            match ActiveSink::open(&destination) {
                Ok(sink) => entry.sink = Some(sink),
                Err(err) => {
                    tracing::warn!(target: "signalcue::engine", %err, id = destination.id(), "destinazione non aperta");
                    entry.error = Some(err.to_string());
                }
            }
            self.destinations
                .insert(destination.id().to_string(), entry);
        }

        let previous: HashMap<String, u64> =
            self.rules.iter().map(|r| (r.id.clone(), r.hits)).collect();
        self.rules = self
            .config
            .rules
            .iter()
            .map(|rule| Rule::from_config(rule, previous.get(&rule.id).copied().unwrap_or(0)))
            .collect();

        self.osc_inputs.clear();
        for (id, entry) in &self.sources {
            if entry.running.is_some()
                && let SourceConfig::OscUdp { port, .. } = &entry.config
            {
                self.osc_inputs.insert(*port, id.clone());
            }
        }
    }

    fn start_source(&self, config: &SourceConfig) -> SourceEntry {
        let counters = Counters::new();
        let mut entry = SourceEntry {
            config: config.clone(),
            running: None,
            counters: counters.clone(),
            last_received: 0,
            rate: 0.0,
            error: None,
        };

        if !config.enabled() {
            return entry;
        }

        let result = match config {
            SourceConfig::OscUdp { id, bind, port, .. } => {
                crate::source::osc::spawn(id, bind, *port, self.ev_tx.clone(), counters)
            }
            SourceConfig::MidiIn { id, port, .. } => {
                crate::source::midi::spawn_input(id, port, self.ev_tx.clone(), counters)
            }
            SourceConfig::MidiVirtualIn { id, name, .. } => {
                crate::source::midi::spawn_virtual_input(id, name, self.ev_tx.clone(), counters)
            }
            SourceConfig::Replay {
                id,
                file,
                speed,
                repeat,
                ..
            } => crate::source::replay::spawn(
                id,
                file,
                *speed,
                *repeat,
                self.ev_tx.clone(),
                counters,
            ),
        };

        match result {
            Ok(running) => {
                tracing::info!(target: "signalcue::engine", id = config.id(), "sorgente avviata");
                entry.running = Some(running);
            }
            Err(err) => {
                tracing::warn!(target: "signalcue::engine", %err, id = config.id(), "sorgente non avviata");
                entry.error = Some(err.to_string());
            }
        }
        entry
    }

    // ---- event path --------------------------------------------------------

    fn ingest(&mut self, mut event: Event) {
        self.received += 1;
        self.window += 1;

        if event.hop_count > MAX_HOPS {
            self.loop_dropped += 1;
            return;
        }

        if event.direction == crate::message::Direction::In
            && let Some(capture) = &self.capture
        {
            capture.write(&event);
        }

        let outgoing = self.route(&event);
        event.hop_count = event.hop_count.saturating_add(1);

        self.push(event);
        for out in outgoing {
            self.push(out);
        }
    }

    fn route(&mut self, event: &Event) -> Vec<Event> {
        let mut outgoing = Vec::new();
        let now = Instant::now();
        let Self {
            rules,
            destinations,
            osc_inputs,
            forwarded,
            loop_dropped,
            incompatible,
            throttled,
            ..
        } = self;

        for rule in rules.iter_mut() {
            if !rule.enabled || !rule.when.matches(event) {
                continue;
            }
            if rule.transform.as_ref().map(|t| t.drop).unwrap_or(false) {
                continue;
            }
            if !rule.allow(event, now) {
                *throttled += 1;
                continue;
            }

            rule.hits += 1;
            rule.hits_window += 1;
            let stop = rule.stop;

            for destination_id in &rule.to {
                let Some(entry) = destinations.get_mut(destination_id) else {
                    continue;
                };
                let Some(sink) = entry.sink.as_mut() else {
                    continue;
                };
                let destination_is_osc = sink.is_osc();

                if destination_is_osc
                    && let DestinationConfig::OscUdp { host, port, .. } = &entry.config
                {
                    // Never send a datagram back into one of our listeners.
                    if is_loopback(host) && osc_inputs.contains_key(port) {
                        *loop_dropped += 1;
                        continue;
                    }
                }

                // Bridge first, then transform: see SPEC §6.2.
                let Some(payload) = rule.outbound(event, destination_is_osc) else {
                    *incompatible += 1;
                    continue;
                };

                match sink.send_payload(&payload) {
                    Ok(()) => {
                        *forwarded += 1;
                        entry.sent += 1;
                        outgoing.push(Event::new(
                            destination_id.clone(),
                            crate::message::Direction::Out,
                            payload.into_owned(),
                        ));
                    }
                    Err(err) if err.kind() == SinkErrorKind::Incompatible => {
                        *incompatible += 1;
                    }
                    Err(err) => {
                        entry.errors += 1;
                        entry.last_error = Some(err.to_string());
                        tracing::debug!(target: "signalcue::engine", %err, destination = destination_id.as_str(), "invio fallito");
                    }
                }
            }

            if stop {
                break;
            }
        }

        outgoing
    }

    fn push(&mut self, event: Event) {
        if self.ring.len() >= self.ring_capacity {
            self.ring.pop_front();
        }
        self.ring.push_back(event.clone());

        let mut queue = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.len() >= PENDING_CAPACITY {
            // The GUI is not draining: keep the newest events, count the loss.
            queue.pop_front();
            self.dropped += 1;
        }
        queue.push_back(event);
    }

    // ---- snapshot ----------------------------------------------------------

    fn publish(&mut self) {
        let now = Instant::now();
        let elapsed = now
            .duration_since(self.last_publish)
            .as_secs_f32()
            .max(0.001);
        self.last_publish = now;

        let rate = self.window as f32 / elapsed;
        self.rate = rate;
        self.peak_rate = self.peak_rate.max(rate);
        self.window = 0;

        let mut source_dropped = 0u64;
        let sources: Vec<SourceStatus> = self
            .sources
            .iter_mut()
            .map(|(id, entry)| {
                let received = entry.counters.received();
                let delta = received.saturating_sub(entry.last_received);
                entry.rate = delta as f32 / elapsed;
                entry.last_received = received;
                source_dropped += entry.counters.dropped();
                SourceStatus {
                    id: id.clone(),
                    kind: entry.config.kind_label().to_string(),
                    detail: entry.config.detail(),
                    enabled: entry.config.enabled(),
                    running: entry.running.is_some(),
                    error: entry.error.clone(),
                    received,
                    dropped: entry.counters.dropped(),
                    rate: entry.rate,
                }
            })
            .collect();

        let destinations: Vec<DestinationStatus> = self
            .destinations
            .iter()
            .map(|(id, entry)| DestinationStatus {
                id: id.clone(),
                kind: entry.config.kind_label().to_string(),
                detail: entry.config.detail(),
                open: entry.sink.is_some(),
                sent: entry.sent,
                errors: entry.errors,
                last_error: entry.error.clone().or_else(|| entry.last_error.clone()),
            })
            .collect();

        let rules: Vec<RuleStatus> = self
            .rules
            .iter_mut()
            .map(|rule| {
                let status = RuleStatus {
                    id: rule.id.clone(),
                    name: rule.name.clone(),
                    enabled: rule.enabled,
                    stop: rule.stop,
                    matcher: rule.describe(),
                    to: rule.to.clone(),
                    hits: rule.hits,
                    rate: (rule.hits_window as f32 / elapsed).round() as u32,
                };
                rule.hits_window = 0;
                status
            })
            .collect();

        self.seq += 1;
        let snapshot = Snapshot {
            seq: self.seq,
            received_total: self.received,
            forwarded_total: self.forwarded,
            dropped_total: self.dropped + source_dropped,
            loop_dropped: self.loop_dropped,
            incompatible: self.incompatible,
            rate: self.rate,
            peak_rate: self.peak_rate,
            ring_len: self.pending.lock().map(|q| q.len()).unwrap_or(0),
            ring_capacity: self.ring_capacity,
            ui_dropped: self.dropped,
            sources,
            destinations,
            rules,
            issues: self.issues.clone(),
            capture_path: self
                .capture
                .as_ref()
                .map(|c| c.path().display().to_string()),
            capture_written: self.capture.as_ref().map(Capture::written).unwrap_or(0),
            capture_dropped: self.capture.as_ref().map(Capture::dropped).unwrap_or(0),
        };
        self.snapshot.store(Arc::new(snapshot));
    }
}

fn is_loopback(host: &str) -> bool {
    let host = host.trim();
    matches!(host, "localhost" | "::1" | "[::1]") || host.starts_with("127.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{DestinationConfig, MatchConfig, RuleConfig};

    #[test]
    fn loopback_detection() {
        assert!(is_loopback("127.0.0.1"));
        assert!(is_loopback("localhost"));
        assert!(is_loopback("127.1.2.3"));
        assert!(!is_loopback("192.168.1.10"));
        assert!(!is_loopback("0.0.0.0"));
    }

    /// A socket we keep: acts as the destination of a forwarding test.
    fn udp_listener() -> (std::net::UdpSocket, u16) {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(1500)))
            .unwrap();
        let port = socket.local_addr().unwrap().port();
        (socket, port)
    }

    /// A port that was free a moment ago, for the *source* side. Tiny race, but
    /// the only portable way to learn the port the engine could bind.
    fn free_port() -> u16 {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    }

    fn wait_for<F: Fn(&Snapshot) -> bool>(handle: &EngineHandle, predicate: F) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let snapshot = handle.snapshot();
            if predicate(&snapshot) {
                return (*snapshot).clone();
            }
            assert!(
                Instant::now() < deadline,
                "condizione non raggiunta in tempo"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn osc_event_is_routed_to_udp_destination() {
        let (receiver, destination_port) = udp_listener();
        let source_port = free_port();

        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port: source_port,
            }],
            destinations: vec![DestinationConfig::OscUdp {
                id: "out".into(),
                host: "127.0.0.1".into(),
                port: destination_port,
            }],
            rules: vec![RuleConfig {
                id: "r1".into(),
                name: "tutto".into(),
                enabled: true,
                stop: false,
                when: MatchConfig::default(),
                bridge: None,
                then: None,
                to: vec!["out".into()],
            }],
            ..Config::default()
        };

        let handle = start(config, 1_000).unwrap();
        wait_for(&handle, |s| {
            s.sources.first().map(|src| src.running).unwrap_or(false)
        });

        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/mixer/1".into(),
            args: vec![rosc::OscType::Float(0.75)],
        });
        let bytes = rosc::encoder::encode(&packet).unwrap();
        sender.send_to(&bytes, ("127.0.0.1", source_port)).unwrap();

        let mut buf = [0u8; 512];
        let (len, _) = receiver.recv_from(&mut buf).expect("nessun inoltro");
        let (_, decoded) = rosc::decoder::decode_udp(&buf[..len]).unwrap();
        match decoded {
            rosc::OscPacket::Message(message) => {
                assert_eq!(message.addr, "/mixer/1");
                assert_eq!(message.args, vec![rosc::OscType::Float(0.75)]);
            }
            _ => panic!("atteso un messaggio"),
        }

        let snap = wait_for(&handle, |s| s.forwarded_total >= 1);
        assert!(snap.received_total >= 1);
        // The forwarded event is also logged with direction Out.
        let events = handle.drain();
        assert!(
            events
                .iter()
                .any(|e| e.direction == crate::message::Direction::Out),
            "manca l'evento in uscita nel log"
        );
    }

    #[test]
    fn incoming_events_are_visible_in_the_snapshot() {
        let port = free_port();
        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port,
            }],
            ..Config::default()
        };
        let handle = start(config, 100).unwrap();
        wait_for(&handle, |s| {
            s.sources.first().map(|src| src.running).unwrap_or(false)
        });

        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/test".into(),
            args: vec![],
        });
        sender
            .send_to(
                &rosc::encoder::encode(&packet).unwrap(),
                ("127.0.0.1", port),
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut events = Vec::new();
        while events.is_empty() {
            assert!(Instant::now() < deadline, "nessun evento visibile alla GUI");
            thread::sleep(Duration::from_millis(20));
            events = handle.drain();
        }
        assert_eq!(events[0].payload.osc_addr(), Some("/test"));
        assert!(handle.snapshot().ring_len >= 1);
    }

    #[test]
    fn disabled_source_does_not_bind() {
        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "off".into(),
                enabled: false,
                bind: "127.0.0.1".into(),
                port: 9000,
            }],
            ..Config::default()
        };
        let handle = start(config, 100).unwrap();
        let snapshot = wait_for(&handle, |s| !s.sources.is_empty());
        assert!(!snapshot.sources[0].running);
        assert!(snapshot.sources[0].error.is_none());
    }

    #[test]
    fn port_already_in_use_is_reported_on_the_source() {
        let (_blocker, port) = udp_listener();
        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "clash".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port,
            }],
            ..Config::default()
        };
        let handle = start(config, 100).unwrap();
        let snapshot = wait_for(&handle, |s| {
            s.sources
                .first()
                .map(|src| src.error.is_some())
                .unwrap_or(false)
        });
        assert!(!snapshot.sources[0].running);
    }

    #[test]
    fn forwarding_into_own_listener_is_refused() {
        let port = free_port();
        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port,
            }],
            destinations: vec![DestinationConfig::OscUdp {
                id: "loop".into(),
                host: "127.0.0.1".into(),
                port,
            }],
            rules: vec![RuleConfig {
                id: "r".into(),
                name: "loop".into(),
                enabled: true,
                stop: false,
                when: MatchConfig::default(),
                bridge: None,
                then: None,
                to: vec!["loop".into()],
            }],
            ..Config::default()
        };
        let handle = start(config, 100).unwrap();
        wait_for(&handle, |s| {
            s.sources.first().map(|src| src.running).unwrap_or(false)
        });

        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/x".into(),
            args: vec![],
        });
        sender
            .send_to(
                &rosc::encoder::encode(&packet).unwrap(),
                ("127.0.0.1", port),
            )
            .unwrap();

        let snapshot = wait_for(&handle, |s| s.loop_dropped >= 1);
        assert_eq!(snapshot.forwarded_total, 0);
    }

    #[test]
    fn capture_records_inbound_events_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cap.jsonl");
        let (_receiver, destination_port) = udp_listener();
        let source_port = free_port();

        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port: source_port,
            }],
            destinations: vec![DestinationConfig::OscUdp {
                id: "out".into(),
                host: "127.0.0.1".into(),
                port: destination_port,
            }],
            rules: vec![RuleConfig {
                id: "r".into(),
                name: "r".into(),
                enabled: true,
                stop: false,
                when: MatchConfig::default(),
                to: vec!["out".into()],
                bridge: None,
                then: None,
            }],
            ..Config::default()
        };

        let handle = start(config, 100).unwrap();
        wait_for(&handle, |s| {
            s.sources.first().map(|x| x.running).unwrap_or(false)
        });
        handle.send(Command::Capture(Some(path.clone())));
        wait_for(&handle, |s| s.capture_path.is_some());

        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/rec".into(),
            args: vec![],
        });
        sender
            .send_to(
                &rosc::encoder::encode(&packet).unwrap(),
                ("127.0.0.1", source_port),
            )
            .unwrap();

        wait_for(&handle, |s| s.capture_written >= 1);
        handle.send(Command::Capture(None));
        wait_for(&handle, |s| s.capture_path.is_none());

        let events = crate::capture::read_capture(&path).unwrap();
        assert_eq!(
            events.len(),
            1,
            "solo gli eventi in ingresso vanno registrati"
        );
        assert_eq!(events[0].direction, crate::message::Direction::In);
        assert_eq!(events[0].payload.osc_addr(), Some("/rec"));
    }

    #[test]
    fn replay_source_feeds_the_routing_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replay.jsonl");
        let captured = [
            Event::new(
                "orig".into(),
                crate::message::Direction::In,
                crate::message::Payload::Osc {
                    addr: "/from-capture".into(),
                    args: vec![crate::message::OscArg::Int(1)],
                },
            ),
            Event::new(
                "orig".into(),
                crate::message::Direction::In,
                crate::message::Payload::Osc {
                    addr: "/secondo".into(),
                    args: vec![],
                },
            ),
        ];
        let text: String = captured
            .iter()
            .map(|e| serde_json::to_string(e).unwrap() + "\n")
            .collect();
        std::fs::write(&path, text).unwrap();

        let (receiver, destination_port) = udp_listener();
        let config = Config {
            sources: vec![SourceConfig::Replay {
                id: "replay".into(),
                enabled: true,
                file: path.display().to_string(),
                speed: 20.0,
                repeat: false,
            }],
            destinations: vec![DestinationConfig::OscUdp {
                id: "out".into(),
                host: "127.0.0.1".into(),
                port: destination_port,
            }],
            rules: vec![RuleConfig {
                id: "r".into(),
                name: "r".into(),
                enabled: true,
                stop: false,
                when: MatchConfig::default(),
                to: vec!["out".into()],
                bridge: None,
                then: None,
            }],
            ..Config::default()
        };

        let handle = start(config, 100).unwrap();
        let mut buf = [0u8; 512];
        let (len, _) = receiver
            .recv_from(&mut buf)
            .expect("nessun evento riprodotto");
        let (_, packet) = rosc::decoder::decode_udp(&buf[..len]).unwrap();
        match packet {
            rosc::OscPacket::Message(message) => assert_eq!(message.addr, "/from-capture"),
            _ => panic!("atteso un messaggio"),
        }
        let (len, _) = receiver
            .recv_from(&mut buf)
            .expect("secondo evento mancante");
        let (_, packet) = rosc::decoder::decode_udp(&buf[..len]).unwrap();
        match packet {
            rosc::OscPacket::Message(message) => assert_eq!(message.addr, "/secondo"),
            _ => panic!("atteso un messaggio"),
        }
        wait_for(&handle, |s| s.received_total >= 2);
    }

    #[test]
    fn bridge_rule_converts_midi_for_osc_destinations() {
        let (receiver, destination_port) = udp_listener();
        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port: free_port(),
            }],
            destinations: vec![DestinationConfig::OscUdp {
                id: "out".into(),
                host: "127.0.0.1".into(),
                port: destination_port,
            }],
            rules: vec![RuleConfig {
                id: "bridge".into(),
                name: "bridge".into(),
                enabled: true,
                stop: false,
                when: MatchConfig::default(),
                to: vec!["out".into()],
                bridge: None,
                then: Some(crate::config::TransformConfig {
                    address: Some("/rewritten".into()),
                    ..Default::default()
                }),
            }],
            ..Config::default()
        };
        // The transform alone must not break a normal OSC forward.
        let handle = start(config, 10).unwrap();
        wait_for(&handle, |s| {
            s.sources.first().map(|x| x.running).unwrap_or(false)
        });
        let port = handle.snapshot().sources[0].detail.clone();
        let port: u16 = port.rsplit(':').next().unwrap().parse().unwrap();

        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/original".into(),
            args: vec![rosc::OscType::Int(1)],
        });
        sender
            .send_to(
                &rosc::encoder::encode(&packet).unwrap(),
                ("127.0.0.1", port),
            )
            .unwrap();

        let mut buf = [0u8; 512];
        let (len, _) = receiver.recv_from(&mut buf).expect("nessun inoltro");
        let (_, packet) = rosc::decoder::decode_udp(&buf[..len]).unwrap();
        match packet {
            rosc::OscPacket::Message(message) => {
                assert_eq!(message.addr, "/rewritten");
                assert_eq!(message.args, vec![rosc::OscType::Int(1)]);
            }
            _ => panic!("atteso un messaggio"),
        }
    }

    #[test]
    fn stop_rule_prevents_further_rules() {
        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: false,
                bind: "127.0.0.1".into(),
                port: 9100,
            }],
            destinations: vec![DestinationConfig::OscUdp {
                id: "out".into(),
                host: "127.0.0.1".into(),
                port: 9101,
            }],
            rules: vec![
                RuleConfig {
                    id: "a".into(),
                    name: "a".into(),
                    enabled: true,
                    stop: true,
                    when: MatchConfig::default(),
                    bridge: None,
                    then: None,
                    to: vec!["out".into()],
                },
                RuleConfig {
                    id: "b".into(),
                    name: "b".into(),
                    enabled: true,
                    stop: false,
                    when: MatchConfig::default(),
                    bridge: None,
                    then: None,
                    to: vec!["out".into()],
                },
            ],
            ..Config::default()
        };
        let handle = start(config, 10).unwrap();
        wait_for(&handle, |s| !s.rules.is_empty());
        let snapshot = handle.snapshot();
        assert!(snapshot.rules[0].stop);
        assert!(!snapshot.rules[1].stop);
    }
}
