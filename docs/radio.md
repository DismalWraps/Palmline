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
- **`_jingles`** (optional): jingles, played over the change from one song to the next.
- Files and folders whose names start with `_` or `.` are never songs. A folder without songs is no station.
- Stations are ordered by name. Changes to the folders are seen at the next start of the game.

Without a radio folder, or with no songs in it, nothing changes in the game; the log says so in one line.

## How it plays

- **Like a live station.** Each station keeps running while you are not listening. When you tune in, it is where it would be had it played all along: you join a song in the middle. Songs come in a shuffled order and none repeats until all have played. Songs always crossfade (about 3 seconds, at an even loudness), whatever order they come in; there is never a silence between two songs. The silence at the start and end of a file (under -45 dBFS for at least 0.3 s; up to 10 and 30 seconds) is left out, measured on the sound as it plays; a fade-in or a quiet intro is music and stays. A quiet outro (12 dB or more under the song's own level for at least 4 seconds up to the file's end) is where the song ends for the change: the next song crossfades in over its first 3 seconds. The log says per change where the old song ended and what was left out of it.
- **DJ and jingles.** After every 2 songs (`PALMLINE_RADIO_DJ_EVERY`) one DJ announcement plays over the next song's start, or a jingle over the change when the station has no `_dj` folder (the songs turned down under it, the next song coming up under its end). A station with both takes turns.
- **When it plays.** By default only while you sit in a vehicle (driving or as a passenger) with the game's own radio switched off. Set to play **always** (`F1` > Mod settings, or `PALMLINE_RADIO_GAME_RADIO=any`), it replaces the game's radio: while a station of yours is picked in a vehicle, the game's radio is switched off whenever it comes on (also when you pick a station on the game's radio wheel), and when you switch your radio off (`.` to off, `F1` > Mods, or back to the default), the game's radio comes back on as the game had it; if you had left the vehicle meanwhile, it comes back when you get into that vehicle again. A vehicle whose radio was off stays off. It fades out and pauses with the game's pause menu, the map, a loading screen, and the F1 menu when that pauses the game; it fades out when you leave the vehicle or turn the game's radio on, and the station runs on meanwhile.
- **Same loudness.** Every song is brought to about the same loudness: from its ReplayGain tag when it has one, otherwise measured once in the background (the first start with many new songs takes a while for that; songs play meanwhile, some a little louder or softer). The results are kept in `.gains.tsv` in the radio folder.
- **Sound output.** The radio plays on Windows' default sound output, beside the game's own sound, and follows a change of the default device.

## Spoken DJ

