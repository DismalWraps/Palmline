// SPDX-License-Identifier: GPL-3.0-or-later
//! Hub sessions in one process over 127.0.0.1: a small stand-in hub (no
//! ticket signatures: the ticket is the seat number) runs `Host::start_hub`
//! and routes the frames; players join with `Client::join_hub`.

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use palmline_net::hub::{self, Bundle, Frame, HubIdentity, HubRole, LobbyType, rebind_mac};
use palmline_net::wire::{Anim, Character, PlayerId, PlayerState, RejectReason, SessionRules, WorldState};
use palmline_net::{Client, Host, HubHostConfig, HubJoinConfig, Identity, SessionEvent};

const MASTER: [u8; 32] = [0x5A; 32];
const SESSION: u64 = 42;
const REBIND_KEY: [u8; 32] = [1; 32];

struct MiniHub {
    socket: UdpSocket,
    host: Host,
    seats: HashMap<SocketAddr, u16>,
    addrs: HashMap<u16, SocketAddr>,
    counters: HashMap<u16, u64>,
    last: Instant,
}

impl MiniHub {
    fn new() -> MiniHub {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let host = Host::start_hub(HubHostConfig {
            session: SESSION,
            netcode_key: hub::session_netcode_key(&MASTER, SESSION),
            max_players: 16,
            rules: SessionRules { trainer_allowed: false, pvp: true },
        })
        .unwrap();
        MiniHub { socket, host, seats: HashMap::new(), addrs: HashMap::new(), counters: HashMap::new(), last: Instant::now() }
    }

    fn addr(&self) -> SocketAddr {
        self.socket.local_addr().unwrap()
    }

    fn send(&self, to: SocketAddr, f: &Frame<'_>) {
        let _ = self.socket.send_to(&f.encode(), to);
    }

    fn step(&mut self) -> Vec<SessionEvent> {
        let mut buf = [0u8; 2048];
        loop {
            let (len, from) = match self.socket.recv_from(&mut buf) {
                Ok(r) => r,
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
                Err(_) => break,
            };
            match Frame::decode(&buf[..len]) {
                Ok(Frame::Bind { ticket, .. }) => {
                    let peer = u16::from_le_bytes([ticket[0], ticket[1]]);
                    self.seats.insert(from, peer);
                    self.addrs.insert(peer, from);
                    self.send(from, &Frame::BindOk { peer, rebind_key: REBIND_KEY, keepalive_ms: 250 });
                }
                Ok(Frame::Data(p)) => {
                    if let Some(peer) = self.seats.get(&from) {
                        self.host.hub_deliver(*peer, p);
                    }
                }
                Ok(Frame::Rebind { session, peer, counter, mac }) => {
                    let last = self.counters.entry(peer).or_insert(0);
                    if session == SESSION && counter > *last && hub::mac_eq(&mac, &rebind_mac(&REBIND_KEY, session, peer, counter)) {
                        *last = counter;
                        if let Some(old) = self.addrs.insert(peer, from) {
                            self.seats.remove(&old);
                        }
                        self.seats.insert(from, peer);
                    }
                }
                _ => {}
            }
        }
        let now = Instant::now();
        let events = self.host.update(now - self.last);
        self.last = now;
        for (peer, bytes) in self.host.hub_outgoing() {
            if let Some(to) = self.addrs.get(&peer) {
                self.send(*to, &Frame::Data(&bytes));
            }
        }
        events
    }
}

fn bundle(hub: SocketAddr, peer: u16, name: &str, token_name: &str, role: HubRole) -> Bundle {
    let identity = HubIdentity {
        account: 9000 + u64::from(peer),
        session: SESSION,
        lobby: LobbyType::Friends,
        role,
        avatar: 0,
        name: token_name.into(),
        crew_tag: "PLM".into(),
    };
    let now = hub::unix_now();
    let key = hub::session_netcode_key(&MASTER, SESSION);
    Bundle {
        role,
        lobby: LobbyType::Friends,
        mods_allowed: false,
        hub: hub.to_string(),
        session: SESSION,
        peer,
        expires: now + 600,
        name: name.into(),
        crew_tag: "PLM".into(),
        ticket: peer.to_le_bytes().to_vec(),
        connect_token: hub::connect_token(&key, peer, &identity, Duration::from_secs(now), 600).unwrap(),
    }
}

fn join(b: Bundle) -> Client {
    let identity = Identity {
        nickname: "ignored".into(),
        character: Character::Lucia,
        palmline_version: "0.1.0".into(),
        game_blake3: [3; 32],
        mods: Vec::new(),
    };
    Client::join_hub(HubJoinConfig { bundle: b, identity }).unwrap()
}

fn state(x: f32) -> PlayerState {
    PlayerState {
        player: PlayerId(0),
        seq: 1,
        time_ms: 1,
        position: [x, 0.0, 30.0],
        velocity: [0.0; 3],
        heading: 0.0,
        anim: Anim::default(),
        vehicle: None,
    }
}

