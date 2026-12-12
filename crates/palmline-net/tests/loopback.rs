// SPDX-License-Identifier: GPL-3.0-or-later
//! A host and two players in one process, over real UDP on 127.0.0.1.

use std::time::{Duration, Instant};

use palmline_net::session::{Client, Host, HostConfig, Identity, JoinConfig, STALE_WINDOW, SessionEvent};
use palmline_net::wire::{Anim, BodyPart, Character, ClaimDenied, Hit, Motion, Shot, PlayerId, PlayerState, RejectReason, SessionRules, VehicleId, VehicleState, WorldState};

const GAME: [u8; 32] = [0xAB; 32];

fn identity(nickname: &str) -> Identity {
    Identity {
        nickname: nickname.to_owned(),
        character: Character::Jason,
        palmline_version: "0.1.0".to_owned(),
        game_blake3: GAME,
        mods: vec!["hello".to_owned()],
    }
}

fn host(password: Option<&str>, max_players: usize) -> Host {
    host_with(password, max_players, SessionRules::default())
}

fn host_with(password: Option<&str>, max_players: usize, rules: SessionRules) -> Host {
    Host::start(HostConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        max_players,
        rules,
        identity: identity("Host"),
        password: password.map(str::to_owned),
        session_name: "test".to_owned(),
        discovery: None,
    })
    .expect("host starts")
}

fn join(host: &Host, identity: Identity, password: Option<&str>) -> Client {
    Client::join(JoinConfig { host: host.local_addr(), identity, password: password.map(str::to_owned) }).expect("join starts")
}

/// Runs everyone's update every 5 ms until `done` says so or 5 s pass:
/// the events of the host and of each client.
struct Net {
    host: Host,
    clients: Vec<Client>,
    host_events: Vec<SessionEvent>,
    client_events: Vec<Vec<SessionEvent>>,
    last: Instant,
}

impl Net {
    fn new(host: Host, clients: Vec<Client>) -> Net {
        let n = clients.len();
        Net { host, clients, host_events: Vec::new(), client_events: vec![Vec::new(); n], last: Instant::now() }
    }

    fn step(&mut self) {
        let now = Instant::now();
        let dt = now - self.last;
        self.last = now;
        self.host_events.extend(self.host.update(dt));
        for (client, events) in self.clients.iter_mut().zip(&mut self.client_events) {
            events.extend(client.update(dt));
        }
    }

    fn run_until(&mut self, what: &str, mut done: impl FnMut(&Net) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}: host {:?}, clients {:?}", self.host_events, self.client_events);
            std::thread::sleep(Duration::from_millis(5));
            self.step();
        }
    }

    fn joined(&self, i: usize) -> bool {
        self.client_events[i].iter().any(|e| matches!(e, SessionEvent::Joined { .. }))
    }
}

fn walking(x: f32) -> PlayerState {
    PlayerState {
        player: PlayerId(9),
        seq: 1,
        time_ms: 1000,
        position: [x, 2.0, 3.0],
        velocity: [1.5, 0.0, 0.0],
        heading: 0.5,
        anim: Anim { motion: Motion::Walk, move_blend: 1.0, aiming: false, crouching: false, weapon: 0 },
        vehicle: None,
    }
}

