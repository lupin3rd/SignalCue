//! Local control protocol between the GUI and a headless daemon.
//!
//! The daemon owns the engine; the GUI is a thin client that polls state and
//! events and forwards commands. The transport is a Unix domain socket in the
//! user's runtime directory with `0600` permissions, so only the owner can
//! control the daemon.
//!
//! Wire format: a 4-byte big-endian length followed by that many bytes of JSON.
//! Length-prefixed frames avoid any ambiguity with the payload and keep the
//! state replies compact.
//!
//! Note on layering (ADR-0002): the socket API is the one operating-system
//! detail that lives outside `platform`, because a boxed read/write abstraction
//! would cost more than it buys for a single supported transport.
//!
//! One client at a time is supported for event delivery: the shared queue is
//! drained by whoever asks first. That is exactly what the GUI does.

use std::io;
#[cfg(unix)]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
#[cfg(unix)]
use std::sync::atomic::AtomicBool;
#[cfg(unix)]
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::engine::{Command, EngineHandle, Snapshot};
use crate::message::Event;

pub const PROTOCOL: u32 = 1;
#[cfg(unix)]
const MAX_FRAME: usize = 32 * 1024 * 1024;
#[cfg(unix)]
const IO_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(unix)]
const ACCEPT_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    Hello {
        protocol: u32,
    },
    /// One round trip: optional full state plus every event queued so far.
    Poll {
        with_state: bool,
    },
    Command(Command),
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Response {
    Welcome {
        protocol: u32,
        version: String,
        pid: u32,
        /// The daemon's configuration: the GUI adopts it instead of showing its
        /// own local file, which in remote mode would be a different show.
        config: Box<Config>,
        config_path: Option<String>,
    },
    Poll {
        state: Option<Box<Snapshot>>,
        events: Vec<Event>,
    },
    Ack,
    Error {
        message: String,
    },
}

#[cfg(unix)]
fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let payload =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if payload.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame troppo grande",
        ));
    }
    writer.write_all(&(payload.len() as u32).to_be_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

#[cfg(unix)]
fn read_frame<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> io::Result<T> {
    let mut length = [0u8; 4];
    reader.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame troppo grande",
        ));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// Default socket path: runtime directory, falling back to the data directory.
pub fn default_socket_path() -> Option<PathBuf> {
    crate::platform::runtime_dir().map(|dir| dir.join("signalcue.sock"))
}

/// Whether this build can serve and connect to a control socket at all.
///
/// The daemon checks it before opening OSC and MIDI ports: on Windows there is
/// no `UnixListener`, and a daemon that binds ports and then fails would look
/// like a crash instead of a missing feature.
pub fn control_supported() -> bool {
    cfg!(unix)
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// What the daemon tells clients about itself.
pub struct ServerInfo {
    /// Kept up to date by the daemon whenever a `SetConfig` is applied.
    pub config: Arc<Mutex<Config>>,
    pub config_path: Option<PathBuf>,
}

impl ServerInfo {
    pub fn new(config: Config, config_path: Option<PathBuf>) -> Self {
        Self {
            config: Arc::new(Mutex::new(config)),
            config_path,
        }
    }
}

/// Serve until a client asks for shutdown or the process dies.
///
/// The engine is shared, not owned: when this returns the caller drops the last
/// handle, which stops the sources and flushes any active capture.
///
/// The transport is a Unix domain socket. On the platforms where there is none
/// the function fails at once with a message the daemon can print: pretending to
/// serve would leave a daemon that runs and controls nothing.
#[cfg(not(unix))]
pub fn serve(_path: &Path, _engine: Arc<EngineHandle>, _info: Arc<ServerInfo>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "il socket di controllo non è ancora supportato su questa piattaforma",
    ))
}

