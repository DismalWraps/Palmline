# Multiplayer: the network crate `palmline-net`

Status: **roadmap phase 1 (groundwork): the transport and the game side
up to the puppets.** The crate `crates/palmline-net` opens sessions, joins
them, carries player, vehicle, clock and weather state between players, and
buffers it for smooth display. The game side (`apps/palmline/src/mp`, see
[the game side](#the-game-side-phase-1)) reads the local player, sends it,
applies the host's clock and weather, and logs the other players; **it shows
no puppet yet**, because no ped-creation command of the game is confirmed.
Its probe (`PALMLINE_MP_PROBE`) and one-PC test (`PALMLINE_MP_GHOST`) are
there to confirm one. Open in phase 1: the confirmed puppet, the F2 and
launcher MP pages.

## Where this stands on the roadmap

| Phase | Goal | Network side | Here |
|---|---|---|---|
| 0 Research | what the game allows | none | open (in-game probes) |
| **1 Groundwork** | two players see each other walk | sessions, handshake, player state, clock/weather, interpolation | **transport done**; game side done but the puppet (ped creation unconfirmed) |
| 2 Driving | ... and drive | vehicle state, owner transfer | **network side done** (vehicle messages, ownership transfer); game side open |
| 3 Interaction | weapons, damage | shots, hits, vitals, deaths | **network side done**; game side open |
| 4 Shared world | one world for all | host-owned population, NAT help (UPnP, rendezvous) | UPnP done (opt-in, `PALMLINE_MP_UPNP`); the rest open |
| 5 Online-like | modes, persistence | lobby, more players | open |

## Model

- **Every player runs the full game; other players are puppets.** State is
  replicated by snapshots, not lockstep.
- **Two ways to play.** In a **direct session** one player hosts (player 0);
  nothing contacts any online service, and everyone who joins sees the
  host's IP address. In a **hub session** (`PALMLINE_MP=hub`, see
  [hub sessions](#hub-sessions)) a session server runs the session and every
  game talks only to it: no player learns another player's address. The
  title's own network stays loopback-only either way.
- **Authority:** your ped and the vehicle you drive are yours: only you send
  their state, and the host stamps your player id on what it relays (a value
  you put there yourself is ignored). Clock and weather come only from the
  host. A vehicle changes hands only through the host (see
  [vehicle ownership](#vehicle-ownership)). Your health is yours too: a hit
  on you is the shooter's word, checked by the host and applied by your game
  (see [combat](#combat)).

## Transport

- **UDP**, via **renet** (channels, reliability, fragmentation, acks) and
  **renet_netcode** (connections, timeouts, encryption). Both are
  "MIT OR Apache-2.0", taken under MIT. No QUIC.
- Two channels:
  - `0` **control**, reliable and ordered: handshake, joins, leaves, vehicle removal and ownership, hits, vitals, deaths;
  - `1` **state**, unreliable: transforms, vehicles, clock and weather, shots.
- Default port **27650** (session) and **27651** (LAN discovery); both are
  settings of the caller. Not 3074, the Xbox port.
- **Password:** with one, every packet is encrypted and authenticated
  (netcode's ChaCha20-Poly1305) with a key both sides derive from the password
  (BLAKE3 key derivation plus 65 536 keyed rounds). A wrong password gets no
  answer. Without a password packets are plain: use that only on a LAN or a
  VPN. Prefer a long password.
- **NAT:** phase 1 needs a forwarded port on the host, or a VPN both players
  already use (Tailscale, ZeroTier, Radmin VPN). A host can let its router do
  the forward: `PALMLINE_MP_UPNP=1` with `PALMLINE_MP=host` asks the router
  by UPnP (see "NAT help" below). Hole punching comes later. Windows asks for
  the firewall on the first listen; the launcher only says so.

## Handshake (protocol version 3)

1. netcode connects.
2. The joining side sends **`Hello`**: `PLMP`, protocol version, Palmline
   version, game BLAKE3, nickname (1 to 24 characters), character (Jason or
   Lucia), the ids of its mods (shown, not enforced).
3. The host answers **`Welcome`** (your player id, the session rules: trainer
   allowed, PvP; everyone in the session) or **`Reject`** with a reason: protocol, Palmline version
   or game build differ, session full, nickname taken, bad request,
   misbehaviour, host closing.
4. Everyone else gets **`PlayerJoined`**; on leaving, **`PlayerLeft`**.

Version 3 added the player's account number and crew tag to every player's
info (`PlayerInfo`): 0 and empty in direct sessions; in hub sessions both
come from the ticket, and the name tag reads `[TAG] Name`. A third reason
for `Reject`: the join request does not match the ticket.

`Hello` starts with the tag, `PLMP` and the version, and `Reject` is the tag,
the reason and the host's version, in every protocol version: so two
versions can always tell each other that they differ.

## Messages

| Message | Channel | From | Contents |
|---|---|---|---|
| `PlayerState` | state | owner | sequence, sender time (ms), position, velocity, heading, animation (motion: idle/walk/run/sprint/jump/fall/swim/ragdoll/in vehicle, move blend 0 to 3, aiming, crouching, weapon hash), vehicle and seat |
| `VehicleState` | state | owner (driver) | vehicle id, sequence, sender time, model hash, position, rotation (quaternion), velocity, angular velocity, steer, throttle, brake, engine/lights/siren/horn, two colours |
| `WorldState` | state | host | sequence, time, hour/minute/second, clock paused, weather, next weather, transition 0 to 1 |
| `VehicleGone` | control | owner | a vehicle of the owner's is gone |
| `VehicleClaim` | control | a player | owner and id of another's vehicle, the id to drive it as |
| `VehicleTransfer` | control | host | a vehicle's old identity (owner, id) and its new one |
| `VehicleDenied` | control | host, to the claimant | owner and id claimed, why not: unknown (gone, or someone was first), own, new id in use, too many vehicles |
| `Shot` | state | shooter | sequence, sender time, weapon hash, muzzle and end point (at most 2 km apart): to show, no damage |
| `Hit` | control | shooter, forwarded to the target only | target, weapon hash, damage 1 to 1000 (pellets of one shot summed), body part (body, head, limb) |
| `Vitals` | control | owner | health and armour (0 to 10 000), when they change |
| `Died` | control | owner | the killer (a player or none), weapon hash |

Every message is a tag and little-endian fields (`wire.rs`); player state is
about 60 bytes, vehicle state about 90.

## Vehicle ownership

A vehicle's state comes from one player, its owner; its identity is the
owner and the owner's id for it. Getting into another player's car needs the
car first:

1. The player claims it: `Client::claim_vehicle(owner, id, new_id)` (the
   host: `Host::claim_vehicle`, ruled at once).
2. The host rules, **first come, first served**: it grants a claim for a
   vehicle it relays now, not the claimant's own, with a new id the claimant
   does not use, up to 64 vehicles a player. Anything else gets
   `VehicleDenied` with the reason.
3. On a grant everyone gets `VehicleTransfer` (event `VehicleTransferred`):
   the old identity becomes the new one. The new owner sends the state from
   then on under its new id; receivers move the puppet over to the new
   identity instead of making a second one.
4. The old identity falls silent: the old owner's `send_vehicle` under that
   id is dropped by its own side, the host drops what still arrives under it
   for 2 s (`STALE_WINDOW`), and receivers ignore late states of it as long.
   The old owner stops driving the car and lets go of the id with
   `vehicle_gone(id)`; nobody else is told, the id is free again.

A second claim for the same vehicle finds it gone (`Unknown`): no two
owners ever. This is the grant/revoke of other co-op layers as a rename of
the vehicle's identity, so nothing else in the protocol changes. Vehicles of
a player who leaves are forgotten with the player; the host adopting them
belongs to the shared world (phase 4).

## Combat

Victim-applied, as in co-op layers of other open-world games:

- **Shots** (`send_shot`) travel unreliable and only for show: muzzle flash,
  tracer, sound. The host drops a shot whose muzzle is more than 50 m from
  the shooter's last place.
- **Hits** (`hit(target, weapon, damage, part)`) are the shooter's word. The
  host forwards one only when the session's rules allow PvP, the target is
  in the session and not the shooter, and the two are at most 2 km apart as
  last seen; it goes to the target alone (nobody else learns of it). The
  target's game applies the damage with its own rules (armour, death) and
  then reports `Vitals` and, on dying, `Died` with the killer, which the
  host passes on to everyone (a killer not in the session is dropped).
- No PvP (the default): the client does not send hits and the host forwards
  none. There is no anti-cheat: the host only checks what it can see.

## Rates and interpolation

- Owners send players at **20 Hz**, vehicles at **30 Hz**; the host sends the
  world at **1 Hz** (`interp::SendClock`; a long frame sends once, not a burst).
- Receivers keep each remote entity's snapshots in a `SnapshotBuffer` and show
  it **100 ms in the past**, interpolating between the two snapshots around
  that moment (positions linear, heading the short way round, rotations as
  normalised quaternions, discrete fields switching half-way). Late packets:
  extrapolation along the velocity for at most **250 ms**. The sender's clock
  is mapped onto the receiver's from the fastest delivery seen; old and
  out-of-order snapshots are dropped; the millisecond clock may wrap.

## Security

- **No code, files or commands cross the network.** Every message is plain
  values; nothing from a peer is run, loaded or written to disk.
- **Every field is range-checked** before use: positions within the map
  (±20 km, -1 km to 5 km high), ped speed at most 100 m/s, vehicle 300 m/s,
  heading within ±π, unit quaternions, controls within their ranges, clock
  values, clean UTF-8 nicknames without control characters. Bytes left over,
  a message on the wrong channel, an unknown tag: refused.
- **Size limits:** 8 KiB for control messages, 128 bytes for state messages;
  renet's channel memory is capped (64 KiB per channel from a player).
- **Rate limits:** at most 40 control (hits included) and 120 state
  messages per second per connection; at most 64 vehicles per player (states of more are not
  relayed).
- A connection that breaks a rule is **dropped** (`Reject: misbehaved`); one
  that sends no valid `Hello` within 5 s too.
- **LAN discovery** answers only senders on the local network (private,
  link-local, loopback, 100.64.0.0/10), at most 20 answers a second, and the
  answer is never longer than the query (no amplification). It is opt-in for
  the host.
- **Privacy:** only the nickname and character are sent about a player, plus
  the Palmline version, the game build's hash and the mod ids (in hub
  sessions also the account number and crew tag). **A direct session shows
  the host's IP address to those who join** (and the host sees theirs); the
  game logs a warning whenever `PALMLINE_MP=host` or `join:` is used. Hub
  sessions show no address to anyone.
- The decoder is fuzzed in its tests (200 000 random and mutated inputs).

### NAT help: UPnP (`portmap`)

`PALMLINE_MP_UPNP=1` beside `PALMLINE_MP=host` (off by default; ignored for a
joining player) asks the host's own router to forward the session's UDP port
to this PC (UPnP IGD, as game consoles do), on a thread of its own:

- **Who is asked:** only a router that answers the search on this PC's home
  network, at a private, link-local or loopback address, and only that same
  address afterwards (its description and control address must name it).
  Every request goes to such an address or is not sent; replies are read up
  to 256 KiB within 4 s; no redirect is followed. Plain std, no HTTP library.
- **What it is told:** this PC's address on the home network, the port, the
  protocol (UDP) and the name "Palmline session". Nothing else; no address
  is sent to any player, and nothing reaches a server on the internet.
- **Lease:** one hour, asked again every 20 minutes while the session runs
  (a router that would not is asked again after a minute); a router that
  only forwards for good (error 725) is asked for that, and the forward is
  removed at the end all the same.
- **Never someone else's:** a port the router forwards to another PC is
  skipped (the next of up to ten is tried); a forward to this PC that was
  there before (by hand, or another program) is used and never removed.
- **At the end** of the session the forward is removed (waited for a few
  seconds at most).
- **The log** says which port is open and whether the router has a real
  internet address: one behind another router or the provider's shared
  address (100.64.0.0/10) lets no one in this way. No address is logged.
  Joining players still need the host's outside address, which the host
  gives them itself, as without UPnP.

## Using the crate

```rust
use palmline_net::session::{Host, HostConfig, Identity, SessionEvent};

let mut host = Host::start(HostConfig {
    bind: "0.0.0.0:27650".parse()?,
    max_players: 4,
    rules: Default::default(),
    identity: Identity { nickname: "Ana".into(), character: palmline_net::Character::Lucia,
                         palmline_version: env!("CARGO_PKG_VERSION").into(), game_blake3, mods: vec![] },
    password: Some("a long shared password".into()),
    session_name: "Ana's session".into(),
    discovery: Some("0.0.0.0:27651".parse()?),
})?;
// Every frame:
for event in host.update(dt) {
    match event {
        SessionEvent::Player(state) => { /* into that player's SnapshotBuffer */ }
        _ => {}
    }
}
```

Joining: `Client::join(JoinConfig { host, identity, password })`, then
`update(dt)` every frame until `SessionEvent::Joined`. Finding hosts:
`discover(&[broadcast_target(27651)], Duration::from_millis(500))`.

## Hub sessions

A session the session server ("the hub", `palmline-hub` in the
`palmline-social` repository) runs. The hub is the session's host: it runs
this crate's host logic (`Host::start_hub`: no socket and no player of its
own), so a session holds up to 16 players and no player's upload grows with
the others. The hub checks movement before it relays it in public lobbies
(speed per motion and vehicle class, teleports without a reason it knows).

- **The game's end** (`Client::join_hub`, `hub::HubLink`): one UDP socket
  that only sends to the hub (no listening port, no UPnP, no LAN discovery).
  It sends `BIND` with its ticket (padded to 300 bytes, so no answer to an
  unknown sender is larger), waits for `BIND_OK` (retrying for up to 60 s
  while the session is not open yet), then carries netcode's packets in
  `DATA` frames. When the hub falls silent for a second it sends `REBIND`,
  signed with the key from `BIND_OK`, so a changed NAT mapping or network
  moves the seat without a new ticket. It flushes netcode's packets at most
  every 10 ms (`hub::FLUSH_EVERY`): renet acknowledges at every flush, and
  a fast PC's frame rate would otherwise be its datagram rate.
- **The bundle** (`PALMLINE_MP_TICKET`, base64url, from the launcher): the
  hub's address, the lobby type, the seat, the player's name and crew tag,
  the ticket the hub checks (Ed25519, opaque to the game), and netcode's
  connect token. Its user data, readable only by the hub, carries the
  account, the session, the lobby and the name: the hub refuses a `Hello`
  whose name is not the ticket's.
- **Virtual addresses:** the host logic knows each seat as
  `[fd50:6c6d::<seat>]:1`; a player's real address stays in the hub.
- **Lobby types:** public, crew, friends, private. Only public lobbies count
  for anything global (levels, money, stats); the others keep their own
  local state. The type is part of the signed ticket.
- **The lead** (the seat whose ticket opens the session) sends the clock and
  weather; the hub relays them to the others and takes them from nobody
  else. The session outlives the lead.

The frames (`hub::Frame`): `DATA` 0x01, `BIND` 0x10, `BIND_OK` 0x11,
`BIND_ERR` 0x12, `REBIND` 0x13, `PING`/`PONG` 0x20/0x21 (same size),
`CLOSED` 0x31; `CHALLENGE` 0x40 and `ATTEST` 0x41 are reserved for the build
check of public lobbies.

Measured with 16 bots in one session (the hub steps it at 60 Hz): driving,
each player sends about 9 KB/s and gets about 61 KB/s (wire); on foot 5 and
20 KB/s.

## Tests

`cargo test -p palmline-net`:

- wire: every message round-trips; every truncation and extension is refused;
  out-of-range fields; wrong channel; another version's `Hello`; fuzzing;
- interpolation and send rates;
- discovery on loopback;
- UPnP against a router on 127.0.0.1 (`portmap_tests.rs`): a port opened,
  renewed and taken back; ports of other PCs and hand-made forwards left
  alone; a router that only forwards for good; chunked replies; nothing
  outside this network asked; the keeper's stop;
- **loopback sessions** (`tests/loopback.rs`), a host and two players in one
  process over real UDP on 127.0.0.1: joining, relaying with the sender's id,
  no echo, vehicles, clock and weather, leaving; password right and wrong;
  rejection for another game build and a taken nickname; a full session; a
  player over the message rate dropped; a vehicle changing hands once (the
  host's claim before a player's, the refused second claim, the old
  identity silent, the id free again after letting go); hits reaching their
  target alone, shots, vitals and deaths heard by all, hits out of range,
  at oneself or at nobody refused, no hits without PvP;
- **hub sessions** (`tests/hub_loopback.rs`), a stand-in hub in the test:
  two players join by bundle, see each other with the tickets' names,
  accounts and crew tags, the host logic sees only virtual addresses, only
  the lead's clock and weather reach the others; a name other than the
  ticket's refused; a moved socket taken over by `REBIND`. The frames,
  bundles and identities have their own unit tests (`hub.rs`). The real hub
  and its tests (tickets, limits, plausibility, 16 bots) live in the
  `palmline-social` repository.
- **the Social channel** (`social.rs` and its parts; `tests/social_channel.rs`):
  the line codec (JSON both ways, lines split and bounded at 16 KiB, a
  `join`'s ticket dropped from answers and pushes), the rate limits, the
  retry interval, the variables (off without them, only this machine
  reached); against a stand-in launcher over a loopback port, a named pipe
  (Windows) and a unix socket (unix): hello, friends, an invite pushed,
  accepted, the join; a wrong key never tried again; a connection that ends
  made again after the interval; a launcher signed out; no launcher at first,
  then one.

## Palmline Social in the game

The built-in mod **Palmline Social** (`apps/palmline/src/social.rs`) shows
the launcher's Social in the game: friends and what they play, invites,
the active crew's chat and the launcher's notices. The game holds no
account token and never talks to the server: it talks to the **launcher**
over a local channel, and the launcher asks the server with its own tokens
(design of the Social Club, §8.5).

- **Switches.** The launcher passes, in the environment only and only with
  Social on and a player signed in: `PALMLINE_SOCIAL_PIPE` (Windows: a named
  pipe of this PC) or `PALMLINE_SOCIAL_ADDR` (Linux: `127.0.0.1:<port>` for
  the game under Wine or Proton, or a unix socket's path), and
  `PALMLINE_SOCIAL_KEY`. Without them nothing connects and the overlay says
  *Social offline*. An address that is not this PC's is refused. The log's
  `launch` line names these variables without their values, and they are
  not part of the pipelines' warm manifest.
- **The channel** (`palmline_net::social`) runs on a thread of its own:
  connect, `hello` with the key, then requests and the launcher's pushes, one
  JSON object a line (at most 16 KiB). Gone or refused, it is tried again
  every 30 s; a wrong key is not tried again in that run. The launcher's
  limits are kept on the game's side too (10 requests a second, 300 a
  minute, a crew message every 2 s and 20 a minute, an invite accepted every
  5 s), and at most 20 requests wait. Nothing of the channel (key, pipe,
  port) is logged.
- **The overlay**: `F11`, on a controller **RB + D-pad Down** (both can be
  changed in F1 > Mod settings). It covers the screen in the F1 menu's
  look, and the game stands still while it is open, as with F1. Pages
  (`Q`/`E`, `LB`/`RB`, the arrows Left/Right, or a click): **Friends**
  (online first, with what they play or the session they are in),
  **Invites** (`Enter` twice joins, `Space` declines), **Crew chat**
  (*Write*: `Enter`, type, `Enter` sends; six quick messages for a pad;
  the newest messages first) and **Notices** (what the launcher pushed).
  `Esc`, `B`, `F11` or `F2` close it. It does not open over F1, F2 or the
  achievements list.
- **Joining** an invite: the overlay sends `invite_accept`; the launcher
  accepts it with the server, answers, and restarts the game into the
  session (v1). The overlay and a notice say *joining* meanwhile. The
  session's ticket that comes with the answer is dropped at once.
- **Notices** at the top right in the achievements' card look: a friend
  online, an invite, a crew message. One at a time, never over an
  achievement's notice; none while the overlay is open; off in F1 > Mod
  settings. The *joining* notice always shows.
- Only names and account IDs are shown; no address of any player reaches
  the game.
- For developers: a file `social-test.txt` beside `achievements.txt` opens
  the overlay 30 s (or the number of seconds in the file) after the first
  in-game tick, turns its pages every 4 s and closes it. Nothing is written.
  Delete the file afterwards.

## The game side (phase 1)

`apps/palmline/src/mp` runs on the in-game tick's after-hook (the update
thread, after the trainer), only when a switch below asks. It calls only
what was checked against the game's bytes at the start: the script commands
of `palmline_game::commands` (the main list, and the multiplayer candidates
one by one) and the title code of `palmline_game::title_code` `MULTIPLAYER`
(the player's ped, the weather table, entity ids and handles).

| Switch | What |
|---|---|
| `PALMLINE_MP=host[:<port>]` / `join:<address>[:<port>]` | a session, opened once a player is in the game |
| `PALMLINE_MP_PASSWORD`, `PALMLINE_MP_NAME` | password and nickname |
| `PALMLINE_MP_CREATE=1\|1b\|1c\|2\|queue\|direct` | puppets made by that unconfirmed candidate, (`queue`) by the game's spawn queue without a script, or (`direct`) made at once without a script or the queue (off: logged only) |
| `PALMLINE_MP_GHOST=circle\|echo\|join` | the one-PC test |
| `PALMLINE_MP_PROBE=<steps>` | the probe |

Details in [environment-variables.md](environment-variables.md). These are
phase-1 switches: the launcher's Multiplayer page and the online field
(`Ctrl+F10` / pad LB+RB+View, with its own save, Nostr matchmaking and
host-countersigned receipts) replace them in later stages; online never
touches the story saves and the trainer is off there.

- **Local player** (`local.rs`): `PLAYER_PED_ID`, `GET_ENTITY_COORDS`,
  `GET_ENTITY_HEADING` each tick; the speed from the change of place (a jump
  over 150 m/s is a teleport, no speed); in a vehicle when the player's
  vehicle global is set. The motion (idle, walk, run, sprint, jump, fall, in
  vehicle) is guessed from the speed; no animation is read. What the wire
  would refuse (off the map, not finite) is not sent.
- **Clock and weather** (`world.rs`): the host sends hour, minute, second
  (`GET_CLOCK_SECONDS`), the pause and `GET_CURR_WEATHER_STATE` (from, to,
  blend) once a second. A joined game sets its clock when it is more than 2
  game minutes off, the pause when the host's changes, and the weather with
  `SET_CURR_WEATHER_STATE` only when both hashes are in its own weather table
  (read through the code that looks them up): the setter uses an unknown
  hash's index -1 unchecked, so an unknown hash never reaches it.
- **Remote players** (`session.rs`, `puppets.rs`): each one's snapshots in a
  buffer, shown 100 ms back. Puppets sit behind a trait: `LogOnly` (the
  default) makes none and logs each player's place every 2 s; `ByCommands`
  (with `PALMLINE_MP_CREATE`) makes one with the candidate (the player's
  character's model when loaded, else the local player's own), moves it every
  tick with `SET_ENTITY_COORDS` and `SET_ENTITY_HEADING`, reads it back, and
  deletes it (`DELETE_ENTITY` candidate, never the player's handle) when the
  player leaves. Three tries per player, 10 s apart. Queue and direct
  puppets walk with `PALMLINE_MP_WALK=1` (below); otherwise they slide in
  their pose.
- **Ghost** (`ghost.rs`): `circle`, `echo`, `join` as the variable's row
  says; 30 s, then `mp: ghost: PASS|FAIL (mode, 30 s): ...`. PASS needs the
  first state within 10 s, a place in 95 % of the ticks after, a median error
  under 0.3 m and a 95th percentile under 1 m (against the path the ghost
  sent, 100 ms back); with puppets the same for the puppet read back; for
  `join` the game joined, its clock and weather followed, and the ghost got
  its states.
- **Probe** (`probe.rs`): m0 to m10 of the research (handshakes of the
  argument-free getters only, never of a command that takes a pointer, a
  handle, a key or a weather hash).

**Unconfirmed** (to be settled by the probe): every ped-creation candidate
and its argument layout (`commands::CREATE_PED_CANDIDATES`: ranks 1, 1b, 1c
take a u32 model key, only Lucia's is known; rank 2 a description with the
u64 model); what they return (a handle, an address or an id is tried);
`DELETE_ENTITY`, the mission-entity pair, `GET_CLOCK_SECONDS` and the weather
pair have not been called in game; AI events, collision and freeze have no
command yet.

**Tried in the game (2026-12-09), the spawn queue (`PALMLINE_MP_CREATE=queue`):**
- A ped of Jason's or Lucia's model came to the "created" callback 8 to 12
  ticks after the ask, 0.00 m from the place asked, dressed, with a handle;
  `SET_ENTITY_COORDS`/`SET_ENTITY_HEADING` moved it every tick along the m7
  circle for 20 s and read back exactly. `HAS_MODEL_LOADED_A` says 0 even
  for the model the player wears, so it is no gate (the queue streams the
  model itself).
- **Device loss after the moves.** A ped that was moved every tick and then
  left to itself lost the GPU device 4 to 30 s later: deleted at once (2 of
  2 runs), deleted 5 s later (1 of 4), not deleted at all
  (`PALMLINE_MP_PROBE_KEEP=1`, 2 of 2). Never while it was moved, never in
  the 5 s it stood unmoved between creation and the moves, and not when it
  was deleted without having been moved (1 run). So it is the ped's own
  life after the teleports (physics, ragdoll or cloth taking over), not
  `DELETE_ENTITY`; the shader or list that faults is unknown (a run with
  `PALMLINE_D3D12_DRED=1` would name it). Until then puppets are a
  developer switch only: a session must never leave a moved puppet
  standing.
- **Again on 2026-12-11**, after the 16 GPU and shader stability fixes of
  2026-12-10 (NOTICE.md): the same case (moved, then kept) lost no device in
  4 of 4 runs, two of them with `PALMLINE_D3D12_DRED=1`. The ghost passed
  `join` (clock, weather and states followed) and `circle` with queue
  puppets (made after 0.7 s once a queued ped is taken the tick it comes,
  placed with 0.000 m error, read back in every tick).

**The save sandbox (2026-12-12).** With `PALMLINE_MP` naming a session
(`host...` or `join...`), the title's saves, its persistent local storage,
`settings.ini` and `achievements.txt` live in `<data>/<title id>/mp/`
instead of beside the story's (`apps/palmline/src/mp/sandbox.rs`). At each
start with a session that folder is made anew from the story's: the player
comes in with the story's progress, and whatever the session saves is gone
at the next one. The story's folder is only read. Where a copy fails, the
log says what, and the session goes on in the sandbox as far as it came
(an empty one at worst); it never falls back to the story's saves. The
ghost test and the probe (no `PALMLINE_MP`) keep using the story's folder.

**The puppets' walk (2026-12-11).** `TASK_GO_TO_PLACE` (`0xE2890029CD45BC3A`,
own reading: a task of kind 0xAC that follows the game's path finding to a
place at a move blend ratio) works on a queue puppet: the probe's m8 sent it
6 m away at 1.0 and it went 1.3 to 1.6 m/s, step by step (largest
half-second step 0.8 m), and stopped 2.7 m short, likely at a wall (the test
save's start is indoors); back at 2.0 it got there within 0.1 to 0.5 m in
1.5 s, at 3 to 4 m/s. Its last float (0 or -1) changed nothing. With
`PALMLINE_MP_WALK=1` the session steers queue puppets with it (`Walker`
in `puppets.rs`): the ghost's 2.5 m circle at 1.4 m/s was followed with a
median of 0.68 m and a p95 of 2.2 m behind (the ghost's bounds, 0.3 and
1 m, are for placed puppets and fail by design), no lost device in five
runs. The legs' animation itself has not been seen in a picture yet (the
puppets were outside the camera's view).

**Direct creation (`PALMLINE_MP_CREATE=direct`, 2026-12-12, not tried in
the game yet).** A third way to make a puppet, beside the candidates and the
spawn queue: the ped is made at once, in the tick that asks, without a game
script and without the queue (`apps/palmline/src/mp/direct.rs`). The order
and the four functions' names are GotTwoApples' (TideOPL/GotTwoApples,
GPL-3.0-or-later, its `spawn_coop_peer_ped`); the code and the reading are
ours, of build 1.0.2.1 (`title_code::PED_DIRECT`, all checked by their bytes
before anything runs; the same addresses as GotTwoApples' `rvas.json`, whose
globals match ours, e.g. the player's ped at `+0xab56e38`). The game itself
does exactly this in one place (`title_code::PED_CREATE_SEATED`, reached
from the script command `0xC66E5C39D8F38065`):

1. The model's index (model lookup), a ped's type, and the model in memory,
   read from its slot (the creation's own first check gives null otherwise;
   the game's check function faults on a missing slot, so it is read, not
   called). A remote player's model that is not in memory is replaced by the
   local player's own.
2. Under the lock every script command handler holds: the parameters' init
   (index and matrix, as the queue's), the fields the game sets after it
   (`+0` 1, `+4` 7, `+8` the word 6, `+0x60` 0, `+0x64` 1, `+0x69` 1), and
   the creation `0x3B6A750`, which makes the ped on this thread at once.
3. Its random variation `0x128AC60` with (0, 0), its handle (mode 2).
4. GotTwoApples' `add_ped_to_world` `0xCB5900`. **Own reading: it hands the
   ped to an owner, by default the script running on the calling thread;
   with no script running it returns without doing anything.** So it cannot
   be what makes the ped drawn here, nor a cause of the earlier device loss;
   it is called as the game and GotTwoApples call it, never while a script
   runs on the thread (the puppet must not belong to a game script), and
   only while its pool has a free entry (a full pool stops at an `int3`).
5. The model's own first enabled outfit (the trainer's "looks like" path):
   put on at once when its asset is in memory, else streamed with closures
   that do nothing and put on by a later tick (600 ticks at most).

Then the puppet is moved, read, walked and deleted as a queue puppet. Not
measured: whether a directly made ped is drawn and dressed, and whether it
loses the device (the earlier losses came with queue puppets; their cause
was never named). Only with the lead at the PC.

**Motion state (`PALMLINE_MP_MOTION=1`, with `PALMLINE_MP_WALK=1`).**
`FORCE_PED_MOTION_STATE` (`0xB0A8F2350D769A2F`, the NativeDB's name; own
reading of its handler: the handle as a ped, the state's hash, slot 4 "update
now", slot 5 a bool; no running script read) forces a walking puppet's
motion state to walk, run or sprint when its pace changes and to idle when
it arrives. The hashes are the older title's `MotionState_*` joaats, each a constant
in many places of the game's code; the setter's own check passes them.
Whether it changes the legs' animation is not known.

## Next

- Two PCs over the LAN with queue puppets (the device loss above is gone
  since 2026-12-11; watch for it).
- Puppets walking outdoors in view: the animation in a picture, then
  `PALMLINE_MP_WALK` on by default for queue puppets.
- Cutscene skip; character lock.
- The launchers' Multiplayer sub-tab in place of the switches.
- Vehicles on the game side (phase 2): read and send the car the player
  drives, vehicle puppets, a claim when a player gets into another's car.
- Combat on the game side (phase 3): the local player's shots, hits on
  puppets, applying hits, vitals and death.
