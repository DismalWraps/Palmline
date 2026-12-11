# Changelog

## v0.2.0 (2026-12-11)

- **Release contents:** the release is now only `palmline.dll` and `palmline_core.dll`, built from the
  tagged public commit, with `SHA256SUMS.txt`. The loader no longer carries a packed copy of the core
  and the core no longer carries data lists: nothing in the DLLs is missing from this repository.
  Install.cmd copies both files.
- **Vehicles:** cruise control, stop the car, rainbow paint, invisible car, freeze car, launch the
  car; spawned cars come without tracker and alarm; taxi to the waypoint.
- **Player and camera:** super jump, low gravity, no camera shake, show coordinates.
- **Weapons:** aim action (delete, launch, freeze or blow up what you shoot at), gravity gun.
- **People:** guards attack what you aim at.
- **World:** fast clock (starts from the game's own time), slow motion speed.
- **Menu:** colour and size, favourites (F), row hotkeys (Ctrl + 1-9), three profiles.

## v0.1.0 (2026-12-07)

First Palmline release.

- New light "sunset pink" look: a pink header, a tab strip (**Q / E**, **LB / RB**), rounded rows,
  a two-line footer.
- **Quick** tab with three presets, **Drive**, **Chaos** and **Calm**, also on **F6 + 1 / 2 / 3**.
- Footer shows the game's frame rate (from the launcher's log) and RAM use (MB below 1 GB).
- Polish menu text; English, Russian, Turkish and Chinese as before.
- Clothes options under **Character → Clothes**, bodyguards without clothes under **People**, and
  undressing in **Nearby people**.
- Faster drawing: an open menu that does not change is not drawn again.
- **Skip cutscenes** no longer presses skip while the screen is black and gives up after 10 s.
- The body sliders and jiggle physics are gone.
