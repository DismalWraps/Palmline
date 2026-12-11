# `palmline controls --list`: what can be bound

`palmline controls --list` prints everything a launcher needs to build a binding editor for the controls file (`controls.ini`, or the file `PALMLINE_CONTROLS_INI` names): the actions of keyboard and mouse with their groups, labels and defaults, every key and mouse button name with its Windows virtual-key code, every pad button with its XInput and SDL codes, and the file's options. A launcher should read this list rather than hardcode it. [`controls-list.txt`](controls-list.txt) is the list as this build prints it (a test keeps the two equal).

`palmline controls` (without `--list`) prints which file a run would read and every line in it that is not understood (see the end of this page).

## Format

- UTF-8 text on stdout, one record per line, lines end in `\n`.
- A record is fields split by one tab (`\t`). No field is empty and none has a tab or a line break in it. `-` stands for "none".
- The first field names the record. A reader skips records it does not know: new kinds may be added within the same version.
- A field holding a list has its items split by one space.
- The first line is `palmline-controls<TAB><version>`; the version is `1`. It goes up only when a record that exists changes its fields or their meaning.
- The last line is `end`. A list without it was cut off.
- Records come in this order: `group`, `action`, `key` and `mouse` (mixed, by virtual-key code), `pad`, `option`, `unbind`, `end`. The order within each kind is stable.

## Records

### `group`: the groups actions are shown in

`group  <id>  <order>  <English label>  <German label>`

The ids are `movement`, `combat`, `vehicle`, `flight`, `menu_map`, `dpad`; `order` counts from 1. More groups may come: a reader shows any group it is given.

### `action`: one keyboard and mouse action

`action  <id>  <group>  <order>  <English label>  <German label>  <default key>  <default mouse button>  <pad buttons>  <aliases>`

