# Ideas from the fork survey of 2026-12-12

Design notes taken from other forks, not code. Each says what is worth having, what ours already does, and what must stay as it is.

## Multiplayer

From VI-MP 0.1.3 and VI-AIO 1.3.0 (their source is in a submodule that was not available; read by release notes and behaviour only).

- **Vehicles tracked by the host.** The host owns each shared vehicle's state (spawn, owner, despawn); the other players send their own vehicle's position and inputs and get the host's view back. A vehicle left by everyone is removed by the host, not by whichever player saw it last.
- **A loading screen until the world is clean.** A joining player keeps the loading screen until the host's list of players and vehicles has been made on their side, so nobody drives into half a world or sees others pop in.
- **Online blocks.** In a session, map icons of the single-player story, slow motion and the single-player money display are blocked or replaced, as the host's session decides, so that no player's game drifts from the others.
- **What stays:** our model is host-P2P. The host relays; a player's address is never given to another player, not in a player list, not in a join code, not in a log another player can read. A join goes through the host (a code that names the session, not an address). Anything that would need players to connect to each other directly is out.

## F1 and F2 menus on a pad

From the Darner F1 menu (GPL-3.0, but its look is Darner's: write our own, keep the game's own menu look).

Ours already takes the d-pad or left stick, A, B and the shoulders in the F1 menu (`crates/palmline-hle/src/settings/menu.rs`). Ideas on top:

- Rows of buttons: left and right move along a row, up and down between rows and on to the next option, so a row of quick choices is reachable without a mouse.
- The hints name the pad's buttons (A/B or Cross/Circle, by the pad that is connected) instead of keyboard keys while a pad is in use.
- A box with a third row of buttons grows to hold it instead of cutting it off.

## Linux

- **Wine's wait-on-address wake race.** `RtlWakeAddressSingle` and `RtlWakeAddressAll` cleared a waiter's entry before unlinking it; a waiter that woke on its own in between could have its stack reused and the queue damaged. Seen as a fault in `RtlWakeAddressSingle` at a random moment, minutes to an hour into the world, from a thread releasing a mutex. Wine fixed it in 81e52628b (2026-10-14). A small stress test that stands still within seconds on a Wine without the fix (danfq/VIctory-xmem-lab d77e864, `wake-race.sh`) could be added to `palmline-check`.
- **A runtime without Wine.** loak7993's native Linux port (GPL-3.0-or-later) reached a drawn frame; the order it was built in (Win64 calling bridge, TEB/GS and static TLS, SEH unwinding, native kernel32 and ws2_32, DXIL to SPIR-V, presenting through dxc) is a map of what a Wine-free runtime needs. Reading material only.
- **One-command install.** Mhyster's `linux/install.sh` sets up Proton, the prefix and the files in one step. Ours keeps setup as separate, confirmed steps (`linux/setup.sh`).

## Pause menu rows for mods

DeV2047 (GPL-3.0) put two rows, "Options" and "Exit Game", into the game's own pause menu by serving a changed copy of its layout file when the game opens it (`fiDevice::GetDevice`, about 1500 lines with a parser for the layout format). The way in is now in ours (`PALMLINE_FILE_LOG`, the same hook); the rows themselves are not ported: the layout parser and the focus handling need checking in the game. As an SDK feature it would be "a mod adds a row to the pause menu and gets a call when it is chosen"; the hook would then be placed whenever a mod asks for a row, not only with the log switch.