fn car() -> VehicleState {
    VehicleState {
        owner: PlayerId(9),
        vehicle: VehicleId(4),
        seq: 1,
        time_ms: 1000,
        model: 0xC0FFEE,
        position: [10.0, 20.0, 5.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        velocity: [20.0, 0.0, 0.0],
        angular_velocity: [0.0; 3],
        steer: 0.0,
        throttle: 1.0,
        brake: 0.0,
        engine_on: true,
        lights_on: true,
        siren_on: false,
        horn: false,
        colours: [1, 2],
    }
}

#[test]
fn two_players_join_see_each_other_and_get_the_world() {
    let host = host(None, 4);
    let a = join(&host, identity("Alice"), None);
    let b = join(&host, Identity { character: Character::Lucia, ..identity("Bob") }, None);
    let mut net = Net::new(host, vec![a, b]);
    net.run_until("both joined", |n| n.joined(0) && n.joined(1));

    let ids: Vec<PlayerId> = net.clients.iter().map(|c| c.player_id().unwrap()).collect();
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|id| id.0 >= 1));
    assert_eq!(net.host.players().len(), 3);
    // The second sees the first in its Welcome; the first is told of the second.
    let (first, second) = if ids[0].0 < ids[1].0 { (0, 1) } else { (1, 0) };
    net.run_until("the join announced", |n| {
        n.client_events[first].iter().any(|e| matches!(e, SessionEvent::PlayerJoined(p) if p.id == ids[second]))
    });

    // Alice walks: the host and Bob see her, stamped with her id whatever she sent.
    net.clients[0].send_player(walking(1.0));
    net.run_until("Alice's state at Bob", |n| {
        n.client_events[1].iter().any(|e| matches!(e, SessionEvent::Player(p) if p.player == ids[0] && p.position[0] == 1.0))
    });
    assert!(net.host_events.iter().any(|e| matches!(e, SessionEvent::Player(p) if p.player == ids[0])));
    assert!(!net.client_events[0].iter().any(|e| matches!(e, SessionEvent::Player(_))), "no echo to the sender");

    // Bob drives: the owner is Bob.
    net.clients[1].send_vehicle(car());
    net.run_until("Bob's car at Alice", |n| {
        n.client_events[0].iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == ids[1] && v.vehicle == VehicleId(4)))
    });

    // The host walks and sets the clock and weather.
    net.host.send_player(walking(7.0));
    net.host.send_world(WorldState { seq: 1, time_ms: 0, hour: 21, minute: 30, second: 0, clock_paused: false, weather: 5, next_weather: 6, transition: 0.25 });
    net.run_until("host state and world at both", |n| {
        n.client_events.iter().all(|events| {
            events.iter().any(|e| matches!(e, SessionEvent::World(w) if w.hour == 21))
                && events.iter().any(|e| matches!(e, SessionEvent::Player(p) if p.player == PlayerId(0)))
        })
    });

    // Bob leaves: Alice and the host hear of it.
    net.clients[1].disconnect();
    net.run_until("Bob's leaving", |n| {
        n.client_events[0].iter().any(|e| matches!(e, SessionEvent::PlayerLeft(id) if *id == ids[1]))
            && n.host_events.iter().any(|e| matches!(e, SessionEvent::PlayerLeft(id) if *id == ids[1]))
    });
    assert_eq!(net.host.players().len(), 2);
}

#[test]
fn a_password_session_takes_the_right_password_only() {
    let host = host(Some("correct horse battery staple"), 4);
    let good = join(&host, identity("Alice"), Some("correct horse battery staple"));
    let mut net = Net::new(host, vec![good]);
    net.run_until("joined with the password", |n| n.joined(0));

    let wrong = join(&net.host, identity("Mallory"), Some("guess"));
    net.clients.push(wrong);
    net.client_events.push(Vec::new());
    // A wrong password gets no answer at all; give it a moment, then stop.
    let end = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
        net.step();
    }
    assert!(!net.joined(1));
    assert_eq!(net.host.players().len(), 2);
}

#[test]
fn another_game_build_or_a_taken_nickname_is_rejected_with_the_reason() {
    let host = host(None, 4);
    let other_game = join(&host, Identity { game_blake3: [0; 32], ..identity("Alice") }, None);
    let same_name = join(&host, identity("host"), None);
    let mut net = Net::new(host, vec![other_game, same_name]);
    let rejected = |events: &[SessionEvent], reason: RejectReason| {
        events.iter().any(|e| matches!(e, SessionEvent::Rejected(r) if r.reason == reason))
    };
    net.run_until("both rejected", |n| {
        rejected(&n.client_events[0], RejectReason::GameMismatch) && rejected(&n.client_events[1], RejectReason::NicknameTaken)
    });
    assert!(net.clients.iter().all(Client::is_closed));
    assert_eq!(net.host.players().len(), 1);
}

#[test]
fn a_full_session_turns_the_next_player_away() {
    let host = host(None, 2);
    let a = join(&host, identity("Alice"), None);
    let mut net = Net::new(host, vec![a]);
    net.run_until("Alice joined", |n| n.joined(0));
    let b = join(&net.host, identity("Bob"), None);
    net.clients.push(b);
    net.client_events.push(Vec::new());
    // netcode itself refuses beyond max_players - 1 connections: no answer,
    // then Bob gives up; or the host's own check says Full.
    let end = Instant::now() + Duration::from_secs(12);
    while !net.clients[1].is_closed() {
        assert!(Instant::now() < end, "Bob neither joined nor gave up: {:?}", net.client_events[1]);
        std::thread::sleep(Duration::from_millis(10));
        net.step();
    }
    assert!(!net.joined(1));
}

#[test]
fn a_player_over_the_message_rate_is_dropped() {
    let host = host(None, 4);
    let a = join(&host, identity("Alice"), None);
    let mut net = Net::new(host, vec![a]);
    net.run_until("Alice joined", |n| n.joined(0));
    // 300 transforms at once: more than MAX_STATE_PER_SEC.
    for i in 0..300 {
        net.clients[0].send_player(PlayerState { seq: i, ..walking(0.0) });
    }
    net.run_until("Alice dropped", |n| n.host_events.iter().any(|e| matches!(e, SessionEvent::Dropped { .. })));
    net.run_until("Alice told", |n| n.clients[0].is_closed());
    assert!(net.client_events[0].iter().any(|e| matches!(e, SessionEvent::Rejected(r) if r.reason == RejectReason::Misbehaved)
        || matches!(e, SessionEvent::Disconnected(_))));
}

