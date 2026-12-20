# Modding Palmline

Palmline loads two kinds of mods:

- **SDK mods**: a folder `mods\<id>\` with a manifest `mod.toml`, a DLL built
  against Palmline's mod ABI, and its source (or an address of it).
- **Legacy mods**: flat `.dll`/`.asi` files directly in `mods\`, without a
  manifest, as Palmline always loaded them. They load only after the player
  confirmed them once in the launcher, because their source is unknown.

Status of this build:

| Part | State |
|---|---|
| Mod ABI 1.0 (`palmline_mod.h`, `palmline-mod-abi`) | done |
| Mod ABI 1.1: `phone_message`, a message in the game's own notice (section 5.1) | in the build, to be checked in game |
| Mod ABI 1.2: `draw`, shapes and text a mod draws over the game each tick (section 5.1) | in the build, tested without the game; to be checked in game |
| Mod ABI 1.3: `vehicle_wheels`, a vehicle's wheels and tyres read from the game, and `hud_hidden`, why the game's HUD is away (section 5.1) | in the build, tested without the game; to be checked in game |
| Mod ABI 1.4: `vehicle_gears`, a vehicle's gear read from its gearbox, and each wheel's own damage in `PlmWheel` (section 5.1) | in the build, tested without the game; to be checked in game |
| Rust SDK (`palmline-sdk`) with a mock host for tests | done |
| Example mod `hello` | done, tested against the mock host |
| Manifests, the licence and source rule, load order with `requires`, `.disabled\`, quarantine | done (`palmline-modhost`) |
| The host side of the ABI (`palmline_modhost::runtime`): the host table, ticks, events, actions, settings, storage, the watchdog, quarantine after a fault, the entity table, the queue for other threads, crash blame | done, tested without the game |
| Script commands after the in-game tick (`PALMLINE_MOD_TICK`, a developer switch) | the reading commands checked in game (2026-12-09: the right values, on the update thread, the position following the player); the clock's minute, which replaced the game timer in its line, and `write` (`SET_CLOCK_TIME`) to be checked in game |
| Legacy files with the one-time confirmation | done |
| `palmline.exe mods list --json`, `mods check` | done |
| Running SDK mods in the game (section 7): the host started by `palmline.exe run` when an SDK mod is ready, its tick after the in-game tick, `PLM_EVENT_GAME_READY`, the game API (`cmd_call` over the verified commands, `player_ped`, `entity_position`, `key_down`), slots and the menu running actions, a crash naming and quarantining the mod | in the build, to be checked in game; `sdk_mods_run` in `mods list --json` is `true` |
| `entity_set_position` | in the build through `SET_ENTITY_COORDS` (verified against the executable's bytes, not yet called in game) |
| File overrides (section 8): game files replaced from `mods\<mount>\...` and streamed assets from `mods\stream\` (VISE's layout), build 1.0.2.1 | in the build, to be checked in game; nothing is placed without such files, `PALMLINE_FILE_OVERRIDES=0` turns it off |
| The Raxu menu's data files (section 9): model names, vehicles, peds, weapons, animals made from the game on the player's PC, once per game build | in the build, to be checked in game; on, `PALMLINE_RAXU_DATA_MAKE=0` turns it off |
| The F2 menu (the trainer's pages), the Mods, Mod hotkeys and Mod settings tabs in F1, `hotkeys.toml`, the Alt+Num1..9 slots, RB + D-pad Left on a pad | in the build, to be checked in game; on (also with no mods folder: an empty Mods tab), `PALMLINE_MOD_MENU=0` turns it off |

Everything here is GPL-3.0-or-later.

---

## 1. Folders

Palmline looks for mods in these folders, in this order:

| Role (`mods list`) | Folder |
|---|---|
| `package` | `Palmline\mods\`, the package's own; the launcher manages this one. With `palmline.exe` at the package's root (as packages ship it) it is the `mods\` beside `palmline.exe`; with `palmline.exe` in a folder named `bin\` it is the `mods\` in the folder above `bin\` |
| `exe` | only when `palmline.exe` is in `bin\`: `Palmline\bin\mods\`, beside it. Otherwise the folder beside `palmline.exe` is the `package` one and is listed once |
| `user` | `%LOCALAPPDATA%\palmline\mods\`, outside the package |

A folder above the package is never looked in. `hotkeys.toml` is read from
and written to the first folder; `order.toml` is taken from the first folder
that has one (the package's when it has one); `quarantine.toml` is the one
in the folder the mod lies in, for the launcher's mods the package's.
None of these folders has to exist: Palmline makes none of them, except
the first when F1's Mod hotkeys tab writes `hotkeys.toml` (a slot bound).

```text
Palmline\mods\
  hello\                     an SDK mod: folder name = id
    mod.toml
    hello.dll
    src\                     its source (or a `source` address in mod.toml)
    settings.toml            the mod's settings (written by the menu/launcher)
    store\                   the mod's own data
  .disabled\                 anything moved here is not loaded (SDK and legacy alike)
  legacy-confirmed.toml      the player's confirmations of legacy files (written by the launcher)
  order.toml                 the player's load order (written by the launcher, optional)
  quarantine.toml            mods that faulted, crashed or hung (written by Palmline)
  hotkeys.toml               the nine hotkey slots (written by F1 > Mod hotkeys; only in the first folder)
  ViceHook.dll, *.asi, *.dll legacy flat mods
  bbc\                       the data of BBC mod ABI mods (below)
  common\, platform\, stream\ ... game files replaced in place (file overrides, section 8)
```

- A subfolder without `mod.toml` is not a mod (ViceHook plugins keep data
  folders beside them). Folders whose name starts with `.` are skipped.
- `PALMLINE_NO_MODS=1` starts without any mod.

### Mods of the BBC mod ABI

Third-party mods using the BBC mod ABI (for example VISF) are flat DLLs
that export `bbc_mod_init(base: usize, tls_index: u32)` (C calling
convention). Their own packages start them through an `xinput1_4.dll`
proxy; Palmline needs no proxy and writes nothing into the game folder:

- The DLL lies in a mods folder (for VISF `mods\bbc_mods.dll`) and loads
  as a legacy file, after the player's one-time confirmation. Leave the
  package's `xinput1_4.dll` out.
- Palmline calls `bbc_mod_init` once per such DLL, in load order, with the
  title's image base and the TLS index Windows gave the image, after all of
  its own hooks and right before the title's first instruction (where the
  proxy calls it). The log says so in one line per DLL
  (`BBC mod ABI: bbc_mod_init(...) of <file>`).
- A start of the mod's own, which re-routes the host program's
  `LoadLibraryExW` import as it loads, is undone as it loads (the log says
  so): only Palmline starts it, and the mod's own start would load the other
  DLLs of the folder above palmline.exe without the player's confirmation.
- Their data lies in `bbc\` beside the DLL. For VISF: `bbc\intimacy\packs\<pack>\`
  (its animation packs; its package has them in `mods\intimacy\packs\`),
  `bbc\intimacy-keys.ini` and `bbc\mods.ini` (its switches; both written by
  the mod). Palmline tells the mod so through `BBC_MODS_INI`,
  `BBC_INTIMACY_KEYS_INI` and `BBC_INTIMACY_PACKS`, unless they are set
  already, and makes `bbc\` if it is not there. `bbc\` is no mount of the
  file overrides. VISF writes its log to
  `logs\visf.log` beside `palmline.exe` (beside `bin\` when `palmline.exe` is
  in `bin\`).
- VISF runs by default: its main switch (`intimacy.enabled` in
  `bbc\mods.ini`) is off in the mod unless the file turns it on, so Palmline
  sets the mod's own variable `BBC_MOD_INTIMACY=1` before the call unless it
  is set already. The mod reads `mods.ini` after the variable: a `0` there
  (the player's, from F1 > Mod settings or the launcher) keeps it off. The
  log says which (`BBC mod ABI: BBC_MOD_INTIMACY=1: the main switch is on
  unless ... says 0 (it says: ...)`).
- Their settings are on F1 > Mod settings, a section for each such DLL
  (below, "Mod settings"). The mod's own settings screen does not come up
  under Palmline.
- `PALMLINE_BBC_MODS=0` leaves the calls out (the DLLs still load, and do
  nothing).
- Texture patches of such mods are made on copies, never on the game
  folder's files, and the copies replace the originals through the file
  overrides (section 8): the game reads its `.ttpf` texture packs through
  `G:/./data/ttdb/...`, so a copy at `mods\G\data\ttdb\<folder>\<file>.ttpf`
  stands in for it, also for its DirectStorage reads. For VISF:
  `mods\G\data\ttdb\ui\ttdb_ui.ttpf` and `mods\G\data\ttdb\peds\ttdb_peds_1_3.ttpf`
  (its patchers write such a copy with `--patch-copy <game folder> <copy>`;
  845 MB and 966 MB). Checked in game with an unchanged copy of `ttdb_ui.ttpf`.

---

## 2. The licence and source rule

Palmline loads no mod without its source.

- **SDK mods** must name, in `mod.toml`,
  - `license`: an SPDX licence expression that a GPL-3.0 work may take in, and
  - `source`: an `http(s)://` address of the source, **or** ship the source in
    the mod's folder: a non-empty `src\` or `source\`, or a `source.zip`,
    `source.7z`, `source.tar.gz`, `source.tar.xz` or `source.tar.zst`.

  A mod that does not is **refused**, with the reason in Palmline's log and
  in the launcher's Mods tab (`mods list --json`, `problems`).
- **Accepted licences** (ids compare without regard to case):
  GPL-3.0-or-later, GPL-3.0-only, GPL-2.0-or-later (and `GPL-2.0+`),
  LGPL-3.0-only/-or-later, LGPL-2.1-only/-or-later, AGPL-3.0-only/-or-later,
  MIT, MIT-0, X11, BSD-2-Clause, BSD-3-Clause, 0BSD, ISC, Zlib, Apache-2.0,
  MPL-2.0, Unlicense, CC0-1.0, BSL-1.0, Artistic-2.0, NCSA, UPL-1.0.
  - `A OR B` is accepted when either side is; `A AND B` when both are;
    `A WITH <exception>` when `A` is and the exception is one that only adds
    permissions (Classpath-exception-2.0, LLVM-exception, GCC-exception-3.1, ...).
  - **Refused:** GPL-2.0-only (and the bare `GPL-2.0`), `LicenseRef-...`, any
    id not on the list, anything that is not an SPDX expression.
  - A mod built with `palmline-sdk` links GPL-3.0-or-later code, so the mod as
    a whole is GPL-3.0-or-later in any case.