- `id` is the action's key in the controls file (`sprint = Shift`). It is stable.
- `order` counts from 1 within the group.
- `default key` is the key name the action has when the file does not set it, as the file writes it (a `key` or `mouse` record's name), or `-` when it has none: such an action (`walk`, `horn`, the `flight` group, ...) does nothing until the file gives it a key, unless it has a default mouse button (`left_stick_drag`).
- `default mouse button` is the mouse button that does the action too by default (`Mouse1` shoots, `Mouse2` aims, `Mouse3` looks behind, `Mouse4` and `Mouse5` drag the left and right stick for puzzles), or `-`. Binding that mouse button to another action takes it from this one. For the puzzle drags (`left_stick_drag`, `right_stick_drag`) the mouse button is part of the default binding, as the file writes it (`right_stick_drag = T, Mouse5`): a line for the action replaces key and button together, and without a line each default key or button the file binds to another action is left out (`focus = Mouse4` leaves the left drag none). By default the side buttons therefore drag rather than open the weapon wheel or take cover; a file that sets the drags to other keys (or `none`) gives `Mouse4` back to the weapon wheel and `Mouse5` back to cover.
- Within a group, no key or mouse button is the default of two actions (`group_collisions`, kept by a test). Across groups a key may do different things (on foot, in a vehicle, in a menu).
- `pad buttons` is the pad button the action presses in the game (a `pad` record's id), several joined by `+` when pressed together (`ls+rs`), or `-` (a stick direction, or Palmline's own action). Several actions can press the same pad button.
- `aliases` are other keys the file reads for the same action (older names), or `-`. An alias in the file wins over the id: a launcher writes the id and removes any alias lines.

Values the file takes for an action: a key or mouse button name (any case, any alias of it, or `0x` and two hex digits for any virtual key), several split by `,` (`sprint = Shift, Mouse4`), or an `unbind` word.

### `key` and `mouse`: names of keys and mouse buttons

`key  <name>  <virtual-key code>  <aliases>`
`mouse  <name>  <virtual-key code>  <aliases>`

- `name` is the name to write. Letters and digits are their own names (`A`, `7`).
- `virtual-key code` is the Windows virtual-key code, `0x` and two upper-case hex digits (`0x10`). A launcher that captures a key press maps its code to the name with these records.
- The generic `Shift`, `Ctrl` and `Alt` (`0x10`, `0x11`, `0x12`) match either side. A capture usually reports the side (`0xA0` `LShift` and so on); Palmline's own F1 menu writes the generic name for those, and a launcher should do the same unless the player wants one side only.
- `aliases` are other names the file reads for it, or `-`.
- `mouse` records are the mouse buttons (`Mouse1` left, `Mouse2` right, `Mouse3` wheel click, `Mouse4` back, `Mouse5` forward).

### `pad`: one pad button

`pad  <id>  <order>  <Xbox name>  <PlayStation name>  <English label>  <German label>  <GameInput>  <XInput>  <SDL>  <aliases>`

- `id` is stable: `a`, `b`, `x`, `y`, `lb`, `rb`, `lt`, `rt`, `ls`, `rs`, `view`, `menu`, `dpad_up`, `dpad_down`, `dpad_left`, `dpad_right`.
- `GameInput` is the button's bit in the GameInput gamepad state (`button:0x0004`), or `trigger:left` / `trigger:right`.
- `XInput` is the `XINPUT_GAMEPAD` button bit (`button:0x1000`), or for a trigger the field (`trigger:bLeftTrigger`).
- `SDL` is the SDL3 `SDL_GamepadButton` (`button:0`, by position: south is A and cross), or for a trigger the `SDL_GamepadAxis` (`axis:4`).
- `aliases` are the other names the file reads (the PlayStation names among them: `cross`, `circle`, `square`, `triangle`, `l1`, `r1`, `l2`, `r2`, `l3`, `r3`, `share`, `create`, `options`, ...). Names match in any case, with or without `_`, `-` or spaces.

The DualSense's touchpad click is read as `view`, like its Create button.

### `option`: a switch or value of the file

`option  <id>  <section>  <kind>  <default>  <English label>  <German label>`

- `section` is `main` (written before any `[section]` line, with the actions) or `pad` (under `[pad]`).
- `kind` is `bool` (`0` or `1`), `number:<min>:<max>`, or `choice:<value>,<value>,...`.

### `unbind`: the words that unbind

`unbind  none  <other words>`

`none` (or the other words) as a value leaves an action without a key, or a pad button without an effect.

## The controls file a launcher writes

```ini
enabled = 1
sensitivity = 1.00
sprint = Shift
jump = Space, Mouse4
reload = none

[pad]
a = b
b = a
lt = none
swap_sticks = 0
invert_left_y = 0
invert_right_y = 1
```

- Keyboard and mouse actions and the `main` options come first, before any `[section]` line. Every line under `[pad]` belongs to the pad, up to the next `[section]` line.
- Under `[pad]`, each line is `<pad button pressed> = <pad button the game sees>`: the key is the button in the player's hands, the value what the game gets for it, a comma list of several, or `none`. A pad button without a line keeps its place. To move the game's `a` (sprint) to the physical `rb`, write `rb = a`; the physical `a` still presses `a` unless it gets a line of its own (`a = rb` swaps the two).
- A trigger read as a button is down from a quarter of its travel; a button read as a trigger presses it fully; a trigger on the other trigger keeps its level.
- `swap_sticks` swaps the sticks; `invert_left_y` and `invert_right_y` turn the vertical axis of the stick the game reads as its left or right stick (after the swap).
- Any key order is read; a key given twice takes the later line (and is reported). Comments (`;` or `#`) are optional. The file may be UTF-8 with or without a byte order mark.
- The pad's remap is read once, at the start. Palmline's F1 menu rewrites the keyboard lines in place and keeps the `[pad]` section as it is.
- Palmline's own pad shortcuts (View + Menu, or LB + RB + View, for the F1 menu, and its navigation) and the trainer page read the buttons as pressed, before the remap: a remap cannot lock the player out of them. `PALMLINE_INPUT_SCRIPT` and recorded routes are in the game's buttons, after the remap.
- The game's Xbox and PlayStation button prompts show the button the player presses for each game button (the first in the `pad` records' order when several give it; the game's own picture when none does). Key-cap prompts are not changed.

## `palmline controls`

```
palmline-controls-check	1
file	C:\Games\Launcher\controls.ini
read	1
explicit	1
entries	5
pad_remaps	3
swap_sticks	0
invert_left_y	0
invert_right_y	1
warning	line 9: `turbo` is no pad button or pad option, ignored
end
```

Same rules as the list: one record per line, tab-separated, `end` last. `file` is the file read, or where one would be and where the F1 menu saves; `read` is `1` when it was there; `explicit` is `1` when `PALMLINE_CONTROLS_INI` (or a path in `PALMLINE_CONTROLS`) names it; `entries` counts the keyboard and mouse lines read; `pad_remaps` counts the pad buttons not in their own place. There is a `warning` record for each line not understood, which a run ignores and reports in its log too (the pad's lines) or skips (the keyboard's).
