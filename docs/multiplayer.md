# Multiplayer: the network crate `palmline-net`

Status: **roadmap phase 1 (groundwork): the transport and the game side
up to the puppets.** The crate `crates/palmline-net` opens sessions, joins
them, carries player, vehicle, clock and weather state between players, and
buffers it for smooth display. The game side (`apps/palmline/src/mp`, see
[the game side](#the-game-side-phase-1)) reads the local player, sends it,
applies the host's clock and weather, and logs the other players; **it shows
no puppet yet**, because no ped-creation command of the game is confirmed.
Its probe (`PALMLINE_MP_PROBE`) and one-PC test (`PALMLINE_MP_GHOST`) are
there to confirm one. Open in phase 1: the confirmed puppet, the MP save
sandbox, the F2 and launcher MP pages.

## Where this stands on the roadmap

| Phase | Goal | Network side | Here |
|---|---|---|---|
| 0 Research | what the game allows | none | open (in-game probes) |
| **1 Groundwork** | two players see each other walk | sessions, handshake, player state, clock/weather, interpolation | **transport done**; game side done but the puppet (ped creation unconfirmed) |
| 2 Driving | ... and drive | vehicle state, owner transfer | vehicle messages done; ownership transfer open |
| 3 Interaction | weapons, damage | events on the reliable channel | open |
| 4 Shared world | one world for all | host-owned population, NAT help (UPnP, rendezvous) | open |
| 5 Online-like | modes, persistence | lobby, more players | open |

## Model

- **Every player runs the full game; other players are puppets.** State is
  replicated by snapshots, not lockstep.
- **One player hosts** (player 0); there is no central server and nothing
  contacts any online service. The title's own network stays loopback-only.
- **Authority:** your ped and the vehicle you drive are yours: only you send
  their state, and the host stamps your player id on what it relays (a value
  you put there yourself is ignored). Clock and weather come only from the
  host.

## Transport

- **UDP**, via **renet** (channels, reliability, fragmentation, acks) and
  **renet_netcode** (connections, timeouts, encryption). Both are
  "MIT OR Apache-2.0", taken under MIT. No QUIC.
- Two channels:
  - `0` **control**, reliable and ordered: handshake, joins, leaves, vehicle removal;
  - `1` **state**, unreliable: transforms, vehicles, clock and weather.
- Default port **27650** (session) and **27651** (LAN discovery); both are
  settings of the caller. Not 3074, the Xbox port.
- **Password:** with one, every packet is encrypted and authenticated
  (netcode's ChaCha20-Poly1305) with a key both sides derive from the password
  (BLAKE3 key derivation plus 65 536 keyed rounds). A wrong password gets no
  answer. Without a password packets are plain: use that only on a LAN or a
  VPN. Prefer a long password.
- **NAT:** phase 1 needs a forwarded port on the host, or a VPN both players
  already use (Tailscale, ZeroTier, Radmin VPN). UPnP and hole punching come
  later. Windows asks for the firewall on the first listen; the launcher only
  says so.

## Handshake (protocol version 1)

1. netcode connects.
2. The joining side sends **`Hello`**: `PLMP`, protocol version, Palmline
   version, game BLAKE3, nickname (1 to 24 characters), character (Jason or
   Lucia), the ids of its mods (shown, not enforced).
3. The host answers **`Welcome`** (your player id, the session rules, everyone
   in the session) or **`Reject`** with a reason: protocol, Palmline version
   or game build differ, session full, nickname taken, bad request,
   misbehaviour, host closing.
4. Everyone else gets **`PlayerJoined`**; on leaving, **`PlayerLeft`**.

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

Every message is a tag and little-endian fields (`wire.rs`); player state is
about 60 bytes, vehicle state about 90.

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
- **Rate limits:** at most 20 control and 120 state messages per second per
  connection.
- A connection that breaks a rule is **dropped** (`Reject: misbehaved`); one
  that sends no valid `Hello` within 5 s too.
- **LAN discovery** answers only senders on the local network (private,
  link-local, loopback, 100.64.0.0/10), at most 20 answers a second, and the
  answer is never longer than the query (no amplification). It is opt-in for
  the host.
- **Privacy:** only the nickname and character are sent about a player, plus
  the Palmline version, the game build's hash and the mod ids. Hosting shows
  your IP address to those who join.
- The decoder is fuzzed in its tests (200 000 random and mutated inputs).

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

## Tests

`cargo test -p palmline-net`:

- wire: every message round-trips; every truncation and extension is refused;
  out-of-range fields; wrong channel; another version's `Hello`; fuzzing;
- interpolation and send rates;
- discovery on loopback;
- **loopback sessions** (`tests/loopback.rs`), a host and two players in one
  process over real UDP on 127.0.0.1: joining, relaying with the sender's id,
  no echo, vehicles, clock and weather, leaving; password right and wrong;
  rejection for another game build and a taken nickname; a full session; a
  player over the message rate dropped.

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
- MP save sandbox and the HLE write guard; cutscene skip; character lock.
- The launchers' Multiplayer sub-tab in place of the switches.
- Vehicle ownership transfer (phase 2).