- **Legacy files** (flat `.dll`/`.asi`, no manifest) load only after the
  player confirmed them once in the launcher, which says that their source is
  unknown. (The built-in mod menu by Raxu is no legacy file: it is part of the
  package, built from its source, and loaded from `builtin\raxu-menu\`; see
  section 6.) The confirmation is of the file's **SHA-256**: a changed file
  needs confirming again. Recorded in `mods\legacy-confirmed.toml`:

  ```toml
  # Written by the Palmline launcher.
  format = 1

  [[confirmed]]
  file = "ViceHook.dll"          # for people; Palmline matches the hash
  sha256 = "3a7bd3e2360a3d29eea436fcfb7e44c735d117c42d1c1835420b6b9942dd4f1b"
  ```

  Every `legacy-confirmed.toml` in the mods folders counts. Until the
  launcher's Mods tab writes it, a player can write it by hand
  (PowerShell: `Get-FileHash .\mods\ViceHook.dll` gives the SHA-256).
- **ViceHook** loads every `.asi` beside it itself. So ViceHook is loaded only
  when every `.asi` beside it is confirmed; otherwise it is held back
  (`held-back`) and Palmline loads the confirmed `.asi` itself, as it does when
  ViceHook fails to load.

---

## 3. The manifest `mod.toml`

```toml
[mod]
id = "hello"                    # required: a-z 0-9, words joined by single '-', at most 64; = the folder name
name = "Hello"                  # required: at most 100 bytes
version = "0.1.0"               # required: semantic version
description = "..."             # optional: at most 500 bytes
authors = ["..."]               # optional: at most 16
license = "GPL-3.0-or-later"    # required: see section 2
source = "https://..."          # required unless the source is in the folder
kind = "native"                 # "native" (default); "lua" is planned and refused for now
entry = "hello.dll"             # required: a DLL in the folder that exports palmline_mod_v1
abi = "1.0"                     # required: the ABI the mod was built for (major must match, minor <= the host's)
game = ["1.0.2.1"]              # the game builds it was made for (recorded; checked by the mod host later)
update_url = "https://..."      # optional, https only; used only after the player allows it

[load]
after = ["other-mod"]           # ordering only: ids that are not there are ignored
before = []
requires = ["menu-lib"]         # must load, and loads first; without it this mod does not load
conflicts = ["rival-mod"]       # never loaded together: the later one is left out

[actions]                       # for the hotkey list before the game runs: id (a-z 0-9 _) = label
greet = "Say hello"

[settings.greeting]             # the settings schema the menu and launcher render
type = "string"                 # string | int | float | bool | choice
default = "Hello"
label = "What the mod says"
# choices = ["a", "b"]          # for type = "choice"
# min = 0, max = 10             # for numbers

[files]                         # optional: SHA-256 of files; a mismatch refuses the mod
"hello.dll" = "..."
```

- Unknown keys are warnings, not errors (a newer manifest still loads).
- The manifest is at most 64 KiB.

### Load order

1. Legacy files first, folder by folder, by file name, as always.
2. SDK mods in a topological order of `after`/`before`/`requires`, ties by id.
3. `order.toml` (`order = ["id", ...]`, written by the launcher) wins where the
   mods' own rules allow it; an entry they overrule is reported
   (`order-overruled`) and ignored. Unknown ids are reported (`order-unknown-id`).
4. Mods whose `after`/`before`/`requires` form a cycle are all left out (`cycle`).
5. A mod whose `requires` names a mod that does not load (not installed,
   disabled, refused, quarantined, in a cycle or a conflict, or itself
   missing one) is left out (`missing-requirement`).
6. A `conflicts` pair: the mod later in the order is left out (`conflict`).
7. The same id in a later folder is a `duplicate`; so is a legacy file name
   seen in an earlier folder.

Enable/disable is moving a mod's folder or file into `mods\.disabled\` and
back; nothing else records it.

### Quarantine

Native mods run in the game's process; a mod that crashes takes the game
with it. So that it does not happen twice unasked, Palmline writes a mod
into `quarantine.toml` in the mods folder it lies in when

- it reports a fault (the SDK does on a panic in any callback),
- the game crashes in the mod's code or while one of its callbacks runs,
- a callback blocks the game for more than 5 s (the watchdog writes the
  entry while the callback still runs, so it holds even when the game
  has to be ended), or
- a callback that took that long returns (the mod is also turned off for
  the session).

```toml
# Written by Palmline: ...
format = 1

[[quarantined]]
id = "crashy"
sha256 = "..."                  # of its entry DLL then: a new build of the mod is not held
reason = "it faulted: panic in tick: ..."
```

At the next start the mod is `quarantined` and does not load (nor do the
mods that require it). Removing its entry, or the file, lets it load again;
F1's Mods tab offers that (Enter on the mod), the launcher's Mods tab will. A callback slower
than 2 ms is logged (the first five of each mod).

---

## 4. `palmline.exe mods list --json`

```text
palmline.exe mods list [--json] [--dir <folder>]
palmline.exe mods check <mod folder> [--json]
```

- `mods list` reports every mod in the mods folders and what becomes of it
  at the next start. Without `--json` it prints a table. `--dir` looks only
  in that folder (taken as the package's). It writes nothing.
- `mods check` checks one SDK mod's folder (manifest, licence and source,
  entry DLL and its export, pinned files) and exits with an error when the
  mod would be refused. Use it before you ship a mod.

The JSON is UTF-8 on standard output. **Format 1** is stable: fields are only
added within it; a change to an existing field raises `format`.

### Top level

| Field | Type | Meaning |
|---|---|---|
| `format` | int | `1` |
| `palmline_version` | string | the runtime's version |
| `abi` | string | the mod ABI the runtime offers, `"1.4"` |
| `sdk_mods_run` | bool | whether the next start runs the SDK mods that are `ready`: `true`, unless `PALMLINE_NO_MODS` is `1` or `sdk` (or not on Windows) |
| `no_mods` | bool | `PALMLINE_NO_MODS=1` is set: the next start loads no mod |
| `folders` | array | `{path, role, exists}`; `role` is `package`, `exe` or `user` |
| `confirmations` | array of strings | the `legacy-confirmed.toml` files read |
| `order_file` | string or null | the `order.toml` followed |
| `problems` | array | problems of no single mod (see below) |
| `mods` | array | every mod found: legacy files in load order, then SDK mods in load order, then those that do not load, then disabled ones |

### A mod

| Field | Type | Meaning |
|---|---|---|
| `id` | string | the manifest's id; a legacy file's name |
| `kind` | string | `native`, `lua`, `unknown` (manifest unreadable), `legacy-dll`, `legacy-asi` |
| `state` | string | see below |
| `load_position` | int or null | 1-based over legacy and SDK mods; null when not loaded (or loaded by its plugin host) |
| `folder` | string | the mods folder it was found in |
| `folder_role` | string | `package`, `exe`, `user` (show `user` as "outside the package") |
| `path` | string | the mod's folder, or the legacy file |
| `file` | string or null | the entry DLL or the legacy file's name |
| `sha256` | string or null | of the entry DLL or the legacy file, lower-case hex |
| `source_known` | bool | a `source` address or the source in the folder; always `false` for legacy files |
| `source_in_folder` | bool | the source ships in the folder |
| `host` | string or null | for `left-to-host`: the plugin host's file name |
| `conflicts_with` | string or null | for `conflict`: the loaded mod it conflicts with |
| `cycle` | array of strings | for `cycle`: every mod of the cycle |
| `missing` | string or null | for `missing-requirement`: the required mod that does not load |
| `manifest` | object or null | the manifest as read (below); null for legacy files |
| `problems` | array | `{code, severity, message}`; `severity` is `error` or `warning` |

`manifest`: `name`, `version`, `description` (or null), `authors`, `license`,
`source` (or null), `kind`, `entry` (or null), `abi` (or null), `game`,
`update_url` (or null), `after`, `before`, `requires`, `conflicts`, `actions`
(`[{id, label}]`), `settings` (`[{key, type, default, label, choices, min, max}]`).

### States

| `state` | Loads | Meaning |
|---|---|---|
| `ready` | yes | Legacy: Palmline loads it. SDK: it passed every check and has its place; the mod host starts it (while `sdk_mods_run` is true) |
| `left-to-host` | yes | a legacy `.asi` that ViceHook beside it loads |
| `needs-confirmation` | no | a legacy file the player has not confirmed (or that changed since) |
| `held-back` | no | a plugin host with an unconfirmed `.asi` beside it |
| `refused` | no | the manifest, licence, source or entry is not acceptable: see `problems` |
| `conflict` | no | left out for a `conflicts` entry |
| `cycle` | no | its `after`/`before`/`requires` form a cycle |
| `missing-requirement` | no | it requires a mod that does not load |
| `quarantined` | no | it faulted, crashed or hung last time (`quarantine.toml`) |
| `duplicate` | no | the same id or file name in an earlier folder |
| `disabled` | no | in `mods\.disabled\` |

### Problem codes

Errors (the mod does not load): `manifest-unreadable`, `manifest-syntax`,
`manifest-field`, `id-not-folder`, `license-missing`, `license-invalid`,
`license-not-compatible`, `source-missing`, `source-url-invalid`,
`kind-not-supported-yet`, `entry-invalid`, `entry-not-found`,
`entry-no-export`, `abi-invalid`, `abi-major-unsupported`,
`abi-minor-too-new`, `file-hash-mismatch`, `file-unreadable`,
`legacy-not-confirmed`, `legacy-host-held`, `duplicate-id`, `load-cycle`,
`conflict`, `missing-requirement`, `quarantined`.

Warnings: `unknown-key`, `duplicate-file`, `order-overruled`; at the top
level `confirmations-unreadable`, `order-unreadable`, `order-unknown-id`.

The `message` is English, for the log; launchers translate by `code`.

### Sample

`palmline mods list --json --dir mods`, run in a folder whose `mods\` holds
the example mod (with `hello.dll` and its `src\`), a flat `fps-overlay.dll`
nobody confirmed yet, and `closed-tool\`, whose manifest names a closed
licence and no source:

```json
{
  "format": 1,
  "palmline_version": "0.1.0",
  "abi": "1.0",
  "sdk_mods_run": true,
  "no_mods": false,
  "folders": [
    {
      "path": "mods",
      "role": "package",
      "exists": true
    }
  ],
  "confirmations": [],
  "order_file": null,
  "problems": [],
  "mods": [
    {
      "id": "fps-overlay.dll",
      "kind": "legacy-dll",
      "state": "needs-confirmation",
      "load_position": null,
      "folder": "mods",
      "folder_role": "package",
      "path": "mods\\fps-overlay.dll",
      "file": "fps-overlay.dll",
      "sha256": "e5246c44e932ee6f63b288b4fba4ee35f998d012c1f168ac1c218589cb9208e1",
      "source_known": false,
      "source_in_folder": false,
      "host": null,
      "conflicts_with": null,
      "cycle": [],
      "missing": null,
      "manifest": null,
      "problems": [
        {
          "code": "legacy-not-confirmed",
          "severity": "error",
          "message": "a mod without manifest, its source unknown: it loads only after the player confirms it once in the launcher"
        }
      ]
    },
    {
      "id": "hello",
      "kind": "native",
      "state": "ready",
      "load_position": 1,
      "folder": "mods",
      "folder_role": "package",
      "path": "mods\\hello",
      "file": "hello.dll",
      "sha256": "3050fd4ab05ccdf6c4b1df65f847dbeec60d0e5361ac3bc7819bbd8a63256dcb",
      "source_known": true,
      "source_in_folder": true,
      "host": null,
      "conflicts_with": null,
      "cycle": [],
      "missing": null,
      "manifest": {
        "name": "Hello",
        "version": "0.1.0",
        "description": null,
        "authors": [
          "The Palmline contributors"
        ],
        "license": "GPL-3.0-or-later",
        "source": null,
        "kind": "native",
        "entry": "hello.dll",
        "abi": "1.0",
        "game": [
          "1.0.2.1"
        ],
        "update_url": null,
        "after": [],
        "before": [],
        "requires": [],
        "conflicts": [],
        "actions": [
          {
            "id": "greet",
            "label": "Say hello"
          },
          {
            "id": "lift",
            "label": "Lift the player by 5 m"
          }
        ],
        "settings": [
          {
            "key": "greeting",
            "type": "string",
            "default": "Hello",
            "label": "What the mod says",
            "choices": [],
            "min": null,
            "max": null
          }
        ]
      },
      "problems": []
    },
    {
      "id": "closed-tool",
      "kind": "native",
      "state": "refused",
      "load_position": null,
      "folder": "mods",
      "folder_role": "package",
      "path": "mods\\closed-tool",
      "file": "closed_tool.dll",
      "sha256": null,
      "source_known": false,
      "source_in_folder": false,
      "host": null,
      "conflicts_with": null,
      "cycle": [],
      "missing": null,
      "manifest": {
        "name": "Closed tool",
        "version": "1.0.0",
        "description": null,
        "authors": [],
        "license": "LicenseRef-Proprietary",
        "source": null,
        "kind": "native",
        "entry": "closed_tool.dll",
        "abi": "1.0",
        "game": [],
        "update_url": null,
        "after": [],
        "before": [],
        "requires": [],
        "conflicts": [],
        "actions": [],
        "settings": []
      },
      "problems": [
        {
          "code": "license-not-compatible",
          "severity": "error",
          "message": "mod.license: not compatible with GPL-3.0 (or not known to be): LicenseRef-Proprietary; name an SPDX licence a GPL-3.0 work may take in, such as GPL-3.0-or-later or MIT"
        },
        {
          "code": "source-missing",
          "severity": "error",
          "message": "the mod names no source address (mod.source) and ships no source (src\\, source\\ or source.zip); Palmline loads no mod without its source"
        },
        {
          "code": "entry-not-found",
          "severity": "error",
          "message": "closed_tool.dll cannot be read: The system cannot find the file specified. (os error 2)"
        }
      ]
    }
  ]
}
```

---

## 5. The SDK

### 5.1 The ABI (`crates/palmline-mod-abi`)

The C header `crates/palmline-mod-abi/include/palmline_mod.h` and its Rust
mirror. **ABI 1.4** (1.0, then appended entries: `phone_message` in
1.1, `draw` in 1.2, `vehicle_wheels` and `hud_hidden` in 1.3, `vehicle_gears`
in 1.4). Mods built for
an older minor load and run as before.

- **One export:** `const PlmModV1 *palmline_mod_v1(const PlmHostV1 *host, PlmModHandle self);`
  The host calls it once after loading the DLL; the mod returns its info
  (id, version, the ABI it was built for, an unload callback) or NULL to
  decline. Its registrations happen inside this call.
- **`PlmHostV1`** is the host's table of functions, starting with `size`,
  `abi_major`, `abi_minor`, `flags`, Palmline's version and the game's BLAKE3.
  - A **minor** version only appends entries: a mod built for a newer minor
    checks `PLM_HOST_HAS(host, entry)` before calling one.
  - A **major** version is a new export (`palmline_mod_v2`); the host keeps
    offering v1 beside it.
- **Boundary rules:** strings are UTF-8 pointer + length; nothing allocated on
  one side is freed on the other (the host copies); results are `int32`
  (`PLM_OK` 0, negative `PLM_E_*`).
- **Threads:** game calls work only inside callbacks the host runs on the game
  thread (tick, events, actions, queued tasks); elsewhere `PLM_E_WRONG_THREAD`.
  `log`, `report_fault`, settings, storage, `queue` and `phone_message` work
  from any thread; `draw` only on the game thread, as a game call.
- **Faults:** a mod that reports a fault (the SDK does on a panic) is called
  no more this session, its unload callback included.
- **v1.0 offers:** log; report_fault; settings (`mods\<id>\settings.toml`);
  storage (`mods\<id>\store\`); actions (bindable to the Alt+Num slots in
  F1 > Mod hotkeys); events (tick, game ready, session start/end, menu
  open/close, player died/spawned, vehicle enter/leave, cutscene start/end);
  queue; script commands by hash from the host's verified table only;
  the player's ped; entity position get/set; key state.
  Menus, the overlay, mod-to-mod calls and multiplayer come as minor versions.
- **v1.1 adds:** `phone_message(from, text, picture)`: a message in the
  game's own notice, the one the game shows for a named player (title, text,
  picture), not a Palmline overlay. The name is cut to 48 characters, the text
  to 240; `picture` is the game's 64-bit texture hash, 0 for the default.
  It is queued (16 at most: `PLM_E_BUSY`) and shown after a later in-game
  tick; `PLM_E_UNSUPPORTED` on a game build whose notice is not known (only
  1.0.2.1 is). A mod for 1.0 hosts checks `PLM_HOST_HAS(host, phone_message)`.
- **v1.2 adds:** `draw(cmds, n_cmds, text, text_len)`: the mod's shapes for
  this tick, drawn by Palmline's overlay over the presented frame (section
  5.1.1). A mod for older hosts checks `PLM_HOST_HAS(host, draw)`.
- **v1.3 adds:** `vehicle_wheels(vehicle, out)`: a vehicle's wheels as
  the game holds them, `PLM_WHEELS_MAX` (6) `PlmWheel`s by the tyre command's
  numbers (front left, front right, middle left, middle right, rear left, rear
  right). Each has `flags` (`PLM_WHEEL_PRESENT`: the vehicle has the wheel;
  `PLM_WHEEL_TYRE`: its tyre's health was read), `tyre_health` and
  `tyre_max` (the game's own tyre health and its full value; a burst tyre is
  below full, a tyre on the rim at 0). The vehicle is checked by the game's
  own handle lookup each call: a stale handle gives `PLM_E_GONE`, a game
  build whose wheels are not known `PLM_E_UNSUPPORTED`; a game call.
  The clutch is not offered: no field of it is verified in this build.
  `hud_hidden(out)`: bits of why the game's HUD is away now, 0 when it
  shows: `PLM_HUD_MENU` (a Palmline menu: F1, F2, F8), `PLM_HUD_PAUSED`
  (the game's clock stood still two ticks running, as in its pause menu),
  `PLM_HUD_CINEMATIC` (the cinematic camera), `PLM_HUD_CAMERA` (the
  gameplay camera is not the one drawn: cut scenes, scripted cameras),
  `PLM_HUD_FADED` (the screen faded or fading out), `PLM_HUD_SWITCH` (a
  character switch), `PLM_HUD_LOADING` (a loading screen). The build has no
  verified command for the phone, the map or the game's HUD switch. A game
  call; the answer is worked out once a tick.
- **v1.4 adds:** `vehicle_gears(vehicle, out)`: a vehicle's gear as its
  gearbox holds it (`PlmGears`): `gear` now and `next`, the gear it shifts to
  (`gear` when it does not shift), numbered as a driver counts them (-1
  reverse, 0 neither, 1 on forward), and `gears`, how many forward gears it
  has. The vehicle is checked as for `vehicle_wheels`; `PLM_E_UNSUPPORTED` on
  a game build whose gearbox is not known, for a vehicle without one, or when
  its numbers are out of the range the game keeps them in. A game call.
  `PlmWheel::damage` (in the field 1.3 kept 0) with `PLM_WHEEL_DAMAGE`: the
  wheel's own damage, 0 sound to 1, as the game measures it for the vehicle:
  the larger of the wheel's bend (0..1, what turns the wheel off true and
  pulls the steering; a repair sets it to 0) and 1 less its own health over
  the game's full 1000. A 1.3 host leaves the flag unset and the field 0.

#### 5.1.1 Drawing (1.2)

A mod hands the host a list of up to `PLM_DRAW_MAX_CMDS` (256) commands
(`PlmDrawCmd`, 48 bytes each) and one text buffer of up to
`PLM_DRAW_MAX_TEXT` (4096) bytes, from a callback on the game thread
(`PLM_E_WRONG_THREAD` elsewhere). The list replaces the mod's last one; an
empty list takes its shapes away. Each mod has its own list; the overlay
draws them in load order, later shapes over earlier ones, and under its own
panels and menus.

- **The place.** The game's picture inset by 4 % at each edge (the safe
  area). Every length is in units of the safe area's height (**u**), so a
  circle stays round on any screen, and on a monitor wider than 16:9 the
  shapes go through the same squeeze as the game's picture. A point `x`, `y`
  is in u from the **anchor**, right and down, within plus or minus 4 u. The
  anchor is a point of the safe area in fractions of it (0, 0 its top left,
  1, 1 its bottom right), set by a `PLM_DRAW_ANCHOR` command for the shapes
  after it; a list starts anchored at 0, 0. A mod that draws in a corner
  anchors there and needs no screen size. Angles are degrees, 0 straight up,
  clockwise. Colours are `0xRRGGBBAA`, the alpha their opacity.
- **The shapes** (the fields `w`, `h`, `a`, `b` per kind):

  | Kind | `x`, `y` | `w`, `h`, `a`, `b` | Flags |
  |---|---|---|---|
  | `PLM_DRAW_RECT` | top left | size; `a` the corners' radius; `b` above 0: an outline that thick | |
  | `PLM_DRAW_ARC` | middle | `w` outer radius, `h` thickness (at least `w`: a disc or a pie), `a` start, `b` sweep (360 or more whole, below 0 the other way) | `ROUND` ends |
  | `PLM_DRAW_LINE` | one end | `w`, `h` the other end from it; `a` thickness | `ROUND` ends |
  | `PLM_DRAW_TRIANGLE` | first corner | `w`, `h` and `a`, `b` the other two from it | |
  | `PLM_DRAW_TEXT` | where it stands | `w` its size (a line's height); `text`, `text_len` its bytes in the buffer (1 to 128, UTF-8) | `ALIGN_CENTER`/`ALIGN_RIGHT`, `TOP`/`BOTTOM` (else its middle), `BOLD` (the narrow heading face) |
  | `PLM_DRAW_ANCHOR` | the anchor, fractions 0 to 1 | | none |

  Text is set in Windows' Bahnschrift (Bahnschrift SemiBold Condensed for
  `BOLD`), as Palmline's own menus are; no font of the game's is read.
- **Checked.** Mods are not trusted. A list with an unknown kind or flag,
  two alignments, a number that is not finite or out of its range (lengths
  0 to 2 u, offsets plus or minus 2 u, points plus or minus 4 u, angles
  plus or minus 3600), a text outside the buffer, not UTF-8, empty, longer
  than 128 bytes or with a control character, or a list past the caps is
  refused whole (`PLM_E_ARGS`; the mod's log says why, the first three
  times), and the mod's last good list stays as it was.
- **When it shows.** While the mod sends a list each tick. The host takes it
  away two ticks after the last, and when the mod is turned off or
  unloaded. The overlay does not draw it while F1, F2, the F8 menu or
  another menu over the game is open, nor while the game does not tick (its
  pause menu, the map, a loading screen: no list for 300 ms).
- **Cost.** Nothing while no mod draws. A list equal to the last one is not
  painted again; a new one is painted once on the processor, on a thread
  of its own (the present copies the finished picture), only around its
  shapes, each shape over its own box (a ring skips its hole), texts
  from a cache, within a budget of one output's pixels; the picture is then
  blended over the frame like Palmline's own cards. Over an output the blend
  pass cannot take, nothing is drawn.

The SDK's `DrawList` (`palmline_sdk::draw`) builds such lists and keeps them
valid (it clamps numbers, cleans texts and leaves out what would be
refused); `Game::draw(&list)` hands one over:

```rust
use palmline_sdk::{Color, DrawList, TextStyle};

m.on_tick(|game, _| {
    let mut list = DrawList::new();
    list.anchor(1.0, 1.0); // the safe area's bottom right
    list.round_rect(-0.30, -0.10, 0.30, 0.10, 0.02, Color::rgba(0, 0, 0, 150));
    list.text(-0.15, -0.05, 0.05, "Hello", TextStyle::centered().bold(), Color::WHITE);
    let _ = game.draw(&list); // Unsupported before 1.2
})?;
```

### 5.2 The Rust SDK (`crates/palmline-sdk`)

```rust
use palmline_sdk::Game;

palmline_sdk::register!(id = "hello", |m| {
    m.host().info("hello is here");
    m.action("greet", "Say hello", |game: &mut Game<'_>| game.info("Hello!"))?;
    m.on_tick(|game, tick| { let _ = (game, tick.frame); })?;
    m.on_unload(|host| host.info("bye"));
    Ok(())
});
```

- `register!` writes the `palmline_mod_v1` export. The closure registers and
  returns `Ok(())`, or an error to decline.
- A `Game<'_>` is lent to every game-thread callback and cannot be kept, so a
  game call from the wrong thread does not compile. From other threads use
  `Host::queue`.
- Every callback runs inside `catch_unwind`: a panic is reported to the host,
  which turns the mod off for the session. Build with `panic = "unwind"` (the
  default).
- `Host`: `log`/`info`/`warn`/`error`, `setting`/`set_setting`,
  `store_get`/`store_put`/`store_remove`, `queue`, `phone_message`,
  `palmline_version`, `game_blake3`, `game_api`.
- `Game`: everything of `Host`, plus `player_ped`, `position`, `set_position`,
  `key_down`, `call::<N>(Command(hash), &args)`, `draw(&DrawList)` (1.2).
- `draw`: `DrawList` (rects, round rects, outlines, arcs, rings, discs,
  lines, triangles, texts, anchors), `Color` (`rgba`, `parse("#RRGGBB")`,
  `fade`, `mix`), `TextStyle`.
- `natives`: the title's script commands by name, as `Command` constants
  per namespace and flat (`natives::GET_ENTITY_COORDS`,
  `natives::entity::GET_ENTITY_COORDS`), with `ALL`, `by_name` and `named`
  and each command's signature as its doc. About 1,850 names from the
  community native database (MIT) and sixm's own findings; regenerate with
  `python crates/palmline-sdk/natives/gen.py`. A name does not make a command
  callable: the host calls the commands of its verified table and those of
  the native catalog (about 6,800 commands of the supported build, sixm's
  survey) whose handler the image proves at the start (it carries its own
  hash in its first bytes), and answers `Unsupported` for the rest. The
  parameter types are the sources' reading (`Any`, `p0` where unknown), and
  wrong values can crash the game.

**Testing without the game:** the feature `mock` brings
`palmline_sdk::mock::MockHost`, a host in plain Rust that loads your mod's
entry and drives it: `load`, `tick`/`ticks`, `fire`, `run_action`,
`set_setting`, `place`/`position`/`set_player`, `press`, `on_command`,
`unload`, and what the mod did: `logs`, `log_text`, `faults`, `stored`,
`actions`, `drawn`/`drawn_texts`/`draw_count` (its last draw list). It keeps the host's rules (game calls only in callbacks, unknown
commands `Unsupported`, a faulted mod is called no more).

### 5.3 Build the example

The example is `sdk/examples/hello` (id `hello`).

```powershell
# from the repository
cargo test -p palmline-example-hello            # its tests, against the mock host
cargo build -p palmline-example-hello --release # target\release\hello.dll
palmline.exe mods check .\sdk\examples\hello    # with hello.dll copied beside mod.toml
```

To install it: make `Palmline\mods\hello\` and copy `mod.toml`, `hello.dll`
and the `src\` folder (the source; the example names no `source` address)
into it. `palmline.exe mods list` then shows it as `ready`.

### 5.4 Your own mod

1. `cargo new --lib my-mod`, then in `Cargo.toml`:

   ```toml
   [lib]
   crate-type = ["cdylib", "rlib"]     # rlib: so tests can call the entry

   [dependencies]
   palmline-sdk = { path = "<Palmline>/crates/palmline-sdk" }

   [dev-dependencies]
   palmline-sdk = { path = "<Palmline>/crates/palmline-sdk", features = ["mock"] }
   ```
2. Write `mod.toml` (section 3); `id` = the folder name, `entry` = the DLL.
3. Build for `x86_64-pc-windows-msvc` (on Linux: `cargo xwin` or the `-gnu`
   target; the C ABI is plain).
4. `palmline.exe mods check <folder>`.

A C or C++ mod includes `palmline_mod.h` and exports `palmline_mod_v1` with
`PLM_EXPORT`.

---

## 6. The mod menus and the hotkey slots

There are two menus. **F2** holds the trainer's pages and is always a
small panel. The mods are managed in the settings menu: **F1 > Mods**,
three tabs after F1's own categories (Mods, Mod hotkeys, Mod settings).
Both are on in every start, also with no mods and no mods folder (the Mods
tab then says where mods go; the first mods folder is made only when a slot
is bound and `hotkeys.toml` written). `PALMLINE_MOD_MENU=0` keeps both off:
F2, the slots and the Mods tabs.

### F2

(While the built-in mod menu by Raxu runs, the default, F2 and the chord
are its keys and this menu stays shut: see *The built-in mod menu by Raxu*.)
**F2** opens and closes the F2 menu in the game; on a pad, **RB + D-pad
Left** opens it (RB held, then D-pad Left; the game is not given that
D-pad Left, RB reaches it first) and B closes it. It is driven as F1 is:
the arrows, Enter, Escape, Q/E or Page Up/Down for the pages, a pad's
D-pad, A/B and LB/RB. What is held as it opens acts in it only once let go
and pressed again. While it is open the game gets no input; F1 does not
open over it, and F2 or the pad's chord do nothing while F1 is open.
Opening and closing it sends the mods `PLM_EVENT_MENU_OPEN` /
`PLM_EVENT_MENU_CLOSE` at the next tick.

Its pages are Palmline's trainer: Vehicles, Player, Clothing, Character
(see *Palmline's trainer* below). Each is a small panel at the top left
with the game seen around it, as the game's quick menus are
(`palmline_hle::settings::show_sheet_sized` with `SheetSize::Compact`); F2
never fills the screen. Its keys at the foot are in the player's language
(`compact_hints`, from the locale catalogs, with the page's own word for
Enter). F2 opens on the first page, Vehicles; Q/E go round the trainer's
pages. With no trainer page the panel has one line: mods are managed in
F1 > Mods (`modmenu.moved`); Esc closes it.

The F2 menu never pauses the game (the F1 menu does, see
[f1-menu.md](f1-menu.md)). While it is open the mouse is let go as for F1:
a click on a row picks it and a second click is Enter, a value's arrows
change it, a tab shows its page, a key at the foot does what the key does,
the wheel moves the pick, and the right button or a click beside the
panel closes the menu (as Esc). What is under the pointer is found by the
numbers the picture is painted by (`settings::sheet_hit`).

### The built-in mod menu by Raxu

Every package ships **Palmline**, the in-game mod menu by **Raxu**
(<https://github.com/Raxu14/palmline>), based on **worldsmith by worldsmithh**
(<https://github.com/worldsmithh/WorldSmithTrainerVI>): 7 tabs (Quick, Player, Weapons,
Vehicles, World, Teleport & Story, Settings), search, presets,
favourites, six languages (English, Deutsch, Polski, Русский, Türkçe, 中文). The palmline runtime
shows it as **Mod menu by Raxu (F2)** / **Mod-Menü von Raxu (F2)**; the menu keeps its own name,
Palmline, as its author's brand. Raxu agreed that it is built in, with credit and a link.

- **Source and build.** `third_party/raxu-menu` (upstream v0.2.0, commit `4f69e27`, what was changed and
  how to update: its `UPSTREAM.md`), a cargo workspace of its own. `scripts/build-raxu-menu.ps1`
  builds it (`cargo build --release --locked`, paths remapped, symbols stripped) and puts
  `raxu_menu.dll` (the loader), `raxu_menu_core.dll` (the menu), `LICENSE`, `NOTICE.md` and
  `CREDITS.md` into the package's `builtin\raxu-menu\`.
- **Loading.** The runtime loads `builtin\raxu-menu\raxu_menu.dll` itself, before the mods
  folders' files (`apps/palmline/src/raxu_menu.rs`). It is part of the package, as
  `palmline.exe` is, so it needs no legacy confirmation; it is not in a mods folder, so
  `mods list` does not show it. Every flat DLL in a mods folder keeps the one-time confirmation
  by SHA-256. A copy of the menu in a mods folder (`palmline.dll` of Raxu's own release) stays
  idle beside the built-in one: of two copies in one process the first loaded runs.
- **Switch.** On by default. `PALMLINE_RAXU_MENU=0`, or the F1 row *Mod menu by Raxu (F2)*
  (F1 > Mods, under *Built into Palmline*), leaves it out from the next start; `PALMLINE_NO_MODS=1` too. Log:
  `raxu menu: ... loaded; F2 or RB + D-pad Left opens it`, or why it was not loaded.
- **Tabs.** Our copy has its own, shorter layout (upstream has 13 tabs): **Quick** (Favorites,
  Profiles, the Drive / Chaos / Calm sets), **Player** (health rows; pages Damage proofs, Movement,
  Character, Police), **Weapons** (the bullet kinds as rows), **Vehicles** (spawn, bring, lock,
  remove; pages My vehicles, Tuning, Looks, Controls), **World** (the weather and time rows first:
  weather, no rain, time of day, fast clock, freeze time, slow motion; then pages Traffic, People,
  Spawn; then ESP, riot, anyone can die, nuke), **Teleport & Story** (teleports, saved positions,
  story skips; page Money & relations), **Settings** (camera and HUD; page Menu). Every row and
  its number stayed, so saved favourites, Ctrl keys and profiles keep working; a favourite of a
  page that went (Story, Bullets, Money, Weather & time) opens the page its rows went to.
- **Keys.** While it runs it has our mod menu's keys: **F2** and, on a pad, **RB + D-pad Left**
  (both changeable in its Settings → Menu → Keys). The trainer's F2 menu then stays shut (F2 and the chord
  do nothing in our runtime, which still keeps them from the game); its pages and the vehicle
  list come back with the menu switched off. F1 with its Mods, Mod hotkeys and Mod settings tabs,
  and the Alt+Num slots (the trainer's actions among them), stay as they are. Its other keys:
  **F4** does what its prompt at the screen edge offers, **F4 + 1 / 2 / 3** its presets (upstream:
  F6, which is our runtime's mouse-capture key), **Ctrl + 1…9** a row given that key, and in the
  open menu the arrows, Enter, Backspace, Tab (search), Q / E (tabs), Page Up/Down, Home/End, F
  (favourite). Its keyboard first-person key (upstream F5, our runtime's on-foot key) is off; our
  F7 stays the first-person key, and the pad's RB + D-pad Down still flips its own first person.
  On a pad, with the menu opened by the chord: the D-pad, A, B, Y (search), LB / RB (tabs). It
  reads the keys and the pad (through XInput, Xbox pads) itself.
- **Input while it is open.** Our runtime keeps the keys and the pad from the game while the
  menu is open, however it was opened, as it does while our F2 menu is open, and the Alt+Num
  slots do not run meanwhile; after it closes, the game gets them again once everything held is
  let go. The menu says when it opens and closes through the bridge (`menu_open`, below; log:
  `bridge: the mod's menu is open: ...` / `closed: ...`). Upstream's own input gate, which
  patched the game's pad update while the pad drove the menu, is not in our copy (see its
  `UPSTREAM.md`); on another runtime the menu has no gate now.