#[cfg(unix)]
pub fn serve(path: &Path, engine: Arc<EngineHandle>, info: Arc<ServerInfo>) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // A leftover socket from a crashed daemon would block the bind.
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let shutdown = Arc::new(AtomicBool::new(false));

    {
        use std::os::unix::fs::PermissionsExt;

        let listener = std::os::unix::net::UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;

        tracing::info!(target: "signalcue::ipc", path = %path.display(), "daemon in ascolto");

        while !shutdown.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _addr)) => {
                    let engine = Arc::clone(&engine);
                    let shutdown = Arc::clone(&shutdown);
                    let info = Arc::clone(&info);
                    thread::Builder::new()
                        .name("signalcue-ipc-client".to_string())
                        .spawn(move || {
                            if let Err(err) = handle_client(stream, engine, shutdown, info) {
                                tracing::debug!(target: "signalcue::ipc", %err, "client disconnesso");
                            }
                        })?;
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(ACCEPT_POLL);
                }
                Err(err) => {
                    tracing::warn!(target: "signalcue::ipc", %err, "accept fallita");
                    thread::sleep(ACCEPT_POLL);
                }
            }
        }
    }

    let _ = std::fs::remove_file(path);
    tracing::info!(target: "signalcue::ipc", "daemon in chiusura");
    Ok(())
}

