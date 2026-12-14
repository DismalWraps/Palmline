# Achievements

The game reports its achievements as you play. Palmline is offline, so nothing goes to Xbox Live or anywhere else. It reads each report and keeps the progress on your PC, and the built-in **Achievements** mod shows it in the game: a short notice with a chime when one unlocks, and a list of all of them on a key.

## In the game

- **Notice.** When the game unlocks an achievement, a card shows for 5 seconds in the top right corner, in the look of the F1 and F2 menus. It shows the achievement's name, how many are unlocked (`12 / 55 unlocked (21 %)`) and a bar. A short chime plays with it. Several unlocks within a moment make one card with their count. When the last one unlocks, a silver card for all of them follows, with its own chime. Nothing stays on screen after that.
- **The list.** **`F10`** opens and closes it. On a controller, hold **RB** and press **D-pad Up**. The list covers the whole screen and is drawn like the F1 menu. While it is open the game gets none of your keys or buttons and stands still, as with F1 (the F1 option *Pause in this menu* applies to it too).
  - The tabs are **All**, **Unlocked** and **Locked** (`Q` / `E`, `Tab`, the arrows Left and Right, `LB` / `RB`, or a click).
  - Unlocked achievements come first, newest first, each with its unlock date and time. Then those in progress, with a bar and their percentage. Then the locked ones, by number.
  - The panel on the right shows the picked achievement: its description, when it was unlocked or how far it is, and its number.
  - **Search:** the first row. Press `Enter` on it (or click it twice), then type a name, a word of a description or a number. `Backspace` deletes, and `Enter` or `Esc` ends the search. `Esc` again clears it, and `Esc` once more closes the list.
  - `Esc`, `B`, `F10`, the controller buttons again, or `F2` close it. The mouse picks rows and tabs, and its wheel moves the pick.
- The list does not open while the F1 or F2 menu is open.

## Names

The achievements' names and descriptions are not part of the game's files (the online service provides them), and Palmline ships none. The list and the notices show numbers (`Achievement 12`). The game has 55 achievements, numbered 1 to 55.

To see names, put a text file **`achievements-names.txt`** beside `achievements.txt` (see *Files*), one line per achievement:

```text
# my names
1=First Name | What it asks of you
2=Second Name
```

`<number>=<name> | <description>`. Lines starting with `#` or `;` are skipped, and the description may be left out. A file for one language goes first: `achievements-names-de.txt`, `achievements-names-pt-BR.txt` (or `-pt.txt`), and so on, by Palmline's language. A names file written for *Local Achievements* (with points and more fields after a second `|`) reads as it is.

## Settings

`F1` → **Mods** lists **Achievements** under *Built into Palmline*, with its switch. It is on by default, and a change applies at once. Off means no notice, no chime and no list, and `F10` goes back to the game. The progress is still kept, so nothing is lost.

`F1` → **Mod settings**, under *Achievements*:

| Row | Choices | Default | Kept as (in `menu_style.ini`) |
|---|---|---|---|
| Progress | shows how many are unlocked and where the files are | | |
| Notice | card, minimal (the name alone, smaller), off (the chime alone) | card | `achievements_notice` |
| Notice place | top right, top left, bottom right, bottom left, top middle, bottom middle | top right | `achievements_place` |
| Chime | on, off | on | `achievements_sound` |
| Chime volume | 0 to 100 % by 5 | 70 % | `achievements_volume` |
| List key | `F10`, `F11`, `F12`, `Insert`, `Home`, `End`, `J`, `K`, `L`, `U`, `I`, `O`; a key that the game's keyboard controls or the car radio use is not offered | `F10` | `achievements_key` |
| List on a controller | RB + D-pad Up, RB + D-pad Right, LB + RB + D-pad Down, off | RB + D-pad Up | `achievements_pad` |
| Achievements in the game | not known, 1 to 150 | 55 | `achievements_total` |

The switch is `achievements = 0` in the same file. Each setting applies at once (the place and the volume from the next notice on). The count is used for `12 / 55`, for the card when all are unlocked, and for the list: it shows that many, numbered from 1, plus any other number the game reported. *Not known* shows the count alone (`12 unlocked`).

No environment variable belongs to the mod. A `PALMLINE_` variable that is not known to leave the picture alone starts a new warm manifest of the compiled pipelines, so the settings live in the menu's file only.

## Files

Everything is in the title's data folder, beside the saves: `data\7952987A\` (with the bundled launchers `Palmline\data\7952987A\`; in general the folder `PALMLINE_DATA_DIR` names, then the title's id).

| File | What |
|---|---|
| `achievements.txt` | The progress: one line per achievement, `<number> <highest percent> <first unlock>` (tab-separated, the unlock as seconds since 1970, `0` not yet), after a `#` line. It is written whole (beside it, then renamed over it) only when a percentage goes up. A file in which no line reads is never written over. Lines it does not understand are said in the log and dropped at the next write. |
| `achievements.backup-<yyyymmdd>-<hhmmss>.txt` | A copy of the progress after each change, named by the time in UTC. The newest 5 are kept. To go back to one, close the game and copy it over `achievements.txt`. |
| `achievements-names.txt` | Your own names (see *Names*). |
| `achievement.wav`, `achievement-platinum.wav` (or `.ogg`) | Your own chimes, played in place of the built-in ones (at most 10 s each). |

Each save profile has its own data folder and so its own progress.

## How it works

The game sends each achievement update through the Xbox services library built into it: a `POST` to `https://achievements.xboxlive.com/users/<user>/achievements/<scid>/update`. Before that it asks the user provider for that request's token, which hands Palmline the request's URL and body. Palmline reads the body as JSON (`{"action":"progressUpdate", ..., "achievements":[{"id":"3","percentComplete":100}]}`). It keeps the highest percentage per number and the time it first reached 100, then the token request fails as before and nothing is sent. The game's saves are never opened: a save loaded with achievements already earned is credited when the game reports them again.

Log lines: `achievements: the title reported progress`, `achievements: unlocked`, `achievements: notice ...`, `achievements: the list opened`, and at the start one line with the count, the keys and the notice settings.

For a later account sync, `palmline_hle::modules::achievements::snapshot()` returns all progress with unlock times. Nothing calls it yet, and no connection is opened.

## For developers

A file `achievements-test.txt` beside `achievements.txt` shows a test notice once per start. It shows 20 seconds after the first in-game tick, or after the number of seconds the file names (`30`). With `list` in the file (`20 list`), the list also opens 8 seconds after the notice and closes 12 seconds later. Nothing is written. Delete the file afterwards.

## Credits

The reading of the update body, the list, the notices and the two chimes follow **Local Achievements by Kindeeer** (https://github.com/Kindeeer, GPL-3.0-or-later). That mod reads the body as larpcity/larp #3313 by zorde23 found, and takes the notice, list and chime design from larpcity/larp #4686 by Lucy (Amzi-01). Palmline draws them in its own menu look. The chimes are Kindeeer's, synthesised for that mod, re-encoded here as Ogg Vorbis. See `NOTICE.md`.