A station can have a DJ voice that speaks between the songs. The voice comes from [Piper](https://github.com/rhasspy/piper), a text-to-speech program that runs offline on your computer. Nothing is sent anywhere, and the game's own DJ voices and sound files are not used. The DJ is off for every station until you turn it on for one.

- **What it says.** Lines are made from templates and the songs' tags, in English or German:
  - an *intro* over the start of the next song ("Okay, next up: Neon Harbor, by The Night Shift.");
  - a *back-announce* of the song that just played ("Oh, I love that one. Neon Harbor, by The Night Shift.");
  - a *station ident* with the station's name ("Don't touch that dial! It's Palm FM."). Some idents are for the time of day ("Still up? So are we. Palm FM."), taken from the game's clock or, where the game's clock cannot be read, from the computer's.
  
  The lines are written to be spoken: short sentences, a filler now and then ("Alright", "So", "Okay"; in German "So", "Na", "Also"), questions and exclamations, and commas and dashes where a presenter would take a breath. There are 22 to 30 variants of each kind and 8 for each time of day, and the ones heard last are not used again soon. The game's weather is not spoken of: the game's command that tells it is known, but not which of its answers means which weather. Brackets, "feat. ...", "- Remastered 2011", "[Radio Edit]" and the like are taken out of titles before they are spoken. A song without tags is named after its file, without its track number.
- **When it speaks.** It speaks when it is the DJ's turn ("DJ or jingle", every 2 songs by default). Most of the time an intro line is spoken over the next song's intro, with the song turned down under the voice ("Music under the DJ", 9 dB by default) and brought back up afterwards. This happens only when the song has a quiet stretch at its start that is long enough for the line. That stretch is found once per song from the song's sound: the time before the voice band (about 300 Hz to 3.4 kHz) comes up clearly and stays up. Otherwise the DJ speaks over the end of the song that is ending: a back-announce of it, starting a few seconds before the crossfade and going on over it, the music turned down under the voice. Lines of the songs are the usual case; an ident or a line of the time of day comes now and then, or when no line of these two songs is ready yet. The DJ always speaks over music, never into a pause, and the music never waits for a line: when nothing is ready, the songs change without one and the DJ's turn goes to the next change. A turn that comes while you do not hear the station (on foot next to a car that plays it, or the station running on while you are away) is not used up either: the first change you hear has it. The log says each time which kind of line was taken and, when no line of the songs was ready, why. A station that also has recorded `_dj` clips uses either at random. Jingles take turns with the DJ as before.
- **Speaking style.** Each kind of line has its own way of speaking: station idents fast and lively, intros energetic, back-announces relaxed. Lines are also made for the times of day: a song's intros bright, plain and calm, its back-announces plain and calm, the idents mostly plain with some bright and some calm ones, and the idents of a time of day in its own mood. The DJ then takes the lines that suit the hour: brighter in the morning and afternoon, calmer and slower late at night (10 pm to 5 am). Each line also gets a small change of pace and pitch of its own (up to 3 %), so that no two sound alike. Piper takes its speaking settings only when it starts, so up to four Pipers run while lines are made (one per style), each at idle priority; they end when the station's lines are made.
- **Broadcast sound.** Each line Piper speaks goes through a short chain before it is kept, so that it sounds like a presenter in a radio studio and not like a bare speech program: a high pass at 90 Hz (no rumble), a little less of the low mids (320 Hz) and a lift where words are clear (3.2 kHz), a compressor (fast, 3.5:1) that keeps the voice even and close, a touch of soft saturation, a tiny dry room (7 % of the sound), and a limiter that holds the peaks 1 dB under full scale with the line at the station's loudness. This is done once a line when it is made, not while it plays, so the radio costs nothing more while you drive. Turn it off with "DJ broadcast sound" in the F1 menu or `PALMLINE_RADIO_DJ_FX=0`; lines are then made anew as Piper speaks them (lines made either way are kept, so switching back is quick).
- **Same loudness.** Each line is measured like the songs and played as loud as the station.
- **Made ahead of time.** When the DJ is turned on for a station, its lines are made in the background, at the lowest priority, with Piper running without a window at idle priority: first the lines of the song playing and of the next songs (the shuffled order is decided a few songs ahead for this), those of the hour first, then the idents, then for each other song three intros, two back-announces and its intro stretch; whenever the station moves on, the next songs come first again. The station plays as before meanwhile, and uses what is ready. The lines are kept in the radio folder's `.dj` folder: one WAV file per line, named after the line's text, the voice and how it was made (its speaking style, the broadcast sound), so changed tags, another voice or another style make new ones. `clips.tsv` keeps each line's length and gain, and `intros.tsv` keeps each song's intro stretch. The first start for a big folder takes a while (about a quarter of a second of processor time per line).
- **Without Piper or a voice**, the station plays exactly as before. The log says why in one line, and so does the "Spoken DJ" row in the F1 menu.

### Piper and the voices

Piper is a program of its own: Palmline starts it and does not contain it. Put it and the voices where the radio looks for them, or name other folders:

```text
Palmline\data\radio\
  _voice\
    piper\            the Piper for Windows (piper.exe with its files), or its folder "piper" in it
    voices\
      en_US-norman-medium.onnx
      en_US-norman-medium.onnx.json
      de_DE-mls-medium.onnx
      de_DE-mls-medium.onnx.json
```

- **Piper:** the Windows build from Piper's releases (`piper_windows_amd64.zip`, version 2023.11.14-2), unpacked. Piper's code is under the MIT licence. The build includes espeak-ng (GPL-3.0-or-later) and ONNX Runtime (MIT). On Linux, use Piper's Linux build in the same place (`piper` instead of `piper.exe`).
- **Voices:** Piper voices (`.onnx` with its `.onnx.json`) from Piper's voice list. The language is read from the start of the file name (`en_...`, `de_...`). Each voice has its own licence, given in its model card. The launcher gets these two:
  - `en_US-norman-medium`, recorded from LibriVox, public domain.
  - `de_DE-mls-medium` (from piper-voices, commit 375a0fe641dea077c2a47b4e9a056d6da521eed3), trained from scratch on the German part of Multilingual LibriSpeech (MLS): CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Credit: "MLS: A Large-Scale Multilingual Dataset for Speech Research" by Vineel Pratap, Qiantong Xu, Anuroop Sriram, Gabriel Synnaeve and Ronan Collobert, https://openslr.org/94/.

  This Piper build needs voices made for Piper 1.0 to 1.2. Newer voices, which say "Requires Piper 1.5 or higher" in their model card, do not work with it.
- **The German voice.** `de_DE-mls-medium` has 236 speakers, people of the MLS recordings, no emotions. When it is in the voices folder, the German DJ speaks with it unless another German voice is picked. All lines are made by one speaker: number 196 unless `PALMLINE_RADIO_DJ_SPEAKER` (or `radio_dj_speaker` in `menu_style.ini`) names another, from `0` to `235`. A number the voice does not have falls back to the default. Lines are made anew for another speaker. The default was picked by measuring eight speakers (no clipping, a middle pace, the widest pitch range), not by listening; samples of those eight are made by the test `mls_speaker_samples`.
- **Voices of earlier versions.** The Thorsten voices (`de_DE-thorsten_emotional-medium`, `de_DE-thorsten-high`) are no longer offered by the launcher: they were fine-tuned from `en_US-lessac`, whose recordings are for research only, so their licence is unclear. If you still have them in the voices folder, they keep working: picked as the German voice, or taken when `de_DE-mls-medium` is not there. The emotional one then speaks by its emotions: bright lines amused or surprised, some plain intros and idents amused, late-night lines now and then sleepy or whispered, the rest neutral. No English voice of that kind has a free licence, so the English DJ gets the speaking styles and the broadcast sound only.
- **Other folders:** `PALMLINE_RADIO_PIPER` names the Piper program or its folder, and `PALMLINE_RADIO_VOICES` names the voices' folder. Alternatively, put `radio_piper = <folder>` and `radio_voices = <folder>` in `menu_style.ini`.

### Turning it on

`F1` > **Mod settings** > *Car radio* has these rows for the DJ:

| Row | Values | Default |
|---|---|---|
| Spoken DJ | how many lines are ready, or why the DJ cannot speak (shown only) | |
| DJ on *station* (one row per station) | off; on, in the game's language; English; Deutsch | off |
| English voice, German voice | the voices of that language found in the voices folder | for German `de_DE-mls-medium` if it is there, else an emotional voice; else the first found |
| Music under the DJ | -6 dB to -12 dB | -9 dB |
| DJ broadcast sound | off, on ([above](#spoken-dj)) | on |
| Hear a DJ line (shown while a station's DJ is on) | intro, back-announce, station ident: picking one plays such a line at once, from the station playing or the first one whose DJ speaks | |

"In the game's language" means Palmline's language (F1 > language), which is the one the game is given: German if that is German, English otherwise. Each change applies at once and is kept in `menu_style.ini` (`radio_dj.<station> = auto|en|de`, `radio_voice_en`, `radio_voice_de`, `radio_duck_db`, `radio_dj_fx`). How often the DJ speaks is the "DJ or jingle" row.

## On the game's radio wheel

With `PALMLINE_RADIO_IN_MENU=1` your radio is not a sound of its own beside the game's but one more station on the game's own radio wheel, next to the game's stations, the way a community mod puts a music streaming app there:

- **Picked on the wheel.** Open the radio wheel in a vehicle as usual: the station is at the wheel's end, named after the station of yours that plays (`Palmline Radio` until one has played), with Palmline's own icon (VI before a sunset; with `PALMLINE_RADIO_WHEEL_ICON=0`, or where it cannot go up, the icon of one of the game's stations). Pick it like any other; pick another station or "off" to leave it.
- **Through the game's audio.** It plays from the car's speakers like the game's stations: with the game's radio volume, the car's sound, quieter from outside the car, paused with the game. Songs come out about as loud as the game's own (both at about -14 LUFS). The Volume row and `PALMLINE_RADIO_VOLUME` do not apply here; "Plays" ("always") neither: the game's radio is never switched off, ours is one of its stations.
- **Song lines.** The wheel shows the song's title and artist (from the file's tags; the title is the file's name without them) as it does for the game's songs.
- **Which of your stations.** The wheel has one station for the whole radio folder; `.` (the key) picks which of your stations it plays: station 1, 2, ..., then station 1 again (there is no "off": the wheel switches it off). The card in the corner says which, as without the switch.
- **A live station.** As before: each of your stations runs on while you are not listening. When the game stops playing the station for more than 2 seconds, the station runs on without you and you join it later as far on as the time that passed (a shorter break carries on where it stood). A radio in the world that the game tunes to the station, or the car you got out of while it still plays, plays it too.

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
| `PALMLINE_RADIO_DJ_VOICE` | `off`, `auto`, `en`, `de` | each station's own (off) | The spoken DJ for every station alike ([above](#spoken-dj)). |
| `PALMLINE_RADIO_PIPER` | the Piper program or its folder | `<radio folder>\_voice\piper` | Where Piper is. |
| `PALMLINE_RADIO_VOICES` | a folder | `<radio folder>\_voice\voices` | Where the Piper voices are. |
| `PALMLINE_RADIO_VOICE_EN`, `PALMLINE_RADIO_VOICE_DE` | a voice's file name without `.onnx` | German `de_DE-mls-medium`, else the first of the language | The voice of each language. |
| `PALMLINE_RADIO_DJ_SPEAKER` | `0` to `235` | 196 | The speaker of a voice of many people (`de_DE-mls-medium`); lines are made anew for another one. Also `radio_dj_speaker` in `menu_style.ini`. |
| `PALMLINE_RADIO_DUCK_DB` | `6` to `12` | `9` | How many dB a song goes down under the DJ's voice (recorded `_dj` clips too). |
| `PALMLINE_RADIO_DJ_FX` | `0`, `1` | `1` | `0` keeps the spoken DJ's lines as Piper makes them, without the broadcast sound. |

These go first over the F1 menu's choices. To set one with the bundled launchers, add it after the cleanup block in `Palmline\bin\launch.ps1`, e.g. `$env:PALMLINE_RADIO_VOLUME = '50'`; for all but the folder the F1 menu is the simpler way.

## Limits

- Game build 1.0.2.1 only: the radio reads where the game keeps the player's vehicle and its radio switch, and those places are known for that build. With another build the key shows "Car radio: not available for this game build".
- The radio is not part of the game's own mix: it does not get quieter in cutscenes or under dialogue, and has no in-car muffling. On the game's radio wheel (`PALMLINE_RADIO_IN_MENU=1`) it is.
- On the wheel: one station for all of yours (not one per folder), with one icon for all of them (Palmline's own, not your stations' covers); the controller has no button for the next of your stations (the key only).
- On Linux the game's Windows build runs under Wine or Proton, where the radio's Windows sound output works as it is.

## In the log

`radio: N stations in ...` at the start (with `heard as one station on the game's radio wheel` when the switch is in), `radio: on the game's radio wheel (PALMLINE_RADIO_IN_MENU): hooks in` or `radio: not on the game's radio wheel (...)`, `radio: our station joined the game's radio wheel (slot N of M, ...)` a few seconds into the game, `radio: the wheel's name and song lines of our station are ours from now on (...)`, `radio: our own icon for our station's wheel row is ready` at the start and `radio: our own icon is on the wheel (slot entry ...)` the first time the wheel shows it (`radio: our own wheel icon is off ...` when it cannot, with the reason; `radio: the game released the icon's slot; ...` after a save is loaded), `radio: the game plays our station on its radio` / `radio: the game stopped playing our station (blocks ..., underruns ..., ...)`, `radio: game state: ...` when you get in or out of a vehicle or switch the game's radio, `radio: the game's radio switched off ...` / `... on again ...` when "always" replaces it, `radio: "<station>": <song>` for each song, and `radio: playing on "<device>"` when the sound output opens. With the spoken DJ on: `radio: the DJ speaks on "<station>" (auto), ...` at the start, `radio: "<station>": the DJ has N lines in en (<voice>) ready (...)` when the background has made them, `radio: "<station>": DJ: <line>` for each line spoken, and `radio: "<station>": the DJ does not speak (<why>); the station plays as before` once when Piper or a voice is missing.