#[test]
fn a_vehicle_changes_hands_once_and_its_old_identity_falls_silent() {
    let host = host(None, 4);
    let a = join(&host, identity("Alice"), None);
    let b = join(&host, identity("Bob"), None);
    let mut net = Net::new(host, vec![a, b]);
    net.run_until("both joined", |n| n.joined(0) && n.joined(1));
    let alice = net.clients[0].player_id().unwrap();
    let bob = net.clients[1].player_id().unwrap();

    // Bob drives his car 4; the host knows it once its state came in.
    net.clients[1].send_vehicle(car());
    net.run_until("Bob's car at the host", |n| {
        n.host_events.iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == bob && v.vehicle == VehicleId(4)))
    });

    // Alice asks for it, but the host takes it first: the host's claim is
    // ruled at once, Alice's comes later and finds it gone.
    assert!(net.clients[0].claim_vehicle(bob, VehicleId(4), VehicleId(1)));
    assert_eq!(net.host.claim_vehicle(bob, VehicleId(4), VehicleId(1)), Ok(()));
    assert_eq!(net.host.claim_vehicle(bob, VehicleId(4), VehicleId(2)), Err(ClaimDenied::Unknown), "only once");
    let moved = SessionEvent::VehicleTransferred { from: (bob, VehicleId(4)), to: (PlayerId(0), VehicleId(1)) };
    net.run_until("everyone told, Alice refused", |n| {
        n.host_events.contains(&moved)
            && n.client_events.iter().all(|events| events.contains(&moved))
            && n.client_events[0].iter().any(|e| {
                matches!(e, SessionEvent::VehicleClaimDenied { owner, vehicle: VehicleId(4), reason: ClaimDenied::Unknown } if *owner == bob)
            })
    });

    // Bob's sends under the old id go nowhere; the host's under the new one do.
    for events in &mut net.client_events {
        events.clear();
    }
    net.clients[1].send_vehicle(VehicleState { seq: 2, ..car() });
    net.host.send_vehicle(VehicleState { vehicle: VehicleId(1), seq: 3, ..car() });
    net.run_until("the host's car at Alice", |n| {
        n.client_events[0].iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == PlayerId(0) && v.vehicle == VehicleId(1)))
    });
    assert!(!net.client_events[0].iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == bob)), "the old identity is silent");

    // Rules: no claiming your own, an unknown or a gone vehicle, nor a new
    // id in use.
    assert!(!net.clients[1].claim_vehicle(bob, VehicleId(4), VehicleId(5)), "own id");
    assert_eq!(net.host.claim_vehicle(PlayerId(0), VehicleId(1), VehicleId(9)), Err(ClaimDenied::Own));
    net.clients[1].send_vehicle(VehicleState { vehicle: VehicleId(6), ..car() });
    net.run_until("Bob's car 6 at the host", |n| {
        n.host_events.iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == bob && v.vehicle == VehicleId(6)))
    });
    assert_eq!(net.host.claim_vehicle(bob, VehicleId(6), VehicleId(1)), Err(ClaimDenied::IdTaken));
    assert!(net.clients[0].claim_vehicle(bob, VehicleId(99), VehicleId(1)));
    net.run_until("an unknown vehicle refused", |n| {
        n.client_events[0].iter().any(|e| matches!(e, SessionEvent::VehicleClaimDenied { vehicle: VehicleId(99), reason: ClaimDenied::Unknown, .. }))
    });

    // Alice takes the host's car: the host's own sends under the old id stop.
    assert!(net.clients[0].claim_vehicle(PlayerId(0), VehicleId(1), VehicleId(2)));
    let taken = SessionEvent::VehicleTransferred { from: (PlayerId(0), VehicleId(1)), to: (alice, VehicleId(2)) };
    net.run_until("Alice has the host's car", |n| n.host_events.contains(&taken) && n.client_events[1].contains(&taken));
    for events in &mut net.client_events {
        events.clear();
    }
    net.host.send_vehicle(VehicleState { vehicle: VehicleId(1), seq: 4, ..car() });
    net.clients[0].send_vehicle(VehicleState { vehicle: VehicleId(2), seq: 5, ..car() });
    net.run_until("Alice's car 2 at Bob", |n| {
        n.client_events[1].iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == alice && v.vehicle == VehicleId(2)))
    });
    assert!(!net.client_events[1].iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == PlayerId(0))));

    // Letting go of a given-away id tells nobody; the id is free again.
    net.host.vehicle_gone(VehicleId(1));
    net.clients[1].vehicle_gone(VehicleId(4));
    // The old identity stays silenced for the stale window.
    let end = Instant::now() + STALE_WINDOW + Duration::from_millis(100);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
        net.step();
    }
    net.host.send_vehicle(VehicleState { vehicle: VehicleId(1), seq: 6, model: 7, ..car() });
    net.run_until("the host's new car 1 at Alice", |n| {
        n.client_events[0].iter().any(|e| matches!(e, SessionEvent::Vehicle(v) if v.owner == PlayerId(0) && v.model == 7))
    });
    assert!(!net.client_events.iter().flatten().any(|e| matches!(e, SessionEvent::VehicleGone { .. })));
}

