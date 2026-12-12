//! OSC over UDP source.

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};

use super::{Counters, EventSender, RunningSource, SourceError};
use crate::message::{Direction, Event, OscArg, Payload};

const RECV_BUFFER_BYTES: usize = 4 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_millis(200);

/// Bind an OSC listener and start its thread.
///
/// The socket is created here, not in the thread, so that a bind error (port in
/// use, invalid address) is reported to the caller instead of disappearing.
pub fn spawn(
    id: &str,
    bind: &str,
    port: u16,
    tx: EventSender,
    counters: Counters,
) -> Result<RunningSource, SourceError> {
    let ip: IpAddr = bind
        .parse()
        .map_err(|_| SourceError::Addr(bind.to_string()))?;
    let socket = open_socket(SocketAddr::new(ip, port))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let source_id = id.to_string();

    let handle = thread::Builder::new()
        .name(format!("osc-{id}"))
        .spawn(move || {
            let mut buf = vec![0u8; 65_535];
            while !stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
                match socket.recv_from(&mut buf) {
                    Ok((len, _peer)) => {
                        for (addr, args) in decode(&buf[..len]) {
                            let event = Event::new(
                                source_id.clone(),
                                Direction::In,
                                Payload::Osc { addr, args },
                            );
                            counters.publish(&tx, event);
                        }
                    }
                    Err(err)
                        if matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        tracing::warn!(target: "signalcue::osc", %err, "listener interrotto");
                        break;
                    }
                }
            }
            tracing::debug!(target: "signalcue::osc", %source_id, "listener terminato");
        })?;

    Ok(RunningSource::new(stop, handle))
}

fn open_socket(addr: SocketAddr) -> Result<UdpSocket, SourceError> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    // Large receive buffer: a burst of OSC frames must not be dropped by the
    // kernel before we get to drain it. Failure is not fatal.
    if let Err(err) = socket.set_recv_buffer_size(RECV_BUFFER_BYTES) {
        tracing::debug!(target: "signalcue::osc", %err, "SO_RCVBUF non impostabile");
    }
    socket.set_read_timeout(Some(READ_TIMEOUT))?;
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

/// Decode a datagram into one entry per message, flattening nested bundles.
///
/// Bundles lose their timetag: SignalCue forwards immediately (SPEC §3, UDP only).
pub fn decode(data: &[u8]) -> Vec<(String, Vec<OscArg>)> {
    let mut out = Vec::new();
    match rosc::decoder::decode_udp(data) {
        Ok((_rest, packet)) => flatten(&packet, &mut out),
        Err(err) => {
            tracing::debug!(target: "signalcue::osc", %err, len = data.len(), "pacchetto OSC scartato");
        }
    }
    out
}

fn flatten(packet: &rosc::OscPacket, out: &mut Vec<(String, Vec<OscArg>)>) {
    match packet {
        rosc::OscPacket::Message(message) => {
            out.push((
                message.addr.clone(),
                message.args.iter().map(convert_arg).collect(),
            ));
        }
        rosc::OscPacket::Bundle(bundle) => {
            for inner in &bundle.content {
                flatten(inner, out);
            }
        }
    }
}

fn convert_arg(arg: &rosc::OscType) -> OscArg {
    match arg {
        rosc::OscType::Int(v) => OscArg::Int(*v),
        rosc::OscType::Float(v) => OscArg::Float(*v),
        rosc::OscType::String(v) => OscArg::Str(v.clone()),
        rosc::OscType::Blob(v) => OscArg::Blob(v.clone()),
        rosc::OscType::Long(v) => OscArg::Long(*v),
        rosc::OscType::Double(v) => OscArg::Double(*v),
        rosc::OscType::Char(v) => OscArg::Char(*v),
        rosc::OscType::Bool(v) => OscArg::Bool(*v),
        other => OscArg::Other(format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_plain_message() {
        let packet = rosc::OscPacket::Message(rosc::OscMessage {
            addr: "/mixer/1".into(),
            args: vec![rosc::OscType::Float(0.5)],
        });
        let bytes = rosc::encoder::encode(&packet).unwrap();
        let decoded = decode(&bytes);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].0, "/mixer/1");
        assert_eq!(decoded[0].1, vec![OscArg::Float(0.5)]);
    }

    #[test]
    fn flattens_bundles() {
        let bundle = rosc::OscPacket::Bundle(rosc::OscBundle {
            timetag: rosc::OscTime {
                seconds: 0,
                fractional: 1,
            },
            content: vec![
                rosc::OscPacket::Message(rosc::OscMessage {
                    addr: "/a".into(),
                    args: vec![],
                }),
                rosc::OscPacket::Message(rosc::OscMessage {
                    addr: "/b".into(),
                    args: vec![rosc::OscType::Int(3)],
                }),
            ],
        });
        let bytes = rosc::encoder::encode(&bundle).unwrap();
        let decoded = decode(&bytes);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[1].0, "/b");
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        assert!(decode(&[]).is_empty());
        assert!(decode(&[1, 2, 3]).is_empty());
        assert!(decode(&[0, 0, 0, 0, 0, 0, 0, 0]).is_empty());
    }
}