#[cfg(unix)]
fn handle_client(
    stream: std::os::unix::net::UnixStream,
    engine: Arc<EngineHandle>,
    shutdown: Arc<AtomicBool>,
    info: Arc<ServerInfo>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let mut reader = stream;

    let mut greeted = false;
    loop {
        let request: Request = match read_frame(&mut reader) {
            Ok(request) => request,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(err) => return Err(err),
        };

        match request {
            Request::Hello { protocol } => {
                if protocol != PROTOCOL {
                    write_frame(
                        &mut writer,
                        &Response::Error {
                            message: format!(
                                "protocollo {protocol} non supportato (atteso {PROTOCOL})"
                            ),
                        },
                    )?;
                    return Ok(());
                }
                greeted = true;
                let config = info
                    .config
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                write_frame(
                    &mut writer,
                    &Response::Welcome {
                        protocol: PROTOCOL,
                        version: env!("CARGO_PKG_VERSION").to_string(),
                        pid: std::process::id(),
                        config: Box::new(config),
                        config_path: info
                            .config_path
                            .as_ref()
                            .map(|path| path.display().to_string()),
                    },
                )?;
            }
            Request::Poll { with_state } if greeted => {
                let state = with_state.then(|| Box::new((*engine.snapshot()).clone()));
                let events = engine.drain();
                write_frame(&mut writer, &Response::Poll { state, events })?;
            }
            Request::Command(command) if greeted => {
                if let Command::SetConfig(config) = &command {
                    *info
                        .config
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = config.clone();
                }
                engine.send(command);
                write_frame(&mut writer, &Response::Ack)?;
            }
            Request::Shutdown if greeted => {
                write_frame(&mut writer, &Response::Ack)?;
                shutdown.store(true, Ordering::Relaxed);
                return Ok(());
            }
            _ => {
                write_frame(
                    &mut writer,
                    &Response::Error {
                        message: "handshake richiesto".to_string(),
                    },
                )?;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// What a client learns when it connects.
#[derive(Debug, Clone)]
pub struct Handshake {
    pub version: String,
    pub pid: u32,
    pub config: Config,
    pub config_path: Option<String>,
}

#[cfg(unix)]
#[derive(Debug)]
pub struct Client {
    stream: Mutex<std::os::unix::net::UnixStream>,
    path: PathBuf,
    pid: u32,
}

#[cfg(unix)]
impl Client {
    pub fn connect(path: &Path) -> io::Result<(Self, Handshake)> {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;

        let mut client = Self {
            stream: Mutex::new(stream),
            path: path.to_path_buf(),
            pid: 0,
        };

        match client.round_trip(&Request::Hello { protocol: PROTOCOL })? {
            Response::Welcome {
                pid,
                version,
                config,
                config_path,
                ..
            } => {
                client.pid = pid;
                Ok((
                    client,
                    Handshake {
                        version,
                        pid,
                        config: *config,
                        config_path,
                    },
                ))
            }
            Response::Error { message } => Err(io::Error::other(message)),
            other => Err(io::Error::other(format!("risposta inattesa: {other:?}"))),
        }
    }

    fn round_trip(&self, request: &Request) -> io::Result<Response> {
        let mut stream = self
            .stream
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        write_frame(&mut *stream, request)?;
        read_frame(&mut *stream)
    }

    pub fn poll(&self, with_state: bool) -> io::Result<(Option<Snapshot>, Vec<Event>)> {
        match self.round_trip(&Request::Poll { with_state })? {
            Response::Poll { state, events } => Ok((state.map(|boxed| *boxed), events)),
            Response::Error { message } => Err(io::Error::other(message)),
            other => Err(io::Error::other(format!("risposta inattesa: {other:?}"))),
        }
    }

    pub fn command(&self, command: Command) -> io::Result<()> {
        match self.round_trip(&Request::Command(command))? {
            Response::Ack => Ok(()),
            Response::Error { message } => Err(io::Error::other(message)),
            other => Err(io::Error::other(format!("risposta inattesa: {other:?}"))),
        }
    }

    pub fn shutdown(&self) -> io::Result<()> {
        match self.round_trip(&Request::Shutdown)? {
            Response::Ack => Ok(()),
            Response::Error { message } => Err(io::Error::other(message)),
            other => Err(io::Error::other(format!("risposta inattesa: {other:?}"))),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn daemon_pid(&self) -> u32 {
        self.pid
    }
}

/// Placeholder for platforms without a control socket yet. Keeps the daemon and
/// the GUI compiling, and fails at the point of use with a clear message.
#[cfg(not(unix))]
#[derive(Debug)]
pub struct Client {
    path: PathBuf,
}

#[cfg(not(unix))]
impl Client {
    pub fn connect(path: &Path) -> io::Result<(Self, Handshake)> {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "il controllo remoto non è ancora supportato su questa piattaforma",
        ))
    }

    pub fn poll(&self, _with_state: bool) -> io::Result<(Option<Snapshot>, Vec<Event>)> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "non supportato"))
    }

    pub fn command(&self, _command: Command) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "non supportato"))
    }

    pub fn shutdown(&self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "non supportato"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn daemon_pid(&self) -> u32 {
        0
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::config::{Config, SourceConfig};

    fn free_udp_port() -> u16 {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.local_addr().unwrap().port()
    }

    #[test]
    fn client_and_server_talk_over_a_socket() {
        let dir = tempfile::tempdir().unwrap();
        let socket_path = dir.path().join("sc.sock");
        let port = free_udp_port();

        let config = Config {
            sources: vec![SourceConfig::OscUdp {
                id: "in".into(),
                enabled: true,
                bind: "127.0.0.1".into(),
                port,
            }],
            ..Config::default()
        };
        let engine = Arc::new(crate::engine::start(config.clone(), 1_000).unwrap());
        let info = Arc::new(ServerInfo::new(config, Some(socket_path.clone())));

        let server = {
            let engine = Arc::clone(&engine);
            let path = socket_path.clone();
            thread::spawn(move || serve(&path, engine, info))
        };

        // Wait for the socket to appear.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !socket_path.exists() {
            assert!(std::time::Instant::now() < deadline, "socket mai creato");
            thread::sleep(Duration::from_millis(10));
        }

        let (client, handshake) = Client::connect(&socket_path).unwrap();
        assert_eq!(handshake.pid, std::process::id());
        assert_eq!(handshake.config.sources.len(), 1);
        assert_eq!(client.daemon_pid(), std::process::id());

        let (state, _events) = client.poll(true).unwrap();
        let state = state.expect("stato atteso");
        assert_eq!(state.sources.len(), 1);

        client.command(Command::Clear).unwrap();

        // Traffic reaches the daemon and comes back through the socket.
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/via-socket".into(),
            args: vec![],
        });
        sender
            .send_to(
                &rosc::encoder::encode(&packet).unwrap(),
                ("127.0.0.1", port),
            )
            .unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let (_state, events) = client.poll(false).unwrap();
            if let Some(event) = events.first() {
                assert_eq!(event.payload.osc_addr(), Some("/via-socket"));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "nessun evento dal daemon"
            );
            thread::sleep(Duration::from_millis(20));
        }

        client.shutdown().unwrap();
        let _ = server.join().unwrap();
        assert!(!socket_path.exists(), "il socket doveva essere rimosso");
    }

    #[test]
    fn connecting_without_a_daemon_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let err = Client::connect(&dir.path().join("nope.sock")).expect_err("atteso un errore");
        assert!(matches!(
            err.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        ));
    }

    #[test]
    fn frames_reject_oversized_payloads() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&(MAX_FRAME as u32 + 1).to_be_bytes());
        let err = read_frame::<_, Request>(&mut &buffer[..]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
