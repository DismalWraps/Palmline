# Car radio: your own songs as stations

Palmline can play your own music in the game like a radio station: put songs in a folder, get into a vehicle, switch the game's own radio off (or set the radio to play always, and it replaces the game's radio), and your station plays, with DJ announcements and jingles between songs if you add some.

## Folders

The radio folder is `Palmline\data\radio\` (with the bundled `series-s.cmd` / `series-x.cmd` launchers; in general `radio` inside the folder `PALMLINE_DATA_DIR` names, or the folder `PALMLINE_RADIO_DIR` names). Each folder in it is one station, named after the folder:

```text
Palmline\data\radio\
  Night Drive\
    01 First Song.mp3
    Some Album\
      Track 1.flac
      Track 2.flac
    _dj\
      welcome back.mp3
      you are listening to night drive.ogg
    _jingles\
      night drive jingle.wav
  Old School\
    ...
```

- **Songs:** MP3, OGG (Vorbis), FLAC, WAV and M4A/AAC files in the station's folder and in folders below it (an album folder, say). Other files (covers, playlists, text) are passed over.
- **`_dj`** (optional): announcements. One of them is played over the first seconds of a song, the song turned down under the voice, like a DJ talking into the intro.
- **`_jingles`** (optional): jingles, played alone between two songs.
- Files and folders whose names start with `_` or `.` are never songs. A folder without songs is no station.
- Stations are ordered by name. Changes to the folders are seen at the next start of the game.

Without a radio folder, or with no songs in it, nothing changes in the game; the log says so in one line.

## How it plays

- **Like a live station.** Each station keeps running while you are not listening. When you tune in, it is where it would be had it played all along: you join a song in the middle. Songs come in a shuffled order and none repeats until all have played. Songs crossfade (about 2 seconds).
- **DJ and jingles.** After every 2 songs (`PALMLINE_RADIO_DJ_EVERY`) one DJ announcement plays over the next song's start, or a jingle between the songs when the station has no `_dj` folder. A station with both takes turns.
- **When it plays.** By default only while you sit in a vehicle (driving or as a passenger) with the game's own radio switched off. Set to play **always** (`F1` > Mod settings, or `PALMLINE_RADIO_GAME_RADIO=any`), it replaces the game's radio: while a station of yours is picked in a vehicle, the game's radio is switched off whenever it comes on (also when you pick a station on the game's radio wheel), and when you switch your radio off (`.` to off, `F1` > Mods, or back to the default), the game's radio comes back on as the game had it; if you had left the vehicle meanwhile, it comes back when you get into that vehicle again. A vehicle whose radio was off stays off. It fades out and pauses with the game's pause menu, the map, a loading screen, and the F1 menu when that pauses the game; it fades out when you leave the vehicle or turn the game's radio on, and the station runs on meanwhile.
- **Same loudness.** Every song is brought to about the same loudness: from its ReplayGain tag when it has one, otherwise measured once in the background (the first start with many new songs takes a while for that; songs play meanwhile, some a little louder or softer). The results are kept in `.gains.tsv` in the radio folder.
- **Sound output.** The radio plays on Windows' default sound output, beside the game's own sound, and follows a change of the default device.

## On the game's radio wheel

With `PALMLINE_RADIO_IN_MENU=1` your radio is not a sound of its own beside the game's but one more station on the game's own radio wheel, next to the game's stations, the way a community mod puts a music streaming app there:

- **Picked on the wheel.** Open the radio wheel in a vehicle as usual: the station is at the wheel's end, named after the station of yours that plays (`Palmline Radio` until one has played), with Palmline's own icon (VI before a sunset; with `PALMLINE_RADIO_WHEEL_ICON=0`, or where it cannot go up, the icon of one of the game's stations). Pick it like any other; pick another station or "off" to leave it.
- **Through the game's audio.** It plays from the car's speakers like the game's stations: with the game's radio volume, the car's sound, quieter from outside the car, paused with the game. Songs come out about as loud as the game's own (both at about -14 LUFS). The Volume row and `PALMLINE_RADIO_VOLUME` do not apply here; "Plays" ("always") neither: the game's radio is never switched off, ours is one of its stations.
- **Song lines.** The wheel shows the song's title and artist (from the file's tags; the title is the file's name without them) as it does for the game's songs.
- **Which of your stations.** The wheel has one station for the whole radio folder; `.` (the key) picks which of your stations it plays: station 1, 2, ..., then station 1 again (there is no "off": the wheel switches it off). The card in the corner says which, as without the switch.
- **A live station.** As before: each of your stations runs on while you are not listening. A radio in the world that the game tunes to the station, or the car you got out of while it still plays, plays it too.

The switch is read at the start: set it in `Palmline\bin\launch.ps1` (`$env:PALMLINE_RADIO_IN_MENU = '1'`) or put `radio_in_menu=1` in `menu_style.ini`. The car radio itself still has to be on (`PALMLINE_RADIO`, `F1` > Mods); turned off there while the game runs, the station stays on the wheel and is silent.

Where it cannot go in (another game build; the game's code not as expected; the community mod `vi_radio` loaded, which does the same for its own station), the radio plays on Palmline's own output as without the switch, and one log line says why.

How it works, in short: at the start Palmline takes over three small functions of the game (two that say which text the wheel shows for a song, one that looks a text up) and the first function of the game's wave players (which decode the radio's songs a mixer tick at a time). Once the game's radio has its stations, a copy of one of the game's stations that is not playing anything is added at the wheel's end, given the wheel row (name and icon) of a station that is not on the wheel. The game then plays a song of the copied station on it, as it would; after each mixer tick of that song its sound is written over with 256 frames of yours, raised by the song's headroom (which the game takes off again). The station's name and the song lines are texts of Palmline's that the game's text lookup gives out for the row's and the song's text keys. The icon: the row keeps the icon key of the station whose row it took (a station that is not on the wheel); when the wheel first shows the row, the game loads that icon into one of its texture slots, and Palmline puts a texture of its own there instead, made by the game's own texture function over Palmline's pixels (256 x 256, built into the program: `apps/palmline/assets/radio/wheel-icon.rgba`, converted once from `wheel-icon.png` by `tools/icon/wheel_icon.py`). When the game lets go of the slot (loading a save does), a new one goes up the next time the icon loads. If anything is not as expected, the row gets the borrowed icon back for the rest of the run and one log line says why.

## The key

**`.`** (the period key) picks the next station: station 1, station 2, ..., off, station 1 again. The station's name shows for a few seconds on a card in the bottom left corner, drawn like the game's own menus (the plum card with a pink edge that the F1 menu and the benchmark use), and the song's title (from its tags, else its file name) whenever a new song begins. In the default mode with the game's radio on, the name shows with a reminder to switch the game's radio off.

The key is taken from the game while the radio runs, and does nothing while the F1 or F2 menu is open. Set another with `PALMLINE_RADIO_KEY` (key names as in `controls.ini`: `F10`, `N`, `Period`, `0xBE`). The controller has no radio button.

The last station picked is remembered across starts (`.state` in the radio folder); the first time, it is the first station.

## In the F1 menu

`F1` > **Mods** lists the car radio under *Built into Palmline*: `Enter` turns it off or on at once. Off, it does not run at all: no sound, nothing shown, and `.` goes back to the game. On again, it reads the radio folder anew and starts where its stations would be.

Its settings are on `F1` > **Mod settings**, under *Car radio*:

| Row | Values | Default |
|---|---|---|
| Stations | the radio folder and how many stations it has (shown only) | |
| Volume | 0 % to 100 % by 5 | 70 % |
| DJ or jingle | never, after every song, every 2 to 10 songs | every 2 songs |
| Next station key | `.` and other keys the game's keyboard controls leave free | `.` |
| Plays | while the game's radio is off, always (replaces the game's radio) | while the game's radio is off |

Each change applies at once (a new DJ count from the next song on) and is kept in the menu's own file, `menu_style.ini` beside `settings.ini` (`radio`, `radio_volume`, `radio_dj_every`, `radio_key`, `radio_game_radio`). A variable below goes first: its row then shows its value and the variable, and is not changed in the menu.

## Switches

| Variable | Values | Default | What it does |
|---|---|---|---|
| `PALMLINE_RADIO` | `0`, `1` | `1` | `0` turns the car radio off altogether. |
| `PALMLINE_RADIO_DIR` | a folder | `<data folder>\radio` | Where the stations are. |
| `PALMLINE_RADIO_KEY` | a key name | `.` | The key that picks the next station. |
| `PALMLINE_RADIO_DJ_EVERY` | `0` to `100` | `2` | A DJ announcement or jingle after this many songs; `0` never. |
| `PALMLINE_RADIO_VOLUME` | `0` to `100` | `70` | The radio's volume. |
| `PALMLINE_RADIO_GAME_RADIO` | `off`, `any` | `off` | `any` ("always") replaces the game's radio: your station plays in any vehicle and the game's radio is switched off meanwhile, and on again once yours is off. |
| `PALMLINE_RADIO_IN_MENU` | `0`, `1` | `0` | `1` puts the radio on the game's radio wheel as one station ([above](#on-the-games-radio-wheel)). Read at the start. |
| `PALMLINE_RADIO_WHEEL_ICON` | `0`, `1` | `1` | With `PALMLINE_RADIO_IN_MENU=1`: `0` leaves the wheel row with the icon of one of the game's stations instead of Palmline's own. Read at the start (also `radio_wheel_icon=0` in `menu_style.ini`). |

These go first over the F1 menu's choices. To set one with the bundled launchers, add it after the cleanup block in `Palmline\bin\launch.ps1`, e.g. `$env:PALMLINE_RADIO_VOLUME = '50'`; for all but the folder the F1 menu is the simpler way.

## Limits

- Game build 1.0.2.1 only: the radio reads where the game keeps the player's vehicle and its radio switch, and those places are known for that build. With another build the key shows "Car radio: not available for this game build".
- The radio is not part of the game's own mix: it does not get quieter in cutscenes or under dialogue, and has no in-car muffling. On the game's radio wheel (`PALMLINE_RADIO_IN_MENU=1`) it is.
- On the wheel: one station for all of yours (not one per folder), with one icon for all of them (Palmline's own, not your stations' covers); the controller has no button for the next of your stations (the key only).
- On Linux the game's Windows build runs under Wine or Proton, where the radio's Windows sound output works as it is.

## In the log

`radio: N stations in ...` at the start (with `heard as one station on the game's radio wheel` when the switch is in), `radio: on the game's radio wheel (PALMLINE_RADIO_IN_MENU): hooks in` or `radio: not on the game's radio wheel (...)`, `radio: our station joined the game's radio wheel (slot N of M, ...)` a few seconds into the game, `radio: the wheel's name and song lines of our station are ours from now on (...)`, `radio: our own icon for our station's wheel row is ready` at the start and `radio: our own icon is on the wheel (slot entry ...)` the first time the wheel shows it (`radio: our own wheel icon is off ...` when it cannot, with the reason; `radio: the game released the icon's slot; ...` after a save is loaded), `radio: the game plays our station on its radio` / `radio: the game stopped playing our station (blocks ..., underruns ..., ...)`, `radio: game state: ...` when you get in or out of a vehicle or switch the game's radio, `radio: the game's radio switched off ...` / `... on again ...` when "always" replaces it, `radio: "<station>": <song>` for each song, and `radio: playing on "<device>"` when the sound output opens.