- **Footer.** Its footer shows our runtime's frame rate (the title's frames a second as the
  performance panel's meter counts them, shown or not; through the bridge's `fps`) and the
  process's memory; upstream reads the rate from a launcher's log, which our runtime has not.
- **Pause.** It does **not** pause the game (our F1 menu does, our F2 menu does not); it is left
  as its author made it.
- **No nudity.** It keeps its undress rows (World → People → Nearby people: Take clothes off / Put
  clothes back; Player → Character → Clothes) and its menu colours and sizes. With `PALMLINE_NO_NUDITY` on (also
  the F1 row, at once) its rows that take clothes off refuse (`clothes stay on: no nudity is
  on`); putting clothes back still works.
- **Language.** German is `translations/de.toml`. Until the player picks a language in its Settings
  → Menu → Language, it takes the runtime's (F1 → Display → Language, else Windows'), passed as
  `RAXU_MENU_LANG`.
- **Files.** `raxu-menu\` in palmline's data folder (`%LOCALAPPDATA%\palmline\data\raxu-menu`,
  or under `PALMLINE_DATA_DIR`): its `settings.txt`, saved positions and people, `raxu_menu.log`
  (errors only, unless `raxu_menu.dev` is there) and `live\`, the copy of the menu it runs (so
  that a rebuilt menu can be swapped in while the game runs).
- **Lists.** Its lists of models and names (`vehicles.txt`, `vehicle-names.txt`,
  `property-names.tsv`, `names.txt`, `names2.txt`, `props.txt`, `ped-models.tsv`,
  `weapon-models.txt`, `liveries.tsv`, `unique-variants.tsv`, `vehicle-presets.tsv`) are made from
  the game and are no part of its source: no game files and no data lists are inside the DLLs
  (upstream builds none in either since v0.2.0; its releases are the two DLLs alone). The lists
  come from the player's own copy of the game: the runtime makes them on the player's PC, never
  shipped. It reads each from the first of: `PALMLINE_RAXU_DATA` (the runtime sets it to
  `raxu-data\` in palmline's cache folder, unless set already), its data folder, its package
  folder (`RAXU_MENU_LISTS_DIR`); upstream's own place, `%LOCALAPPDATA%\palmline`, is not read
  (that is the runtime's folder here). A list whose
  file is missing is looked for again (at most every 5 s, and its menu lists when the menu opens),
  so a file written while the game runs is taken. Without them: the Spawn a vehicle, Props,
  Buildings and Person lists are empty (the quick picks stay), ESP shows no vehicle, weapon or loot
  names, My vehicles shows numbers in place of car and garage names and cannot spawn an owned car
  or bring one from a garage, variant and livery names are missing, and its undress refuses
  everyone (it undresses only models that list marks as adults) while its protection of story
  characters from "Kill everyone near" and the aim actions does not know them.
- **Character page of the runtime.** Player → Character → *Swap characters (palmline runtime)* shows the
  trainer's character rows (the F2 menu's Character page, see *Trainer pages* below) in the
  runtime's language, one row per player and action: "Lucia: swap with <character>", "Jason:
  swap with <character>", then the model's undo. (Lucia in another character's look is no row
  any more since 2026-12-16: the swap is the one way.)
  Left / Right step through the characters (a slider, as the menu's own), Enter runs the one
  shown (log: `bridge: <id> with <model> queued` or `refused`, then the trainer's lines). A
  player's rows run while the player plays that character; the other's are greyed with why. The
  rows are read again once a second while the page is open; a row keeps the character picked
  when its list changes.

  **Which characters.** First the story characters named by hand (Lucia, Jason, Mandy, Mona
  Lisa, Vicki, Stefanie, Cal, Brian, Dre'Quan; `STORY_MODELS` in
  `crates/palmline-game/src/models.rs`), then every other story character (`cs_` ped model) the
  runtime found in the game's files (*The Raxu menu's data files* below): those the generator
  found in this session once it has run, else the `cs_` names of `ped-models.tsv` in
  `PALMLINE_RAXU_DATA` (default `raxu-data` in the cache folder) from an earlier start, read again
  when the file changes. So a first start offers only the nine until the generator is done
  (about a minute after the world is there), then all of them, without reopening the page. Each
  model once, sorted by the name shown: the model's name without `cs_`, each word with a capital
  (`cs_brian_heder`: "Brian Heder"; the nine keep their hand-written names; a name another
  character has already gets the model's name beside it, "Lucia (cs_lucia)"). Left out
  (`palmline_game::models::offered_story_model`): names that are only digits or a long number
  after `cs_` (chance matches of the generator such as `cs_906493140157`), placeholder words
  (`null`, `none`, `dummy`, `test`, ...), and every name that marks a child or a teenager: never
  offered, by any part `baby`, `toddler`, `kid`, `child`, `teen`, `minor` (the word list of the
  menu's own `adult()`), `infant`, `youth`, `junior`, `juvenile`, `girl`, `school`, or any word
  `boy`, `boys`, `son`, `daughter`, `jr`, `young`, `pupil`, `student` (a grown-up whose name has
  one is left out too). Every row of `ped-models.tsv` is a ped (type 6) of the game's store.

  **Swap rows** offer every character but the player; the checks are those of every swap (not
  in a vehicle, the switch manager, the script lock, not the model played already). A model that
  is not in memory (`HAS_MODEL_LOADED`) is asked for (`REQUEST_MODEL`) and waited for up to 10 s,
  the checks are made again, then the spawn queue is asked (after 10 s it is asked anyway: it may
  stream the model itself, or refuse); the model is let go once the swap is done (log:
  `the model ... is not in memory: asked for ...`, `... is in memory after ... s: the swap goes
  on`). **The look row** offers the four women named by hand, then every character found: whether
  a model has outfits of its own only the game says, when the look runs. A look that finds none
  changes nothing (log: `look ...: not run: its table is empty` or `... no outfit table ...`) and
  that character is no longer offered as a look for the rest of the session (`... no outfits of
  its own: the character page no longer offers it as a look this session`); the swap still
  offers it. Only the bridge offers the characters found: the F2 menu's Character page and the
  hotkey slots keep the nine. The runtime exports
  `palmline_bridge_v1` from `palmline.exe` (`apps/palmline/src/bridge.rs`: a C table of a size, a
  version, `rows`, `run`, `menu_open` and `fps`; a row has the models to pick, and `run` takes the
  row's id and the model picked; only the character rows run); the menu finds it with
  `GetProcAddress(GetModuleHandleW(NULL), "palmline_bridge_v1")` and, on another runtime, does not
  offer the page.

### F1 > Mods

The management pages are tabs of the settings menu (F1), after its own
categories: **Mods**, **Mod hotkeys** and **Mod settings**. They fill the
screen in F1's look, and F1 pauses the game while they are open, as on
its other tabs. Q/E (LB/RB) turn the tabs, Esc (B) closes F1; the arrows,
Enter and Space (A, X) are the page's. The mouse picks a row, clicks its
arrows, clicks a key at the foot and scrolls the list, as on F1's other
tabs. F1 scans the mods folders, reads `hotkeys.toml` and asks the mod host
what runs each time it opens.

Every word of every page (tabs, headings, states, details, notes, the keys'
words, the hotkey warnings) comes from the locale catalogs (`modmenu.*`,
`trainer.*`, and the `look.*` words it shares with F1). The keys at the foot
follow the last input as F1's do: after a pad press they are its buttons
(A, B, X, LB/RB, the D-pad's arrows), after a key the keyboard's. The mod
host's own findings on a mod (the Mods tab's problem lines, also in `mods
list --json`) stay English. While either menu is open the performance panel
(F3) is hidden; it comes back when they close, if it was on.

- **Mods**: first Palmline's own features that work like mods, under
  *Built into Palmline*: the car radio, the achievements
  (`docs/achievements.md`), the GPS route on the road, the trainer (F2) and
  the mod menu by Raxu. Enter or the arrows switch one, at once (the radio,
  the achievements, the GPS route, the trainer) or for the next start (the
  mod menu by Raxu, marked `*`); one whose variable is set outside the menu
  says so and is not changed (`docs/f1-menu.md`, *Palmline's own features on
  the Mods tab*). Then every mod of every mods folder with its state. An SDK mod the
  running host started shows `running`, `failed` (the detail says why:
  "Stopped this session: ...") or `quarantined` (its fault already put it
  into `quarantine.toml`). Enter turns a mod off or on, which moves it into
  `mods\.disabled\` or back (at the next start). A quarantined mod is let
  out of `quarantine.toml` the same way.
- **Mod hotkeys**: the nine slots. Left/Right picks the action a slot runs
  (the trainer's actions that run in this session, `palmline:<action>`,
  then the `actions` of the mods that load), Enter binds a new key (the
  next key pressed, with Alt, Ctrl or Shift held; Escape keeps the old one,
  Backspace leaves the slot without a key), Space puts the slot's default
  key back. While F1 waits for that key it takes no other input, and after
  it every key must be let go first. A key that Palmline or the game's
  controls also use is marked with `!` and named; it is a warning, the key
  stays bound. Changes are written to `hotkeys.toml` at once and the slots
  use them at once.
- **Mod settings**: Palmline's own first (the GPS line's, under *Palmline*;
  the car radio's, under *Car radio*: its folder and stations, shown only,
  then volume, DJ or jingle, the key for the next station and whether it
  replaces the game's radio, each at once; the achievements', under
  *Achievements*: the progress, the notice and its place, the chime and its
  volume, the list's key and controller buttons and the game's count, each
  at once), then
  a section for each mod of the BBC mod ABI that loads (*<file> (BBC mod
  ABI)*), then the `[settings]` the SDK mods that load declare, by mod.
  Left/Right changes a value (`bool` on and off, the next `choice`, an
  `int` by 1 and a `float` by a twentieth of its range, or 0.1, within
  `min`/`max`), Space puts the default back. A `string` is shown and is
  changed in the mod's `settings.toml` or the launcher. A change is written
  at once; a running mod gets it through the host and reads it from then on.

  A section of the BBC mod ABI is made from the mod's own files and words,
  read and written as the mod's own settings screen would
  (`crates/palmline-modhost/src/bbc.rs`). For VISF:
  - its switches in `bbc\mods.ini` (`<key> = 1` or `0`): first *Enabled*
    (`intimacy.enabled`), then the others with the labels and help lines
    the mod's DLL names them by (read from the DLL; none of their words are
    in Palmline). A switch the file does not name is on. The mod reads them
    as it starts: they take effect at the next start, and a changed row is
    marked `*`;
  - *Keyboard preset* (full keyboard, without numpad, VODKA-safe, VODKA-safe
    without numpad, custom) and *Controller preset* (standard or swapped
    shoulder buttons) in `bbc\intimacy-keys.ini` (`preset`,
    `controller_swap_modifiers`). The mod looks at that file about every
    1.5 s, so they take effect at once. A preset drops the file's own lines
    for the keys it covers (custom keeps them).
  - Not offered: the mod's choice of animation set (it keeps it in memory
    only) and one key per action (edit `intimacy-keys.ini`; the mod takes it
    within 1.5 s).

  The detail of each row says when it takes effect. A DLL of the ABI whose
  settings Palmline does not know gets one line that says so.

### The hotkey slots

The slots' keys are **Alt+Num1** to **Alt+Num9** by default. They are read
by the key's scan code, so they work with NumLock on and off; the numpad
digit is told from the arrow and page keys of the navigation block. Windows'
Alt codes (Alt+numpad digits typing a character) and the menu bar's beep on
a bare Alt are kept from the game. A slot's key is kept from the game until
it is let go, so Alt+Num8 does not also move the player.

```toml
# hotkeys.toml, in the first mods folder
format = 1

