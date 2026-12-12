//! OSC destination over UDP.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

use super::SinkError;
use crate::message::OscArg;

pub struct UdpSink {
    socket: UdpSocket,
    target: SocketAddr,
    sent: u64,
    errors: u64,
}

impl UdpSink {
    pub fn open(host: &str, port: u16) -> Result<Self, SinkError> {
        let target = (host, port)
            .to_socket_addrs()
            .map_err(|err| SinkError::Addr(format!("{host}:{port} ({err})")))?
            .next()
            .ok_or_else(|| SinkError::Addr(format!("{host}:{port}")))?;

        // Bind to an ephemeral local port. The socket is deliberately NOT
        // connected: on a connected UDP socket the ICMP port-unreachable of a
        // destination that is temporarily down surfaces as ECONNREFUSED on the
        // *next* send, turning a normal restart of, say, TouchDesigner into a
        // scary error in the UI. `send_to` is fire-and-forget, like OSC itself.
        let bind: SocketAddr = if target.is_ipv4() {
            "0.0.0.0:0".parse().expect("costante valida")
        } else {
            "[::]:0".parse().expect("costante valida")
        };
        let socket = UdpSocket::bind(bind)?;

        Ok(Self {
            socket,
            target,
            sent: 0,
            errors: 0,
        })
    }

    pub fn send(&mut self, addr: &str, args: &[OscArg]) -> Result<(), SinkError> {
        let message = rosc::OscMessage {
            addr: addr.to_string(),
            args: args
                .iter()
                .map(to_osc_type)
                .collect::<Result<Vec<_>, _>>()?,
        };
        let bytes = rosc::encoder::encode(&rosc::OscPacket::Message(message))
            .map_err(|err| SinkError::Unencodable(err.to_string()))?;

        match self.socket.send_to(&bytes, self.target) {
            Ok(_) => {
                self.sent += 1;
                Ok(())
            }
            Err(err) => {
                self.errors += 1;
                Err(SinkError::Io(err))
            }
        }
    }

    pub fn target(&self) -> SocketAddr {
        self.target
    }

    pub fn sent(&self) -> u64 {
        self.sent
    }

    pub fn errors(&self) -> u64 {
        self.errors
    }
}

fn to_osc_type(arg: &OscArg) -> Result<rosc::OscType, SinkError> {
    Ok(match arg {
        OscArg::Int(v) => rosc::OscType::Int(*v),
        OscArg::Float(v) => rosc::OscType::Float(*v),
        OscArg::Str(v) => rosc::OscType::String(v.clone()),
        OscArg::Blob(v) => rosc::OscType::Blob(v.clone()),
        OscArg::Long(v) => rosc::OscType::Long(*v),
        OscArg::Double(v) => rosc::OscType::Double(*v),
        OscArg::Char(v) => rosc::OscType::Char(*v),
        OscArg::Bool(v) => rosc::OscType::Bool(*v),
        OscArg::Other(v) => return Err(SinkError::Unencodable(v.clone())),
        OscArg::Nil | OscArg::Impulse => {
            // OSC 1.1 only: not representable in the 1.0 encoder we ship.
            return Err(SinkError::Unencodable(
                "argomento OSC 1.1 (nil/impulse)".to_string(),
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_to_a_real_udp_socket() {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .unwrap();
        let addr = receiver.local_addr().unwrap();

        let mut sink = UdpSink::open("127.0.0.1", addr.port()).unwrap();
        sink.send("/mixer/1", &[OscArg::Float(0.25)]).unwrap();

        let mut buf = [0u8; 512];
        let (len, _) = receiver.recv_from(&mut buf).unwrap();
        let (_, packet) = rosc::decoder::decode_udp(&buf[..len]).unwrap();
        match packet {
            rosc::OscPacket::Message(message) => {
                assert_eq!(message.addr, "/mixer/1");
                assert_eq!(message.args, vec![rosc::OscType::Float(0.25)]);
            }
            _ => panic!("atteso un messaggio, non un bundle"),
        }
        assert_eq!(sink.sent(), 1);
    }

    #[test]
    fn nil_argument_is_rejected_not_silently_dropped() {
        let sink = UdpSink::open("127.0.0.1", 12345);
        // Opening may fail only if the address cannot be resolved.
        if let Ok(mut sink) = sink {
            let err = sink.send("/x", &[OscArg::Nil]).unwrap_err();
            assert!(matches!(err, SinkError::Unencodable(_)));
        }
    }
}
