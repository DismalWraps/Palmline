# speedometer (built-in mod of Palmline)

GPL-3.0-or-later (LICENSE). Our own code, written for Palmline's mod SDK; it draws through
the mod ABI's draw list (1.2).

Its values are read through script commands whose handlers Palmline's command catalog proves
in the executable at start (`crates/palmline-game/src/native_catalog.tsv`). What three of
them return (the engine's speed, the fuel and the tyres) was worked out from the executable
for this mod, read only, and is described in `src/game.rs` and in the SDK's
`natives/ours.json` in our own words. The name and argument layout of the fuel command
(`GET_PETROL_CAPACITY_AND_LEVEL`) were first seen in worldsmith by worldsmithh
(GPL-3.0-or-later; `third_party/raxu-menu`).

The faces of its text are Windows' own Bahnschrift, drawn by Palmline's overlay; no picture
or font of the game's is read.
