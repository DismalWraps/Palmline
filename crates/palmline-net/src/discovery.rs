// SPDX-License-Identifier: GPL-3.0-or-later
//! LAN discovery: a joining player asks the local network who hosts, a
//! host that opted in answers.
//!
//! - The query is a UDP broadcast (or a datagram to given addresses) on the
//!   discovery port, [`QUERY_BYTES`] long; the answer is never longer than
//!   the query, so the responder cannot be used to amplify traffic.
//! - The responder answers only senders on the local network (private,
//!   link-local, loopback and the 100.64.0.0/10 range VPNs such as
//!   Tailscale use), at most [`MAX_ANSWERS_PER_SEC`] answers a second.
//! - The answer names the session's port, player count, whether it has a
//!   password and its name; nothing else about the host.

use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::wire::PROTOCOL_VERSION;

/// The default UDP port of LAN discovery.
pub const DISCOVERY_PORT: u16 = 27651;
/// The size of a query: padded so no answer is larger.
pub const QUERY_BYTES: usize = 48;
/// The most answers a responder gives per second.
pub const MAX_ANSWERS_PER_SEC: u32 = 20;
/// The longest session name in an answer (bytes).
pub const MAX_NAME_BYTES: usize = 32;

const QUERY_MAGIC: [u8; 4] = *b"PLMQ";
const ANSWER_MAGIC: [u8; 4] = *b"PLMA";

/// What a host says about its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    /// The session's UDP port.
    pub port: u16,
    pub players: u8,
    pub max_players: u8,
    pub password: bool,
    pub name: String,
}

/// A session found on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The address to join: the answering host and its session port.
    pub addr: SocketAddr,
    /// The host's protocol version (another one cannot be joined).
    pub protocol: u16,
    pub players: u8,
    pub max_players: u8,
    pub password: bool,
    pub name: String,
}

/// Whether an address is on the local network.
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || v4.is_loopback() || v4.is_link_local() || (o[0] == 100 && (64..128).contains(&o[1]))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            v6.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

fn query(nonce: u32) -> [u8; QUERY_BYTES] {
    let mut q = [0u8; QUERY_BYTES];
    q[..4].copy_from_slice(&QUERY_MAGIC);
    q[4..6].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    q[6..10].copy_from_slice(&nonce.to_le_bytes());
    q
}

fn answer(nonce: u32, a: &Announce) -> Vec<u8> {
    let mut out = Vec::with_capacity(QUERY_BYTES);
    out.extend_from_slice(&ANSWER_MAGIC);
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out.extend_from_slice(&nonce.to_le_bytes());
    out.extend_from_slice(&a.port.to_le_bytes());
    out.push(a.players);
    out.push(a.max_players);
    out.push(u8::from(a.password));
    let mut end = a.name.len().min(MAX_NAME_BYTES);
    while !a.name.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8);
    out.extend_from_slice(&a.name.as_bytes()[..end]);
    debug_assert!(out.len() <= QUERY_BYTES);
    out
}

fn read_answer(data: &[u8], nonce: u32, from: SocketAddr) -> Option<Found> {
    if data.len() < 16 || data.len() > QUERY_BYTES || data[..4] != ANSWER_MAGIC {
        return None;
    }
    let protocol = u16::from_le_bytes([data[4], data[5]]);
    if u32::from_le_bytes(data[6..10].try_into().ok()?) != nonce {
        return None;
    }
    let port = u16::from_le_bytes([data[10], data[11]]);
    let (players, max_players, password, len) = (data[12], data[13], data[14], data[15] as usize);
    if port == 0 || password > 1 || len > MAX_NAME_BYTES || data.len() != 16 + len {
        return None;
    }
    let name = std::str::from_utf8(&data[16..]).ok()?;
    if name.chars().any(char::is_control) {
        return None;
    }
    Some(Found { addr: SocketAddr::new(from.ip(), port), protocol, players, max_players, password: password == 1, name: name.to_owned() })
}

/// The host's side: answers queries on the discovery port.
pub struct LanResponder {
    socket: UdpSocket,
    window: Instant,
    answered: u32,
}