#[test]
fn hits_reach_their_target_alone_and_only_within_the_rules() {
    let host = host_with(None, 4, SessionRules { trainer_allowed: false, pvp: true });
    let a = join(&host, identity("Alice"), None);
    let b = join(&host, identity("Bob"), None);
    let mut net = Net::new(host, vec![a, b]);
    net.run_until("both joined", |n| n.joined(0) && n.joined(1));
    let alice = net.clients[0].player_id().unwrap();
    let bob = net.clients[1].player_id().unwrap();

    // Everyone's place, so the host knows the range.
    net.clients[0].send_player(walking(0.0));
    net.clients[1].send_player(walking(30.0));
    net.host.send_player(walking(60.0));
    net.run_until("both places at the host", |n| {
        [alice, bob].iter().all(|id| n.host_events.iter().any(|e| matches!(e, SessionEvent::Player(p) if p.player == *id)))
    });

    // Alice shoots at Bob: Bob and the host see the shot; the hit goes to Bob alone.
    net.clients[0].send_shot(Shot { shooter: PlayerId(9), seq: 1, time_ms: 0, weapon: 0xABCD, from: [0.0, 2.0, 4.0], to: [30.0, 2.0, 4.0] });
    assert!(net.clients[0].hit(bob, 0xABCD, 40, BodyPart::Head));
    let at_bob = Hit { shooter: alice, target: bob, weapon: 0xABCD, damage: 40, part: BodyPart::Head };
    net.run_until("the hit at Bob, the shot at the host", |n| {
        n.client_events[1].contains(&SessionEvent::Hit(at_bob))
            && n.host_events.iter().any(|e| matches!(e, SessionEvent::Shot(s) if s.shooter == alice))
    });
    assert!(!net.host_events.iter().any(|e| matches!(e, SessionEvent::Hit(_))), "the host is not the target");

    // Bob reports his health and his death; everyone hears it.
    net.clients[1].send_vitals(0, 0);
    net.clients[1].died(Some(alice), 0xABCD);
    let died = SessionEvent::Died { player: bob, killer: Some(alice), weapon: 0xABCD };
    net.run_until("Bob's death at Alice and the host", |n| n.client_events[0].contains(&died) && n.host_events.contains(&died));
    assert!(net.client_events[0].contains(&SessionEvent::Vitals { player: bob, health: 0, armour: 0 }));

    // The host hits Alice; Alice hits the host (an event at the host).
    assert!(net.host.hit(alice, 1, 5, BodyPart::Limb));
    assert!(net.clients[0].hit(PlayerId(0), 1, 7, BodyPart::Body));
    net.run_until("the host's hit at Alice, hers at the host", |n| {
        n.client_events[0].iter().any(|e| matches!(e, SessionEvent::Hit(h) if h.shooter == PlayerId(0) && h.damage == 5))
            && n.host_events.iter().any(|e| matches!(e, SessionEvent::Hit(h) if h.shooter == alice && h.damage == 7))
    });

    // Out of range: Bob walks 3 km away; the host forwards no hit to him.
    net.clients[1].send_player(walking(3_000.0));
    net.run_until("Bob far away", |n| {
        n.host_events.iter().any(|e| matches!(e, SessionEvent::Player(p) if p.player == bob && p.position[0] == 3_000.0))
    });
    assert!(!net.host.hit(bob, 1, 5, BodyPart::Body), "out of range");
    assert!(!net.host.hit(PlayerId(0), 1, 5, BodyPart::Body), "not oneself");
    assert!(!net.host.hit(PlayerId(7), 1, 5, BodyPart::Body), "nobody there");
}

#[test]
fn without_pvp_nobody_is_hurt() {
    let host = host(None, 4);
    let a = join(&host, identity("Alice"), None);
    let mut net = Net::new(host, vec![a]);
    net.run_until("Alice joined", |n| n.joined(0));
    assert!(!net.clients[0].hit(PlayerId(0), 1, 5, BodyPart::Body), "the client knows the rules");
    let alice = net.clients[0].player_id().unwrap();
    assert!(!net.host.hit(alice, 1, 5, BodyPart::Body));
}