[slots]
1 = "hello:greet"        # <mod id>:<action id>
2 = "photo:toggle"
3 = "palmline:clear_wanted"   # the trainer's own actions

[keys]                   # only keys that differ from Alt+Num<n>
2 = "Ctrl+Shift+K"
9 = "none"
```

Key names: `A`..`Z`, `0`..`9`, `F1`..`F24`, `Num0`..`Num9`, `Num+`, `Num-`,
`Num*`, `Num/`, `Num.`, `Insert`, `Delete`, `Home`, `End`, `PageUp`,
`PageDown`, `Up`, `Down`, `Left`, `Right`, `Space`, `Tab`, `Backspace`, and
`Alt+`, `Ctrl+`, `Shift+` before them. Taken by Palmline: F1, F2, F3, F5 to
F9, `[`, `]`, Alt+Enter.

A slot's press queues its action; the host runs it at the next in-game
tick on the game's thread (not on the input's), and the log says
`mod menu: slot 1 (Alt+Num1): hello:greet runs at the next in-game tick`,
then `mod host: ran hello:greet`. A slot whose mod does not run says why
at once (`... does not run: no mod hello runs`).

### Palmline's trainer

Palmline's own trainer (`apps/palmline/src/trainer.rs`, its rules in
`crates/palmline-game/src/trainer.rs`) runs with or without mods. Its four
pages are the F2 menu, each the small panel; Enter on a row asks for its action, which
runs on the game's update thread (the game keeps running; F2 never pauses
it). A row runs only when every script command, internal function and
piece of the game's code it calls passed the byte check against the
running game; every other row is greyed, its value "not available", and
its detail and Enter say "Not available in this build yet." with the
reason. All words come from the locale catalogs (`trainer.*`).

Two ways in. Script commands (clear wanted, the model asked for a spawn)
run right after the in-game tick, beside the mod host's queue. The game's
own internal functions (heal, god mode's refill, the vehicle factory, the
seat, the clothes) run as jobs on the game's task queue, in phase 4, where
the game's own cheat menu runs them (`trainer/phase.rs`): the after-tick
hook hands the queue a closure, and the game runs it at once when the
update thread has no task queues of its own or is in that phase, else from
its phase-4 queue. The first run logs which way it went, with its thread
(`trainer: the game's task queue ran the trainer's work (closure 1) at
once ...` or `... from its phase-4 queue ...`). These functions and their
byte checks are ported from ReVictory (VGLALALA/ReVictory-RDNA3, see
Credits); `palmline_game::title_code` holds them, each compared with the
running image at start (the loader's rewrite of a thread-storage load taken
as equal).

| Page | Row | In build 1.0.2.1 |
|---|---|---|
| Vehicles | one row per vehicle of the game's own list of the vehicles it has registered now, under a heading per class (Compacts, Sedans, ..., Open Wheel), sorted by class, then name; the name and make are the game's own texts, in the game's language | runs: read when F2 opens (and by "read the vehicle list again"), see *The vehicle list* below; a row's Enter spawns its model as the cheat vehicles' rows did: `REQUEST_MODEL` first, then every 1.5 s, at most 6 times, `IS_MODEL_A_VEHICLE` until it says 1; then the game's factory (with "sit in it") or its vehicle-cheat spawn (`SPAWN_VEHICLE_HELPER`, in front of the player), then `SET_MODEL_AS_NO_LONGER_NEEDED`. Given up with a line after 9 s. The list itself is not yet tried in game |
| Vehicles | where the game's list cannot be read: the game's cheat vehicles (annihilator, FBI, jetmax, comet, sanchez, three without a known name) that `IS_MODEL_A_VEHICLE` says 1 for now | runs, as above (the game knows a model only while it is registered: in the probe of 2026-12-09 it said 1 only for the sanchez, which was in memory); where spawning does not run at all, all eight greyed with the reason |
| Vehicles | read the vehicle list again | runs: the list read anew, shown in the open menu a moment later |
| Vehicles | sit in it after spawning (on/off) | runs: with it on, a spawn is made by the game's vehicle factory 4 m ahead (6.5 m with it off), on the ground, not frozen, and the player is warped into its driver's seat once it stands; not yet tried in game |
| Vehicles | sit in the last spawned vehicle | runs: the driver's seat of the vehicle the trainer's factory spawn made last, while its entity id still resolves to it; not yet tried in game |
| Player | god mode (on/off) | runs: while on, ten times a second, the player's health is refilled whenever it is below its most (the heal guard first); what kills at once still kills; not yet tried in game |
| Player | clear wanted level | runs: `SET_WANTED_LEVEL(player's ped, 0)`, read back with `GET_WANTED_LEVEL`; not yet tried in game |
| Player | heal | runs: the game's heal cheat (its guard, then the refill), health read before and after; not yet tried in game |
| Player | teleport to waypoint | greyed: no checked command or function reads the map marker |
| Clothing | take off all clothes | runs: the outfit worn is taken off and remembered, and the game then dresses the player in its base outfit, the underwear (seen in game, 2026-12-10); single items are never taken off by it, for the body's own parts (head, torso and arms, legs) are items too; where taking the outfit off leaves nothing worn, it was the base outfit and goes back on at once; greyed while "no nudity" is on; a run with a top worn is still to be tried |
| Clothing | put the clothes back on | runs: what the trainer took off, back on (at once, or once its asset is streamed); not yet tried in game |
| Clothing | one row per piece worn (`Item 1a2b3c4d`, `Outfit ...`) | runs: Enter takes it off, or puts it back when the trainer took it off; the list is the last reading, taken when F2 opens (the first time: close and open again); the names are not read yet, the game's hash is shown; not yet tried in game |
| Character | Lucia or Jason swapped with each other or with Mandy, Mona Lisa, Vicki, Stefanie, Cal, Brian or Dre'Quan ("Lucia: swap with Mandy"); "Lucia: own model back", "Jason: own model back". A player's rows run while the player plays that character at heart (the own model while swapped); the other player's are greyed with why. The five added 2026-12-11 (`cs_vicki`, `cs_stefanie`, `cs_cal`, `cs_brian_heder`, `cs_drequan`) are not yet tried in game | runs, experimental, a swap both ways with nothing left standing (2026-12-12; not yet tried in game): a new ped of the model asked is made in the player's place and heading by the game's spawn queue, `CHANGE_PLAYER_PED(0, ped, 0, 0, 0)` makes it the player, the gameplay camera's director is reset (the title's function at RVA `0x3DDC240`), and only once the player's ped reads back as the new one (ped global and `PLAYER_PED_ID`) is the former player ped deleted (`DELETE_ENTITY`). Then the player's entity pool is walked for peds of the model asked (as Raxu's menu walks it, `peds_near`); the nearest within 50 m (a mission's Mandy, say) is made anew with the player's former model in its place and heading, and the old one is deleted; with none near, nothing else is made. The undo does the same back to the own model. A model that is not in memory (`HAS_MODEL_LOADED`) is first asked for (`REQUEST_MODEL`) and waited for up to 10 s, and let go once the swap is done. Not in a vehicle; do not save while swapped; deleting a mission's character may break that mission. Log: `trainer: body: ...` (`the change is read back (the player is ...): the former ped ... is deleted`, `... ped(s) of ... in the pool; the nearest, ..., gets the player's model`, `the ped ... of the player's former model stands in the place of ..., which is deleted`) |
| Character | Lucia with Jason's, Cal's, Brian's or Dre'Quan's model | greyed: another body; the true change of the model is built for Jason only |

A spawn asks for the model with `REQUEST_MODEL` and spawns 1.5 s later:
through the game's vehicle factory where its code passed the check (the
model let go 5 s after), else through the game's vehicle-cheat spawn. The
factory refuses with a reason when the model is still streaming, the
vehicles' pool has fewer than 5 free slots, or the place is blocked;
choosing the row again tries again. Hotkey slots take the rows that run as
`palmline:spawn_<name>` for a cheat vehicle (`spawn_<hash>` for one without
a name, e.g. `spawn_3b9b283a5603d341`), `palmline:spawn_<16 hex digits>`
for any vehicle of the game's list (its model hash, as its row's detail
shows it; F1's slot list offers the cheat vehicles), `palmline:refresh_vehicles`,
`palmline:clear_wanted`, `palmline:heal`,
`palmline:god_mode`, `palmline:seat`, `palmline:seat_after_spawn`,
`palmline:clothes_off`, `palmline:clothes_on`, and a piece as
`palmline:item_<8 hex digits>` or `palmline:outfit_<8 hex digits>`. The log
says `trainer: Spawn, SeatInVehicle, GodMode, ClearWanted, Heal, ClothesOff,
ClothesOn, ClothesPiece, VehicleCatalog run when asked (... 43 of 43 pieces of title
code)` at the start, then per action what it calls and what it read back
(`trainer: heal: health 120 of 200 -> 200 of 200`, `trainer: clothes off:
the player wears 5 items, 1 outfits: ...`).

#### The vehicle list

The vehicle page lists what the game can spawn now, not a fixed table:
the game's own vehicle metadata store, ported from ReVictory-RDNA3
(VGLALALA/ReVictory-RDNA3 at 17a95ed, `title_cheats.rs`
`refresh_vehicle_catalog`, GPL-3, see Credits). Each time F2 opens (and
on its row) a job on the game's task queue walks the store as the game's
own spawnability check does (`[+0xa922f30]`, its count at +0x14 and its
entries' offsets at +0x18 into the pool at `[+0xab83ec0]`; an entry with 1
at +0x19 holds its model hash at +0x20), looks each model up (kept only
while it is registered, an index other than none, and when its model info
is a vehicle's: `+0x99 & 7 == 5`), and takes its class (`+0x3da & 0x1f`)
and its name (the text for the hash at `+0x118`, else the metadata's
label, name, or the model hash's text; the make from the metadata) from
the game's own text lookup. A class heading is the game's own
`VEH_CLASS_<n>` text, else the locale catalogs' `trainer.class.<n>` in the
player's language (English where it has none). Each model is listed once.
The five pieces of the game's code it needs (`title_code::VEHICLE_LIST`:
the store's check, the text lookup, the model lookup, and the game's own
class and name readers, which prove the offsets above) are compared with
the image at start like the others, and the globals' places are decoded
from those bytes in the tests. The metadata's text offsets (+0x10, then
+0x18, +0x1c, +0xb4) are ReVictory's reading only and feed only the
names' fallbacks. Every read goes through the kernel, so a wrong reading
fails instead of faulting. The open menu shows the new list at the next
tick, its page and pick kept; the log says `trainer: vehicle list: N
vehicles the game has registered now (...), of M entries in its store
(...)`.

Where one of those pieces did not pass its check, or the store cannot be
read (no world yet) or has no registered vehicle, the page lists the cheat
vehicles `IS_MODEL_A_VEHICLE` says 1 for now, under "Cheat vehicles the
game knows now", and the log says why once a session (`trainer: vehicle
list: the game's own list is not read (...); the vehicle page lists the
cheat vehicles the game knows as vehicles now: 1 of 8 (said once)`).

What the player wears is our own reading of the game's worn set (the four
`title_code` entries marked as such: the clothing component the removals
look up, the worn set at +0xc8 inside it, its items' count and chunks and
its outfits as the game's own searches walk them), read through the kernel
so that a wrong reading fails instead of faulting. It is not yet confirmed
in game.

**No nudity** (`PALMLINE_NO_NUDITY`, off by default; F1, Display, Content)
keeps the player's character dressed as far as the trainer can: its rows
that take clothes off are greyed with that reason (and refused from a
hotkey slot); what it took off is put back at its next check (once a
second); and when a reading finds nothing worn at all (no item and no
outfit) for 3 s, the last clothes read on the player go back on, at most
three times 5 s apart until a reading finds clothes again. What it does not
do: it does not reach other people, cutscenes, props or textures (nothing
in the game's data is changed), and it cannot tell which piece covers what,
so a player in shoes alone counts as dressed. It depends on the worn-set
reading above.

### Developer switch: the trainer probe

`PALMLINE_TRAINER_PROBE=<steps>` (off by default) runs the trainer research's
probe plan in the game, to tell the candidates apart and to see the
trainer's commands work: on the game's thread after the in-game tick, once
a player is there, one step after another 5 s apart, safest first. Every
call is logged before it is made, with its arguments, and again with what
it gave back (`trainer probe: p3 wanted: call SET_WANTED_LEVEL
(0x88c97e5e37d82c5f) with [...]`, `... SET_WANTED_LEVEL gave [...]`), so a
crash leaves the call it died in as the last line. Use a save you do not
mind losing, outdoors, on foot, with no mission active.

Values: `safe` (p0 to p3), `cheats` (p10 to p13), `lookread` (p20 to p22),
`all` (p0 to p25), or steps by
number or name, with commas and ranges: `p0`, `p0,p3`, `p0-p3`,
`models,wanted`. They always run in the order below.

| Step | What it calls | What to look for |
|---|---|---|
| p0 `models` | the handshake (negative count) of `IS_MODEL_A_VEHICLE`, `IS_MODEL_A_PED`, `IS_MODEL_VALID`; the two type checks on comet, Lucia's model, a made-up hash and every cheat vehicle; `IS_MODEL_VALID` and `IS_MODEL_A_PED` on `player_story000_00`..`05`, `cs_mandy`, `cs_lucia`, `cs_monalisa`, `ig_mandy` | `... stored 0x...: its hash, as the table says`; `IS_MODEL_A_VEHICLE(comet) = Some(1), the reading says 1: as read`; any `NOT as read` |
| p1 `stream` | `REQUEST_MODEL(comet)`, then both `HAS_MODEL_LOADED` candidates every tick for 300 ticks; `SET_MODEL_AS_NO_LONGER_NEEDED`, candidate A 300 ticks more | `HAS_MODEL_LOADED_A Some(0) -> Some(1) at tick N` (the right one goes 0 to 1), `after 300 ticks: ...` |
| p2 `heading` | `GET_ENTITY_HEADING`, `SET_ENTITY_HEADING` a quarter turn on, read back, turned back | the player turns 90 degrees; `turned by 1.5708 rad, the reading says 1.5708: as read` |
| p3 `wanted` | `GET_WANTED_LEVEL`, `SET_WANTED_LEVEL` 2, read; 5 s later 0, read | two stars and police, then none; `wanted level now Some(2)`, then `Some(0)` |
| p4 `spawn` | the game's vehicle-cheat spawn of a comet, once as the cheat does and once 2 s after `REQUEST_MODEL`; the player's vehicle global before and after | a comet in front of the player (after the first call, or only after the second) |
| p5 `create` | the `CREATE_VEHICLE` candidate: a comet 5 m ahead, z -200 (put on the ground) | `token ...`; whether a comet appears ahead |
| p6 `seat` | get into a vehicle when told; its handle from the two "vehicle of the player" candidates; leave it when told; `SET_PED_INTO_VEHICLE` (then the other candidate) seats you as the driver | `vehicle handle ...`; being seated; the vehicle global after |
| p7 `waypoint` | every no-argument 16-byte getter candidate; place a map marker in the 40 s it waits; all again | `changed: VECTOR_GETTER_... now (x, y) ...`: the marker's place |
| p8 `ground` | the three ground-height candidates at the player's x, y (z 1000) | a value near `the player's z is ...` |
| p9 `god` | per invincibility candidate (15): health, the candidate on, a 10 m drop, health 6 s after, the candidate off | `health 200 -> 200: kept (a god mode?)` against `lost` |
| p10 `heal` | the trainer's jobs: health read, a 10 m drop (`SET_ENTITY_COORDS`), 6 s later health read and the heal, 2 s later health read | `p10 heal: heal: health 150 of 200 -> 200 of 200` |
| p11 `godmode` | god mode on (as its row), a 10 m drop, health read 6 s later, god mode off | health at its most after the landing; `god mode off after N refills` |
| p12 `seatspawn` | the first cheat vehicle `IS_MODEL_A_VEHICLE` says 1 for (else a comet): `REQUEST_MODEL`, 2 s later the factory spawn with the player put in; 4 s later the vehicle the factory gave and the player's vehicle global | sitting in that vehicle; `the factory's vehicle 0x... is the player's vehicle global: seated` |
| p13 `clothes` | what the player wears read; 2 s later its first item (else outfit) taken off; 3 s later read and put back; 3 s later read; compared with the first reading | the piece gone, then back; `the player wears what they wore before the step` |
| p14 `menuspawn` | an annihilator asked for as the F2 menu's row asks (`spawn_annihilator`); 12 s later the trainer's last vehicle | the spawn's own lines; `the trainer's last vehicle now: 0x...` |
| p15 `redress` | 20 s after it begins "clothes off" as the menu asks, 12 s later "clothes on", 12 s later what the player wears; skipped with `PALMLINE_NO_NUDITY` on | the player undressed, then dressed again, outfits included |
| p16 `catalog` | the vehicle list asked for as F2's opening asks; 4 s later its count and first 15 entries (hash, name, make, class); its first vehicle asked for as its row asks (`spawn_<hash>`); 12 s later the trainer's last vehicle | `p16 catalog: the game's own list: N vehicles; the first 15:` with sensible names and classes; that vehicle in front of the player (or the fallback's lines and why) |
| p17 `gps` | nothing but `GET_ENTITY_COORDS`: waits up to 60 s for a map waypoint (read from the game's waypoint object), 5 s for its route; dump 1: the waypoint, the player's place, the waypoint object (0x200 bytes as words and floats) and what its words point to, copies of the waypoint's place, and runs of points (4 or more, 8 to 32 bytes apart, 0.5 to 200 m from one to the next, inside the box of player and waypoint plus 200 m) in the game's systems block around the waypoint, `.data` and near the copies; dump 2 10 s later with what changed; then the heap walk (off with `PALMLINE_GPS_PROBE_HEAP=0`) and its runs read again 5 s later | `run at 0x... 16 bytes apart, N points: first (...) [.. m from the player], last (...) [.. m from the waypoint] END TO END`: the route; `again 0x...: CHANGED` when it moves as the player drives |
| p18 `strip` | every piece worn taken off on its own, each followed by a reading of what is worn; then all of them back on | what each piece is (an item that leaves floating parts is a body part) |
| p19 `each` | each named item off for a moment and back on | the item gone and back |
| p20 `lookmodels` | the look models looked up (Mandy, Mona Lisa, Lucia): index, type, outfit key, clothing set, bucket | `L0` lines; nothing changes |
| p21 `looktables` | their outfit tables, every entry | `L1` lines; nothing changes |
| p22 `lookids` | Mandy's outfit ids made, in memory or not, with their records; those not in memory asked for, then read again after their streaming | `L2` lines; nothing worn changes |
| p23 `look` | the look on (`L3`, `PALMLINE_TRAINER_PROBE_LOOK`, `PALMLINE_TRAINER_PROBE_LOOK_OUTFIT`) and undone (`L4`), with readings around both | `p23 look: the player wears what she wore before the look` |
| p24 `swapread` | nothing changed: the bytes of `CHANGE_PLAYER_PED` and the camera code checked, the player's ped, model and camera read | `p24 swapread: CHANGE_PLAYER_PED ...`, `p24 swapread: camera code checked: ...` |
| p25 `swap` | a ped of `PALMLINE_TRAINER_PROBE_SWAP`'s model made beside the player by the spawn queue; `CHANGE_PLAYER_PED` with `PALMLINE_TRAINER_PROBE_SWAP_BOOLS`; the camera's director reset (`PALMLINE_TRAINER_PROBE_SWAP_CAMRESET`); every second for `PALMLINE_TRAINER_PROBE_SWAP_SHOW` s the player's ped, model and camera (`cam <when>: ...`); then back and the made ped deleted. Not in a vehicle | the camera 2 to 3 m behind the new ped; `p25 swap: the player is the own ped again, as before` |

p4 calls an internal function, not a script command: only after its first
bytes and the game's own call of it (the comet cheat's `movabs rcx, <comet>`
then `call` to it) were found in the image. The candidates (p1's
`HAS_MODEL_LOADED`, p5 to p9) are checked by their bytes as the commands
are, each alone; a candidate whose bytes differ is left out
(`... is not checked in this build: not called`). The probe's lines come
at info level; `trainer probe: every step ran; the probe is over` ends it.
p10 to p13 queue the trainer's own jobs (each skipped where its feature does
not run in the build); the jobs' lines carry the step's label
(`trainer probe: p13 clothes: item_1a2b3c4d: taken off ...`). With
`PALMLINE_NO_NUDITY` on, p13 takes nothing off.