impl LanResponder {
    /// Listens on `bind`, e.g. `0.0.0.0:27651`.
    pub fn bind(bind: SocketAddr) -> io::Result<LanResponder> {
        let socket = UdpSocket::bind(bind)?;
        socket.set_nonblocking(true)?;
        Ok(LanResponder { socket, window: Instant::now(), answered: 0 })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Answers the queries waiting. Call it every frame or so.
    pub fn poll(&mut self, announce: &Announce) {
        let mut buf = [0u8; 64];
        loop {
            let (len, from) = match self.socket.recv_from(&mut buf) {
                Ok(r) => r,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                // Windows reports an earlier send's ICMP "port unreachable" here.
                Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                Err(_) => break,
            };
            if len != QUERY_BYTES || buf[..4] != QUERY_MAGIC || !is_local(from.ip()) {
                continue;
            }
            if self.window.elapsed() >= Duration::from_secs(1) {
                self.window = Instant::now();
                self.answered = 0;
            }
            if self.answered >= MAX_ANSWERS_PER_SEC {
                continue;
            }
            self.answered += 1;
            let nonce = u32::from_le_bytes(buf[6..10].try_into().expect("4 bytes"));
            let _ = self.socket.send_to(&answer(nonce, announce), from);
        }
    }
}

/// The joining side: asks `targets` (normally the broadcast address
/// `255.255.255.255:27651`, see [`broadcast_target`]) and collects answers
/// for `wait`. Each session is listed once.
pub fn discover(targets: &[SocketAddr], wait: Duration) -> io::Result<Vec<Found>> {
    let socket = UdpSocket::bind("0.0.0.0:0")?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(20)))?;
    let nonce = u32::from_le_bytes(renet_netcode::generate_random_bytes::<4>());
    let q = query(nonce);
    for target in targets {
        socket.send_to(&q, target)?;
    }
    let mut found: Vec<Found> = Vec::new();
    let end = Instant::now() + wait;
    let mut buf = [0u8; 64];
    while Instant::now() < end {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                if let Some(f) = read_answer(&buf[..len], nonce, from)
                    && !found.iter().any(|x| x.addr == f.addr)
                {
                    found.push(f);
                }
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::ConnectionReset) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

/// The broadcast address on the discovery port.
pub fn broadcast_target(port: u16) -> SocketAddr {
    SocketAddr::from(([255, 255, 255, 255], port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announce() -> Announce {
        Announce { port: 27650, players: 2, max_players: 8, password: true, name: "Vice Beach".into() }
    }

    #[test]
    fn an_answer_is_never_longer_than_the_query() {
        let long = Announce { name: "ü".repeat(40), ..announce() };
        assert!(answer(1, &long).len() <= QUERY_BYTES);
        let found = read_answer(&answer(1, &long), 1, "192.168.1.5:9".parse().unwrap()).unwrap();
        assert_eq!(found.name.len(), 32);
    }

    #[test]
    fn answers_are_read_back_and_checked() {
        let from: SocketAddr = "192.168.1.5:27651".parse().unwrap();
        let found = read_answer(&answer(7, &announce()), 7, from).unwrap();
        assert_eq!(found.addr, "192.168.1.5:27650".parse::<SocketAddr>().unwrap());
        assert_eq!((found.players, found.max_players, found.password, found.name.as_str()), (2, 8, true, "Vice Beach"));
        assert!(read_answer(&answer(7, &announce()), 8, from).is_none(), "another nonce");
        let mut bad = answer(7, &announce());
        bad.push(0);
        assert!(read_answer(&bad, 7, from).is_none(), "trailing byte");
    }

    #[test]
    fn only_local_senders_count() {
        for ip in ["10.0.0.1", "172.16.5.4", "192.168.0.10", "127.0.0.1", "169.254.1.1", "100.100.1.1", "::1", "fd00::1", "fe80::1"] {
            assert!(is_local(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "100.128.0.1", "2001:db8::1", "1.1.1.1"] {
            assert!(!is_local(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_responder_answers_a_query_on_loopback() {
        let mut responder = LanResponder::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let target = responder.local_addr().unwrap();
        let handle = std::thread::spawn(move || discover(&[target], Duration::from_millis(600)));
        let end = Instant::now() + Duration::from_millis(600);
        while Instant::now() < end {
            responder.poll(&announce());
            std::thread::sleep(Duration::from_millis(5));
        }
        let found = handle.join().unwrap().unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].addr, SocketAddr::from(([127, 0, 0, 1], 27650)));
        assert_eq!(found[0].protocol, PROTOCOL_VERSION);
    }
}
