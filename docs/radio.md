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

These go first over the F1 menu's choices. To set one with the bundled launchers, add it after the cleanup block in `Palmline\bin\launch.ps1`, e.g. `$env:PALMLINE_RADIO_VOLUME = '50'`; for all but the folder the F1 menu is the simpler way.

## Limits

- Game build 1.0.2.1 only: the radio reads where the game keeps the player's vehicle and its radio switch, and those places are known for that build. With another build the key shows "Car radio: not available for this game build".
- The radio is not part of the game's own mix: it does not get quieter in cutscenes or under dialogue, and has no in-car muffling.
- On Linux the game's Windows build runs under Wine or Proton, where the radio's Windows sound output works as it is.

## In the log

`radio: N stations in ...` at the start, `radio: game state: ...` when you get in or out of a vehicle or switch the game's radio, `radio: the game's radio switched off ...` / `... on again ...` when "always" replaces it, `radio: "<station>": <song>` for each song, and `radio: playing on "<device>"` when the sound output opens.
