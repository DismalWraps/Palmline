# lightbar (built-in mod of Palmline)

GPL-3.0-or-later (LICENSE).

Ported from **lightbar** by keiranross, <https://github.com/keiranross/lightbar>,
GPL-3.0: the stages, the muting ahead of the first press and the restore after
the second are its design, read from its `lightbar.luau`. Written again in Rust
for Palmline's mod SDK; its stick-blip part is left out.

The script commands' hashes and handlers of build 1.0.2.1 come from VISE by
letilav0 (<https://github.com/letilav0/VISE>, MIT,
`profiles/natives.1.0.2.1.json`), each read again from the executable
(`crates/palmline-game/src/commands.rs`).
