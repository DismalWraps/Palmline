# Weather fix (game build 1.0.2.1)

In this game build the weather can stay on one preset, usually clear and sunny, and the season on the first
chapter's winter, for a whole playthrough. That is the game's own behaviour, on the consoles as here; Palmline
does not cause it. The `weather_fix` option puts three things right. It is **off by default** and experimental.

## Turning it on

- `F1` → Picture → *Weather* → *Weather fix* → on, then start the game again (the row says it takes effect at the next start), or
- `weather_fix = on` in `data\7952987A\settings.ini`, or
- `PALMLINE_WEATHER_FIX=1` (`PALMLINE_WEATHER_FIX=0` keeps it off, whatever the file says).

It is read once, at the start. `play.log` then has one line: `weather fix: on for build 1.0.2.1 ...`, or why it
was left out. On any other game build nothing is read or changed, and the row says so.

## What it does

| The game's fault | What the fix does |
|---|---|
| A timed weather hold is only cleared after its end time on a path the weather update skips while a weather type is forced or frozen, so the hold stays. | Clears a hold that the game's own test says is past, writing what the game writes. |
| Scripts force a weather type (missions and activities do, on purpose) and some never let go. | Lets go of it through the game's own release (which also ends a freeze) when it is still on ten in-game minutes after a save (the game does not save during a mission), or has been on for a whole in-game day. Never while a timed transition or hold runs. |
| The season stays the first chapter's winter whatever the story's progress, and saves keep it. | Asks the game, through its own function and under its weather lock, for the season of the furthest story chapter reached: only forward, only at the start, after a load or a time skip, or at a new chapter, and never over a season a script has picked since. |

Which weather a day gets stays the game's schedule: four seasons of two cycles each, every cycle many 24-hour
patterns. An in-game day is about 48 minutes. Winter is mostly clear by design; the later seasons bring the
showers and storms. So after turning the fix on, expect the sky to start changing within an in-game day or two,
not at once.

Not covered: rain falling under a clear sky, or a rainy sky with no rain. That is a different fault, and nothing
here changes how weather is drawn. With `PALMLINE_MP` a joined player's game takes the host's weather every
second; the fix does not change that.

## What it touches

- One hook at the entry of the game's weather update (title+0x2370f50). Before it is placed, 23 instructions of
  the game that use the addresses involved, the first bytes of the four functions hooked or called, and the two
  values the release writes are compared with build 1.0.2.1's. One difference places nothing (the row then says
  "Left out", the log says which instruction).
- No file is written and no save is edited. The season and the released lock are set through the game's own
  functions, so a save made afterwards holds them as it holds any season the game sets itself. Turning the fix off
  does not take a season back.
- The game's tables behind pointers (story flags, season sets, cycles) are copied before they are looked at,
  with their sizes capped; a table that is not as expected leaves the weather alone for the rest of the run.
- About every three seconds, on the game's own weather thread; nothing runs while the option is off.

Lines in `play.log` when it acts: `weather fix: cleared an expired weather hold`, `weather fix: let go of a weather
lock a script left behind`, `weather fix: season set to <season>, as the story stands`.

The code is `crates/palmline-hle/src/weather.rs`; the option is `weather_fix` in
`crates/palmline-game/src/settings.rs`.

## Credits

Ported from LarpCity's weather fix (`crates/larp-hle/src/weather.rs`, commit 58a568f, GPL-3.0), as carried by
[MiB119/LarpedChimera](https://github.com/MiB119/LarpedChimera) at commit 8bad26e. That module joins these works,
credited as its own `docs/weather.md` credits them:

- lowbit's PS5 weather research (GPL-3.0): the analysis of the three
  faults, and the logic for the expired hold, the locks left behind and when a season is asked for.
- [VI-Patch](https://github.com/ZiZc3/VI-Patch) "Weather fix" by ZiZc3, TaPiOn- and idarius: the story flags and
  the season each stands for. Only these facts are used here (five flag hashes, the season set and cycle each
  stands for, and which set is which season); no text or code of VI-Patch.
- [sov87/larp-weather-fix](https://github.com/sov87/larp-weather-fix) (GPL-3.0-or-later): the forward-only season
  and the release through the game's own function follow it.
- Ports to this game build: boludoz (larp PR 4458, from lowbit's), FIocker (larp PR 3744: the hook, the address
  checks, the season through the game's own function), maxdoorman (larp PR 3715, from sov87's).

Palmline's changes: the names (`palmline-*`, `PALMLINE_WEATHER_FIX`), the row in Palmline's own `F1` menu, the
status lines in all eleven languages, the hold's two rules split out with their own tests, and every address
compared again with build 1.0.2.1's executable (read only) when it was ported.