### Developer switch: script commands after the in-game tick

`PALMLINE_MOD_TICK=1` calls four read-only script commands (the clock's
hour and minute, the player's ped and its position) right after the
game's in-game tick and logs them once a second with the thread they ran
on, how far the player moved since the line before, the F1 menu's pause
and whether F1 or F2 is open (so a run shows the world standing still
under F1 and not under F2); the F1 pause's own lines then come at info
level. `PALMLINE_MOD_TICK=write` also sets the clock once, twelve hours on.
The commands' addresses are checked against the game's bytes at start; on
a mismatch nothing is called and one line says why. It is a test of the
path the mod host uses (the same check, the same place), not a feature,
and goes once the host is checked in game.

---

## 7. SDK mods in the game

`palmline.exe run` starts the mod host before the game runs when at least
one SDK mod is `ready`; without one nothing of this runs.
`PALMLINE_NO_MODS=sdk` leaves SDK mods out (legacy files still load),
`PALMLINE_NO_MODS=1` every mod.

- **Start.** The script commands of the game build are checked against
  its bytes (as `PALMLINE_MOD_TICK` does); then every ready SDK mod is
  loaded and its `palmline_mod_v1` called, in load order, and the
  watchdog starts. The log says per mod `mod hello: started (0.1.0)` or
  `mod host: hello 0.1.0 does not run: <reason>`, then
  `mod host: 1 of 1 SDK mods run, after each in-game tick; game API: 19
  verified script commands (PLAYER_PED_ID, ...); native catalog: N more
  commands proven by the image, M left out`. On a build whose
  commands differ the mods still run, with no game API
  (`PLM_HOST_GAME_API` clear; `game API` reads `no game API: <reason>`).
- **The tick.** After each of the game's in-game ticks, on its update
  thread (the place `PALMLINE_MOD_TICK` was checked at in game): first
  `PLM_EVENT_GAME_READY`, once, at the first tick with a player ped
  (`mod host: the game is ready (a player ped at in-game frame N)`); then
  what other threads queued (slots, the menu's events), the mods' queued
  tasks, and `PLM_EVENT_TICK`. The mods tick as often as the game's
  in-game tick runs; whether it runs on loading screens and in the start
  menu is to be checked in game (it ran before the player was placed).
- **Events sent in this build:** `TICK`, `GAME_READY`, `MENU_OPEN`,
  `MENU_CLOSE`. The others can be subscribed to and are not sent yet:
  Palmline does not detect them.
- **The game API** answers only inside a callback the host runs on the
  game thread (else `PLM_E_WRONG_THREAD`), and only with verified commands
  (else `PLM_E_UNSUPPORTED`):
  - `cmd_call`: any command of the verified table, up to 32 argument and 8
    result slots. Build 1.0.2.1's table is below (*Build 1.0.2.1's script
    commands*).
  - `player_ped` (`PLM_E_GONE` while there is none) and `entity_position`.
    The game's entity handles are 16 bytes; the host names them with the
    ABI's 8 (slot + 1, generation), up to 256 at once; a name whose slot
    was given to another entity since gives `PLM_E_GONE`.
  - `entity_set_position` through `SET_ENTITY_COORDS`, its flags and float
    zero; a position that is not finite gives `PLM_E_ARGS` and calls
    nothing. Not yet called in game: the example's `lift` is the first
    thing to try it with.
  - `key_down`: Windows virtual-key codes, while the game's window has the
    focus and neither Palmline menu is open.
- **Crashes.** When the game crashes, the crash report asks the host
  whose fault it was: the mod whose DLL holds the faulting address or a
  return address up the stack, else the mod whose callback ran on the
  faulting thread. That mod is quarantined, and the report says
  `the crash is the mod <id>'s (...): quarantined, it does not load at the
  next start`.
- **Hangs and faults** as in section 3 (quarantine): a callback over 5 s,
  or a fault the mod reports, turns it off and quarantines it.
- Mods are not unloaded when the game ends (their unload callback runs
  only on the game thread, which is gone by then); keep nothing there
  that must be written.

### Build 1.0.2.1's script commands

`crates/palmline-game/src/commands.rs`. Every hash below is verified: the
host finds the handler's first bytes and its `movabs` of that hash in the
running image before anything is called. "Called in game" says whether
Palmline has called it in the game yet; what a command does is its source's
reading, or ours. The names are the older title's for what each was read to do.
Arguments: a handle takes two slots, a vector two (`x, y` in the first,
`z` in the second), anything else one.

| Command | Hash | Arguments -> result | Source | Called in game |
|---|---|---|---|---|
| `PLAYER_PED_ID` | `0x6471F11FF69D8A77` | `() -> handle` | El1xr | yes (`PALMLINE_MOD_TICK`) |
| `GET_ENTITY_COORDS` | `0x6C660BB25792A0F9` | `(handle, bool false) -> vec3` | El1xr, triumph-rebuild | yes |
| `GET_CLOCK_HOURS` | `0x3D4E6E6637D30DF7` | `() -> int` | El1xr | yes |
| `GET_CLOCK_MINUTES` | `0x47DC2440B1E9DDCE` | `() -> int` | El1xr | verified, not yet called in game |
| `SET_CLOCK_TIME` | `0x04D21127C5AD3A60` | `(hour, minute, second, bool false)` | El1xr | verified, not yet called in game |
| `PAUSE_CLOCK` | `0x6D40C881B2E5A6F3` | `(bool)` | El1xr | verified, not yet called in game |
| `IS_CLOCK_PAUSED` | `0xE140157F368C1995` | `() -> bool` | El1xr | verified, not yet called in game |
| `GET_ENTITY_HEALTH` | `0x158C3F087DC97878` | `(handle) -> int` | El1xr | verified, not yet called in game |
| `GET_ENTITY_MAX_HEALTH` | `0x92E8F3C3EA28A89F` | `(handle) -> int` | El1xr | verified, not yet called in game |
| `SET_ENTITY_COORDS` | `0x53E25C7ADC65CCAE` | `(handle, vec3, bool, bool, bool, float)`, pass zeros | our reading of the executable | verified, not yet called in game |
| `SET_TIME_SCALE` | `0xAF7AB7A9697D509F` | `(float scale)`, 1.0 normal | our reading of the executable | verified; called by the F1 menu's pause (0.0 open, 1.0 closed), not yet seen in game |
| `REQUEST_MODEL` | `0x9DB903CF05D701C5` | `(u64 model)` | our reading; ScriptHook VI NativeDB (CC BY 4.0) agrees | verified; called by the trainer's spawn and the MP puppet. Until 2026-12-12 the two hashes of this and the next row were swapped (every request let go of the model) |
| `SET_MODEL_AS_NO_LONGER_NEEDED` | `0xD742B065B5269106` | `(u64 model)` | our reading; NativeDB agrees | verified; called by the trainer's spawn |
| `HAS_MODEL_LOADED` | `0x622A2E49ED7C4747` | `(u64 model) -> bool` | our reading; NativeDB agrees | called in game (probe of 2026-12-11): 1 for both story models (player_story000_00/_01, both loaded), while `HAS_MODEL_LOADED_A` said 0 for them; comet stayed 0 for 300 ticks after `REQUEST_MODEL` (not streamed: not registered then, or the request needs a script context; open) |
| `IS_MODEL_A_VEHICLE` | `0xD21824F5CAB09D98` | `(u64 model) -> bool` | our reading | called in game (probe of 2026-12-09): 1 for a vehicle model in memory (sanchez), 0 for vehicle models not registered at that moment |
| `IS_MODEL_A_PED` | `0x292E82253C0F6216` | `(u64 model) -> bool` | our reading | verified, not yet called in game |
| `SET_ENTITY_HEADING` | `0xBA3B9AE430D463F9` | `(handle, float radians)` | our reading; El1xr lists it as a float setter | verified, not yet called in game |
| `GET_ENTITY_HEADING` | `0x91D0AAF83DCF226A` | `(handle) -> float radians` | our reading | verified, not yet called in game |
| `SET_WANTED_LEVEL` | `0x88C97E5E37D82C5F` | `(handle ped, int level)`, 0 clears, above 0 raises (NativeDB: VI_RAISE_PLAYER_WANTED_LEVEL) | our reading; ProjectLeonida-mandy's menu calls the same inner function | verified; called by the trainer, not yet seen in game |
| `GET_WANTED_LEVEL` | `0xF6740262543ACD06` | `(handle ped) -> int` | our reading | verified, not yet called in game |
| `SET_ENTITY_VELOCITY` | `0x91692E90E3664484` | `(handle, vec3)` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_ENTITY_VELOCITY` | `0x27306B56B7FA2D4E` | not called by a mod yet | VISE (MIT), its native table | verified, not yet called in game |
| `SET_ENTITY_ROTATION` | `0x0121BBE16337CEB2` | `(handle, vec3 radians, int order 2, 0)` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_ENTITY_ROTATION` | `0x3CD34B701F635079` | `(handle, int order 2) -> vec3 radians` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_ENTITY_FORWARD_VECTOR` | `0xA44F6468DBED263F` | `(handle) -> vec3` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_ENTITY_SPEED` | `0x5ACC207E04945AEF` | `(handle) -> float` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_ENTITY_HEIGHT_ABOVE_GROUND` | `0x5F709C16F2C4A451` | `(handle) -> float` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_ENTITY_IN_AIR` | `0xB68DFF497791C813` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |
| `SET_ENTITY_ANGULAR_VELOCITY` | `0x6C024422F1CAC1EA` | `(handle, vec3)` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_VEHICLE_PED_IS_USING` | `0xE5D157829F6B52FE` | `(handle ped, 0) -> handle` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_PED_IN_ANY_VEHICLE` | `0xE2DA35F466854298` | not called by a mod yet | VISE (MIT), its native table | verified, not yet called in game |
| `GET_PED_IN_VEHICLE_SEAT` | `0x8F49AC9944BF22DD` | `(handle vehicle, int seat) -> handle` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_VEHICLE_SIREN_ON` | `0x2BD8340A7E0612F6` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_VEHICLE_SIREN_AUDIO_ON` | `0xC32047AEEAF9E21B` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |
| `SET_VEHICLE_HAS_MUTED_SIRENS` | `0xA8F21F3C1960BF50` | `(handle, bool)` | VISE (MIT), its native table | verified, not yet called in game |
| `SET_VEHICLE_SPECIAL_LIGHTS` | `0x1B9107B9A2DDFF65` | `(handle, bool)` | VISE (MIT), its native table | verified, not yet called in game |
| `SET_VEHICLE_SIREN` | `0xBF8DB1700AE93DC1` | `(handle, bool)` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_VEHICLE_ON_ALL_WHEELS` | `0xD69AB11FF2A2EE6A` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_VEHICLE_ESTIMATED_MAX_SPEED` | `0x6EAD60F401AD0CBB` | `(handle) -> float` | VISE (MIT), its native table | verified, not yet called in game |
| `SET_UNAVAILABLE_CONTENT_LOCATION` | `0x4FE6BB85FEA33ED6` | `(u32 place hash, bool false)` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_VEHICLE_CLASS` | `0xB9A1D69F41F0839E` | `(handle) -> int` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_LAW_ENFORCEMENT_VEHICLE` | `0x1A222320871FDED3` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_CONTROL_NORMAL` | `0xACD84A9C13C36472` | `(0, u32 input name hash) -> float` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_CONTROL_JUST_PRESSED` | `0xE224B6D0A7FBE8EF` | not called by a mod yet | VISE (MIT), its native table | verified, not yet called in game |
| `DISABLE_CONTROL_ACTION` | `0xF863094301664992` | not called by a mod yet | VISE (MIT), its native table | verified, not yet called in game |
| `DOES_ENTITY_EXIST` | `0xD1F0E9882BD42914` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |
| `GET_ENTITY_SPEED_VECTOR` | `0x95BE623A0D24F67E` | `(handle, bool false) -> vec3` | VISE (MIT), its native table | verified, not yet called in game |
| `IS_VEHICLE_HANDBRAKE_ON` | `0x2BDACD959D4223F0` | `(handle) -> bool` | VISE (MIT), its native table | verified, not yet called in game |

What the less plain ones do, as read:

- `PAUSE_CLOCK` stores its bool in a global byte (which `IS_CLOCK_PAUSED`
  returns; the NativeDB's guess IS_CINEMATIC_IDLE_CAM_RENDERING for that
  getter does not fit: it reads exactly this byte) and in a flag of the clock's owner. It is a pause of the time of
  day at most (El1xr reads it as one), not of the game: people, cars and
  physics go on.
- `SET_TIME_SCALE` stores the scripts' request in one of seven time-scale
  requests; the game's effective scale is the least of them, and about
  thirty places of the game read it, several multiplying a time step by
  it. 0.0 may stop the world behind a menu: the F1 menu asks for it while
  it is open (`PALMLINE_MENU_PAUSE`); to be checked in game, as is whether
  sound and the game's own interface go on under it, and whether the global
  lock flag (which makes the command ignore the call) is ever set.
- `SET_ENTITY_COORDS` checks that the place is in the world's range, then
  hands it to the ped's, vehicle's or object's own move by the entity's
  type. Its three flags and its float are not read yet; zeros are what the
  host passes.

- A model is named by its hash: the low 64 bits of MurmurHash3 x64_128 of
  the lowercase name, seed 0 (`palmline_game::models::model_hash`; comet
  is `0xC39F87F8ECBDA3FB`, Lucia's `player_story000_00`
  `0x6B13B6B43F959856`). The game has no command that hashes a name.
- `REQUEST_MODEL` keeps the model asked for in the scripts' request table
  until `SET_MODEL_AS_NO_LONGER_NEEDED`; for a vehicle it asks for the
  models it needs too.
- `SET_WANTED_LEVEL` and `GET_WANTED_LEVEL` take the ped (`player_ped`),
  not a player id; the level is set at once.
- The angles of the heading commands are radians; `SET_ENTITY_HEADING`
  wraps its angle.

Not in the table, for want of a source that pins them: the game timer, a
pause of the whole game, creating a vehicle by a command, putting the
player into a vehicle, a ped's clothing, the player's model, invincibility,
health, the waypoint and the ground's height. For several of them the
table holds **candidates** (`Commands::candidates`: `HAS_MODEL_LOADED`
twice, `IS_MODEL_VALID`, `CREATE_VEHICLE`, `SET_PED_INTO_VEHICLE` twice, 15
invincibility candidates of El1xr's, 16 no-argument getters of which one
may be the waypoint, three ground-height ones): their bytes are checked
like the commands', but only the trainer probe calls them, never a mod
or a menu row. The table also holds one internal function, the game's
vehicle-cheat spawn (`SPAWN_VEHICLE_HELPER`, found through the cheat table
by ProjectLeonida-mandy and read again by us), checked by its first bytes
and by the game's own call of it with comet's hash
(`palmline_game::commands::verify_function`); the trainer's spawn uses it
where the factory's code did not pass. The trainer's heal, god mode,
factory spawn, seat and clothes call the game's internal functions listed
in `palmline_game::title_code` instead (not script commands; mods cannot
call them).

---

### The built-in mods

The package ships four SDK mods of its own in `mods\` (source in the repository's
`mods\`, built by `scripts\build-builtin-mods.ps1`, each with its source in its folder).
The dashboard is **on** by default; the others are **off** until switched on in F1 > Mod
settings. Their actions can be put on a hotkey slot (F1 > Mod hotkeys). None has been run in
the game yet (the first three as of 2026-12-12, the dashboard as of 2026-12-19).

| Mod | Settings | Action | From |
|---|---|---|---|
| `lightbar`: driving an emergency vehicle, the game's siren button goes lights only, then lights and siren, then off | `enabled`, `police_only` | `cycle`: the next stage | lightbar by keiranross (GPL-3.0) |
| `open-interiors`: the story's "unavailable" flag cleared on 733 places with interiors, every 20 s (best on a save of its own) | `story_places` | | open-all-interiors by AvixWinner (GPL-3.0) |
| `flying-cars`: at speed, nose up (stick back, Down or Num 5) and the car flies where its nose points | `enabled`, `invert_pitch` | `toggle` | FlyingCars by iMex6K (MIT) |
| `speedometer`: a dashboard while driving, as a car's instrument cluster: speed, engine speed with its red zone, gear, fuel, the engine's, body's and tank's condition with a warning before the engine fails, each tyre (sound, damaged, flat or gone) seen from above; a round dial, large figures or a low strip (mod ABI 1.2) | `enabled`, `style`, `position`, `offset_x`, `offset_y`, `size`, `opacity`, `units`, `show_rpm`, `show_gear`, `show_fuel`, `show_condition`, `show_tyres`, `passenger`, `text_size`, `theme`, `accent`, and a hex colour each: `accent_color`, `needle_color`, `background_color`, `text_color`, `warning_color`, `redzone_color`, `tyre_ok_color`, `tyre_damaged_color`, `tyre_flat_color` | | our own |

The dashboard's values are the game's, read through commands of the native catalog: the speed,
the engine's speed (the mean turning rate of the vehicle's engines, in revolutions a minute),
the fuel (what the tanks hold of their capacity), the engine's, body's and fuel tank's health
and each tyre's state (`_GET_VEHICLE_ENGINE_RPM`, `_GET_VEHICLE_PETROL_CAPACITY_AND_LEVEL` and
`_IS_VEHICLE_TYRE_BURST` in the SDK's `natives`, named for it; `mods/speedometer/src/game.rs`);
on a 1.3 host the tyres come from `vehicle_wheels` instead, and on a 1.4 host the **gear**
from `vehicle_gears`: the gearbox's own gear (R in reverse, `-` with the engine off), shown
without a mark. The three healths are parts of whole in this build (1 sound, 0 failed; the
body's command reads back 0.2 + 0.8 of the body's health), shown as such. Where the gearbox is
not read, the gear is learned per vehicle (each gear is a steady part of the speed to the
engine's speed, met while every wheel is on the ground; the gear shown is its rank among those
seen, never more than 6, 5 on a motorcycle) and marked `EST`. The **engine's top** is not the
game's: it is learned per vehicle (the highest engine speed seen, at least 6,000 rpm). It reads the motion and draws every game tick, and
draws nothing while the game's HUD is away (`hud_hidden`: a menu, the paused game, the
cinematic camera, a cut scene, a fade). A tyre is green when its health is full, yellow at
any damage (a burst tyre still holding some air included) and red when flat on the rim (its
health at 0) or its wheel gone (the game no longer has the wheel); on an older host, with the
tyre command only, a missing wheel reads as sound, so a wheel that read damaged or flat and
then sound without a repair is taken as gone. On a 1.4 host a wheel bent or hit itself (the
damage that makes the steering pull) shows yellow on a sound tyre as well: its damage above
0.001, the one point of 1000 a tyre is allowed too; a flat tyre stays red. The build has no command for a locked, spinning or sliding
wheel, so those show nothing; a vehicle's middle wheels show once the game has them. The dashboard stands at the bottom right of the safe area by default,
clear of the radar at the bottom left.

Input names for `GET_CONTROL_NORMAL` and the like are the game's name hash of the name
(`joaat`, Jenkins one-at-a-time over the lowercase name: `INPUT_VEH_MOVE_UD` is
`0x8A81C00C`; `mods/flying-cars/src/game.rs`).

---

## 8. Replacing game files (file overrides)

A mods folder can hold files that the game reads **in place of its own**:
data files (`.meta`, `.xml`, `.ymt`, ...) and single streamed assets
(models, textures). Nothing in the game folder is changed, no archive is
rebuilt, and taking a file out of the mods folder undoes it. The layout is
VISE's (`docs/vfs-modding-guide.md` of keiranross/VISE), so a pack made for
VISE's `mods\` works here as it is.

Build 1.0.2.1 only. With no override file in any mods folder nothing is
hooked and nothing is paid. `PALMLINE_FILE_OVERRIDES=0` turns it off,
`PALMLINE_NO_MODS=1` too (see [environment-variables.md](environment-variables.md)).
The launcher needs no change: the files lie in the same mods folders as the
mods (section 1) and are not mods (`mods list` does not show them).

### Where the files go

In any of the mods folders of section 1 (the package's `mods\` first). A
folder directly in `mods\` is a **mount**, named as the game names it,
unless it holds a `mod.toml` (then it is an SDK mod) or its name starts
with `.` (`.disabled\`). `stream\` is the folder of streamed assets.

```text
Palmline\mods\
  common\                        mount common:/
    data\
      handling.meta              replaces common:/data/handling.meta
  platform\                      mount platform:/
    data\events.ymt             replaces platform:/data/events.ymt
  update\ ...                    mount update:/ (any name the game uses: g, dlc..., ...)
  stream\                        streamed assets, by file name, any subfolder
    my_car_pack\
      README.txt                 ignored (not an asset)
      <model>.ztd                replaces the game's <model>.ztd (texture dictionary)
      <model>.zft                replaces the game's <model>.zft (fragment: the model)
  hello\mod.toml ...             an SDK mod: not a mount
  .disabled\common\...           not looked at
```

| Loose file | Replaces |
|---|---|
| `mods\common\data\handling.meta` | `common:/data/handling.meta` |
| `mods\platform\data\events.ymt` | `platform:/data/events.ymt` |
| `mods\update\x64\data\x.xml` | `update:/x64/data/x.xml` |
| `mods\g\data\x.bin` | `g:/data/x.bin` (the game's package) |

Rules:

- Names match **without regard to case**, and `/` and `\` are the same, as
  in the game. A mount name is 1 to 32 letters, digits, `_` or `-`.
- When two files claim the same game path (or the same stream file name),
  the one in the earlier mods folder wins, then the first by name; the log
  counts the others as duplicates.
- **No way out of the mods folder:** the files are found by listing the
  folders, so `..` and absolute paths cannot occur; links and junctions are
  not followed (and counted in the log); what the game is given is a path
  built from that listing, never from the game's own string.
- A path under its mods folder may be at most 250 characters (the game's
  buffer is 256); longer ones are left out and counted.
- `.rpf` files are not taken: whole archives are not replaced.
- In `stream\` only files ending in `.z` and 2 to 5 letters or digits are
  assets (`.ztd`, `.zdr`, `.zft`, `.zcd`, `.zdd`, `.zbn`, `.zmap`, `.ztyp`,
  `.zmt`, ...); anything else (a readme) is ignored.
- The files are read once, at the start: a change needs a new start.

### What happens in the game

- **Loose files**: the game finds the device for every path it opens
  through `rage::fiDevice::GetDevice`. For a path that has a loose file it
  gets the game's own local-disk device, which reads the file from the mods
  folder (given to the game as a drive letter of its own, like `G:` for the
  package). Only paths opened for reading are redirected; the game never
  writes into a mods folder. A file the game reads through a path of its
  own that does not go through `GetDevice`, or reads from an archive by
  another way, is not replaced.
- **Stream files**: the game registers every streamed asset of an archive
  when it mounts the archive (`strPackfileManager::RegisterStreamingFile`).
  The first time it does so after its loose-file streamer exists, Palmline
  hands every stream file to that streamer, which reads its type (from the
  extension) and its name's hashes. From then on an archive entry of the
  same type and name is registered as the loose file instead.
  Not handled yet (VISE does them through a pass on the game's thread):
  - assets with **new names** (add-ons): only stock assets are replaced;
  - archives registered **before** the streamer existed: the log counts
    them ("... archive entries registered before the streamer existed");
  - assets already registered when the replacement is bound.
- A streamed asset must be a resource of this build (`RSC8`, with the
  version the game's module expects). A file of another build or game is
  refused by the game's own check and the asset is then missing (an
  invisible car, a grey texture), not replaced.

### The log

At the start one line says what was found, for example:

```text
file overrides: 1 loose file(s) over 1 mount(s) [common:/], 2 stream file(s); left out: 1 (links 0, bad names 0, too long 0, .rpf 0, duplicates 0, not assets 1, over the limit 0); hooked: loose files (fiDevice::GetDevice, fiDeviceLocal::FixName), stream files (strPackfileManager::RegisterStreamingFile); PALMLINE_FILE_OVERRIDES=0 turns them off
```

or, with nothing to do, `file overrides: none indexed in ... ; nothing placed`.
Then, while the game runs:

- `file overrides: common:/data/handling.meta read from ...\mods\common\data\handling.meta`:
  the first time the game opens that file (each file once, 256 lines at most);
- `file overrides: 2 of 2 stream file(s) given to the game's streamer (0 not); 0 archive entries registered before the streamer existed were not looked at`;
- `file overrides: ...\mods\stream\my_car_pack\<model>.ztd replaces the archive's <model>.ztd (entry 0x..., type ...)`:
  an archive entry was registered as the loose file.

**Which paths does the game ask for?** `PALMLINE_FILE_OVERRIDES_LOG=1`
(a developer switch) writes each path the game asks `GetDevice` for into the
log once (`file overrides: the title asks for common:/data/... (to read)`,
4000 paths at most), also with no override file. Use it to find the path
of a file to replace.

### Worked example: a car's texture

You have a texture dictionary for this build made for a car whose model is
named `<model>` in the game (made with a tool that writes build 1.0.2.1's
`RSC8` resources; the name must be the game's own file name, which an
archive tool shows).

1. Put it at `Palmline\mods\stream\my_car_paint\<model>.ztd` (the folder
   name is yours; the file name is the game's).
2. Start Palmline. The first log line says `1 stream file(s)`; once the
   game mounts its archives:
   `file overrides: 1 of 1 stream file(s) given to the game's streamer`,
   and, if the game registers that asset afterwards,
   `file overrides: ...\<model>.ztd replaces the archive's <model>.ztd ...`.
3. Spawn or find the car: it has the new texture.
4. To undo it, delete the file or move `my_car_paint\` to `mods\.disabled\`.

A model works the same with its `.zft` (vehicles, with `<model>_hi.zft` for
the near detail level) or `.zdr` (props), usually with its `.ztd` beside it.
A data file works the same under its mount:
`Palmline\mods\common\data\<file>` for `common:/data/<file>`.

## 9. The Raxu menu's data files

Raxu's F8 menu (a fork of "worldsmith by worldsmithh", GPL-3.0-or-later)
reads lists of the game's models: their names, sizes and keys. Nobody
publishes them, as they are made from the game, so Palmline makes them on
the player's PC from the player's own copy, once per game build, into the
folder in `PALMLINE_RAXU_DATA` (default `raxu-data` under
`PALMLINE_CACHE_DIR`; set by the runtime when it is not set). Build
1.0.2.1 only. `PALMLINE_RAXU_DATA_MAKE=0` turns it off, `force` (a
developer switch) makes them again.

### How they are made

1. 30 s after the player is in the world, a thread of its own (background
   priority: low CPU and disk priority) reads the game's model store: every
   model's 64-bit key, its type (vehicle, ped, others) and its bounding
   box. Only reads that cannot fault; nothing of the game is called or
   changed.
2. It reads the names the game's files hold: the zlib streams of
   `common.rpf`, `data.rpf` (the game's text: speakers' names, the
   vehicles' preset labels; the weapons' drawables) and `packs.rpf` (the
   peds' and animals' drawables), about 6 GB read, about 50 s of one core
   (measured with the files in the system's cache; longer from a cold disk).
   Every word is tried as a model name, with its `_`-parts and, for single
   words and pairs, with the peds' and animals' prefixes (`cs_`, `ig_`,
   `u_f_o_`, `crm_`, ...): a model's key is the low 64 bits of MurmurHash3
   x64_128 of its lowercase name, so a name is kept only where a model of
   exactly that key exists.
3. It writes the files whole (each into a temporary file, then renamed),
   then the stamp `palmline-made.txt` (the build, the generator's version,
   the files it wrote). A start of the same build with the stamp and its
   files there skips everything. A file in the folder that the runtime did
   not make (one put there by hand) is never overwritten.

### The files

| File | Rows | Made from |
|---|---|---|
| `ped-models.tsv` | `key<TAB>index<TAB>name`, every ped model; `?` where no name was found (the menu lists those by key) | the store, names from the files |
| `vehicles.txt` | `key name WxDxH`, the named vehicle models | the store, names from the game's text and preset labels |
| `vehicle-names.txt` | one vehicle model name a line | the same |
| `weapon-models.txt` | `key name WxDxH`, the models named `w_...` | the store, names of the weapons' drawables |
| `names.txt` | `key name WxDxH`, other named models up to 10 m across (the menu's Props page) | the store |
| `names2.txt` | the same, bigger ones (the Buildings page) | the store |
| `animals.tsv` | `key<TAB>group<TAB>name`, ped models named `cr?_...` (worldsmith's "Play as an animal"; the group by the name's words) | the store, names of the animals' drawables |

Keys are 16 lowercase hex digits. Not made: `props.txt` (the F10/F11
list), `vehicle-presets.tsv`, `unique-variants.tsv`, `liveries.tsv`,
`property-names.tsv` and worldsmith's `emotes.tsv`, `vehicle-slots.tsv`,
`prop-catalogue.tsv`: hand-made lists, or names the game keeps only as
hashes of a form not known yet. The menu works without them (hex labels,
"paint 1", empty pages).

What is not found: most ambient and service peds (`a_`, `s_`, `g_`) are
assembled from shared parts and their names are in none of these files, so
they stay `?`; props and buildings of the map are in `levels.rpf` (76 GB,
not read), so `names.txt` holds few. Story characters (`cs_`) and animals
are named well.

### The log

```text
raxu data: the Raxu menu's lists are made once for this game build after the world is there; PALMLINE_RAXU_DATA_MAKE=0 turns it off
raxu data: N models in the game's model store (N slots taken, 0 unreadable; type 1: ..., type 5: ..., type 6: ...; cs_mandy is model ... of type 6) read in ... ms
raxu data: K of N models named from ... tokens (... names tried) of common.rpf (...), data.rpf (...), packs.rpf (...) in ... s
raxu data: wrote names.txt ..., vehicles.txt ..., ped-models.tsv ... to <folder>; C story characters (cs_) named, P of Q ped models; the menu reads them at its next start
```

A later start: `raxu data: the lists for this game build are in <folder>
(PALMLINE_RAXU_DATA_MAKE=force makes them again)`.

---

## Credits

The built-in mod menu: Palmline by Raxu – https://github.com/Raxu14/palmline,
based on worldsmith by worldsmithh –
https://github.com/worldsmithh/WorldSmithTrainerVI (GPL-3.0-or-later with the
attribution term of `third_party/raxu-menu/NOTICE.md`). Some of its function
ids come from the NativeDB of ScriptHook VI
(https://github.com/modpapi/scripthook-vi), CC BY 4.0
(https://creativecommons.org/licenses/by/4.0/). No third-party art is used.

The mod ABI and the SDK are Palmline's own code. Some of their ideas (one
stable C table of host functions, script commands only from a table the host
verified for the game build, entity handles that carry a generation, per-mod
settings and storage) follow the work of an anonymous modder, with their
consent.

The script commands' hashes come from El1xr (kylepelham/El1xr, commit
cdf6cdf5, GPL-3.0-or-later) and triumph-rebuild (jleybourne/triumph-rebuild,
commit a947376, GPL-3.0-only), or from our own reading of the executable;
NOTICE.md says which. The model hash's formula, the vehicle-cheat spawn
function and the story characters' model names are also documented by
ProjectLeonida-mandy (commit aa918e5d9f, GPL-3.0). The trainer's heal, god
mode, factory spawn, seat and clothing calls, their byte checks and the way
onto the game's task queue are ported from ReVictory-RDNA3
(VGLALALA/ReVictory-RDNA3, commit 9052c60, `crates/larp-hle/src/rv/cheats.rs`,
GPL-3.0), which builds on ReTerryDavis/ReVIctory; its vehicle list (the
game's metadata store, names and classes) from ReVictory-RDNA3 at 17a95ed
(`crates/victory-hle/src/title_cheats.rs`, GPL-3.0); the reading of what the
player wears and the "no nudity" guard are our own, as is the rest of the
trainer's code.

The Raxu menu's data files (section 9): their formats are read from the
menus' own parsers, Raxu's palmline and worldsmith ("worldsmith by
worldsmithh" and the worldsmith contributors, GPL-3.0-or-later); the model
store's count and which files hold the names are our own reading; the
archives' zlib-stream layout and that resources carry their names inside
follow ProjectLeonida-mandy's notes (`docs/rpf.md`,
`docs/resource_names.md`, GPL-3.0, read in the Kalpajit0406-Pink fork); the
code is Palmline's.

The file overrides (section 8) follow VISE (keiranross/VISE, a fork of
letilav0/VISE, MIT, Copyright (c) letilav0): its folder layout, the hooked
functions and their addresses (`docs/vfs-modding-guide.md`,
`docs/re-deep/rage9-fidevice-vfs-1.0.2.1.md`, `plugins/vise-vfs`), each
address checked again against the executable; the code is Palmline's.