struct Net {
    hub: MiniHub,
    clients: Vec<Client>,
    events: Vec<Vec<SessionEvent>>,
    hub_events: Vec<SessionEvent>,
    last: Instant,
}

impl Net {
    fn step(&mut self) {
        let now = Instant::now();
        let dt = now - self.last;
        self.last = now;
        self.hub_events.extend(self.hub.step());
        for (c, e) in self.clients.iter_mut().zip(&mut self.events) {
            e.extend(c.update(dt));
        }
        std::thread::sleep(Duration::from_millis(3));
    }

    fn until(&mut self, what: &str, done: impl Fn(&Net) -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while !done(self) {
            assert!(Instant::now() < end, "timed out: {what}: {:?} / {:?}", self.events, self.hub_events);
            self.step();
        }
    }
}

fn net(clients: Vec<Client>, hub: MiniHub) -> Net {
    let n = clients.len();
    Net { hub, clients, events: vec![Vec::new(); n], hub_events: Vec::new(), last: Instant::now() }
}

fn joined(e: &[SessionEvent]) -> bool {
    e.iter().any(|e| matches!(e, SessionEvent::Joined { .. }))
}

#[test]
fn players_join_through_a_hub_see_each_other_and_the_leads_world() {
    let hub = MiniHub::new();
    let addr = hub.addr();
    let lead = join(bundle(addr, 0, "Alice", "Alice", HubRole::Lead));
    let member = join(bundle(addr, 1, "Bob", "Bob", HubRole::Member));
    assert!(lead.is_lead() && !member.is_lead());
    let mut n = net(vec![lead, member], hub);
    n.until("both joined", |n| joined(&n.events[0]) && joined(&n.events[1]));
    // Names, accounts and crew tags come from the tickets.
    let infos: Vec<_> = n.hub.host.players();
    assert_eq!(infos.len(), 2);
    assert!(infos.iter().any(|p| p.nickname == "Alice" && p.account == 9000 && p.crew_tag == "PLM" && p.tag() == "[PLM] Alice"));
    // The session logic knows only virtual addresses.
    let addrs = n.hub.host.client_addrs();
    assert_eq!(addrs.len(), 2);
    assert!(addrs.iter().all(|a| hub::is_virtual(*a)), "{addrs:?}");
    for _ in 0..40 {
        n.clients[0].send_player(state(1.0));
        n.clients[1].send_player(state(2.0));
        n.clients[0].send_world(WorldState {
            seq: 1,
            time_ms: 1,
            hour: 7,
            minute: 30,
            second: 0,
            clock_paused: false,
            weather: 1,
            next_weather: 2,
            transition: 0.5,
        });
        n.clients[1].send_world(WorldState { seq: 1, time_ms: 1, hour: 23, minute: 0, second: 0, clock_paused: false, weather: 9, next_weather: 9, transition: 0.0 });
        n.step();
    }
    let got_player = |e: &[SessionEvent], x: f32| e.iter().any(|e| matches!(e, SessionEvent::Player(s) if s.position[0] == x));
    assert!(got_player(&n.events[0], 2.0) && got_player(&n.events[1], 1.0));
    let worlds: Vec<u8> = n.events[1].iter().filter_map(|e| if let SessionEvent::World(w) = e { Some(w.hour) } else { None }).collect();
    assert!(!worlds.is_empty() && worlds.iter().all(|h| *h == 7), "only the lead's world: {worlds:?}");
    assert!(!n.events[0].iter().any(|e| matches!(e, SessionEvent::World(_))), "a member sends no world");
}

#[test]
fn a_name_that_is_not_the_tickets_is_refused() {
    let hub = MiniHub::new();
    let addr = hub.addr();
    let c = join(bundle(addr, 0, "Mallory", "Alice", HubRole::Lead));
    let mut n = net(vec![c], hub);
    n.until("refused", |n| n.events[0].iter().any(|e| matches!(e, SessionEvent::Rejected(r) if r.reason == RejectReason::Identity)));
}

#[test]
fn a_new_address_is_taken_over_by_rebind() {
    let hub = MiniHub::new();
    let addr = hub.addr();
    let a = join(bundle(addr, 0, "Alice", "Alice", HubRole::Lead));
    let b = join(bundle(addr, 1, "Bob", "Bob", HubRole::Member));
    let mut n = net(vec![a, b], hub);
    n.until("both joined", |n| joined(&n.events[0]) && joined(&n.events[1]));
    let before = n.clients[1].hub_local_addr().unwrap();
    n.clients[1].hub_move_socket().unwrap();
    assert_ne!(n.clients[1].hub_local_addr().unwrap(), before);
    n.events[0].clear();
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !n.events[0].iter().any(|e| matches!(e, SessionEvent::Player(s) if s.position[0] == 5.0)) {
        n.clients[1].send_player(state(5.0));
        n.step();
    }
    assert!(n.events[0].iter().any(|e| matches!(e, SessionEvent::Player(s) if s.position[0] == 5.0)), "states flow again after the move");
    assert!(!n.clients[1].is_closed());
}
