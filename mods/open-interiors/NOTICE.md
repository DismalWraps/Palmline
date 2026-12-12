# open-interiors (built-in mod of Palmline)

GPL-3.0-or-later (LICENSE).

Ported from the "story places" part of **open-all-interiors** by AvixWinner,
<https://github.com/AvixWinner/open-all-interiors>, GPL-3.0: the command, the
20-second passes of 40 places a tick, the list of 737 location hashes
(`scripts/lib/open_access_places.luau`, which names build xboxsx-930's
location list as its source) and the four places left out are its. Only the
hashes are taken, not the names.

The script command's hash and handler of build 1.0.2.1 come from VISE by
letilav0 (<https://github.com/letilav0/VISE>, MIT,
`profiles/natives.1.0.2.1.json`), read again from the executable
(`crates/palmline-game/src/commands.rs`).
