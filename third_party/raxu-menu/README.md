<p align="center">
  <img src="images/hero.png" alt="Palmline menu: Quick, Player and Vehicles tabs" width="100%">
</p>

<h3 align="center">A sunset-pink mod menu that lives inside the game</h3>

<p align="center">
  <a href="https://github.com/Raxu14/palmline/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Raxu14/palmline/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="Licence: GPL-3.0-or-later" src="https://img.shields.io/badge/licence-GPL--3.0--or--later-d4537e">
  <img alt="Written in Rust" src="https://img.shields.io/badge/Rust-1f1f1f?logo=rust">
  <img alt="Windows x64" src="https://img.shields.io/badge/Windows-x64-1d9e75">
  <img alt="Menu languages: EN, PL, RU, TR, ZH" src="https://img.shields.io/badge/menu-EN%20%C2%B7%20PL%20%C2%B7%20RU%20%C2%B7%20TR%20%C2%B7%20ZH-f4a261">
</p>

<p align="center">
  <a href="#%EF%B8%8F-download">Download</a> ·
  <a href="#-features">Features</a> ·
  <a href="#-controls">Controls</a> ·
  <a href="#-screenshots">Screenshots</a> ·
  <a href="#-tested-on">Tested on</a> ·
  <a href="#polski">Polski</a> ·
  <a href="#русский">Русский</a>
</p>

**Palmline** is an in-game mod menu for the game run with the **larp** launcher. It sits in the
launcher's `mods\` folder and opens over the game with **F8**.

## ⬇️ Download

Get **`palmline.dll`** and **`palmline_core.dll`** from
[**Releases**](https://github.com/Raxu14/palmline/releases/latest) and put them in the launcher's
`mods\` folder like this:

```text
mods/
├── palmline.dll
└── palmline/
    └── palmline_core.dll
```

##  Features

<table>
  <tr>
    <td width="33%" valign="top"><b> Tabs</b><br>Quick, Player, Weapons, Vehicles, Character, People, World, Police, Teleport, Money, Story, Camera, Menu. <b>Q / E</b> to switch.</td>
    <td width="33%" valign="top"><b> One-key presets</b><br>Drive, Chaos, Calm. Hold <b>F6</b> and press <b>1 / 2 / 3</b>, no need to open the menu.</td>
    <td width="33%" valign="top"><b>  Search</b><br>Press <b>Tab</b> on any page and type a few letters to jump to any option.</td>
  </tr>
  <tr>
    <td valign="top"><b> Live footer</b><br>The game's frame rate, read from the launcher's log, and RAM use.</td>
    <td valign="top"><b> Keyboard and controller</b><br>Full keyboard control, and a controller layout with bumpers for tabs.</td>
    <td valign="top"><b> Five languages</b><br>English, Polski, Русский, Türkçe, 中文. Switch in Menu → Language.</td>
  </tr>
</table>

##  Controls

| Action | Keyboard | Controller |
| --- | --- | --- |
| Open / close the menu | **F8** | **RB + D-pad left** |
| Move | **↑ / ↓** (or numpad 8 / 2) | **D-pad up / down** |
| Open, run, more on a slider | **→ / Enter** | **A** |
| Back, less on a slider | **← / Backspace** | **B** |
| Previous / next tab | **Q / E** | **LB / RB** |
| Search | **Tab** | **Y** |
| Jump 10 rows / to the ends | **PgUp / PgDn**, **Home / End** | |
| Preset 1 / 2 / 3 | hold **F6** + **1 / 2 / 3** | |

F8 and F6 can be changed in Menu → Keys.

##  Screenshots

<table>
  <tr>
    <td align="center"><img src="images/menu-clothes.png" alt="Character / Clothes page" width="100%"><br><sub>Character → Clothes</sub></td>
    <td align="center"><img src="images/menu-people.png" alt="People tab" width="100%"><br><sub>People</sub></td>
    <td align="center"><img src="images/menu-world-slider.png" alt="World tab with a slider" width="100%"><br><sub>World, with a slider</sub></td>
  </tr>
</table>

<p align="center">
  <img src="images/languages.png" alt="The Menu tab in English, Polish and Russian" width="100%">
</p>

##  What is in a release

Only `palmline.dll` and `palmline_core.dll`, built with `cargo build --release --locked` from the tagged
commit of this repository (`tools/package.py`); their SHA-256 is in `SHA256SUMS.txt` on the release.
Nothing else is inside them: no game files, no data lists, no other program packed in. A few lists
(prop names, vehicle names, ped models) are read from `%LOCALAPPDATA%\palmline` only if you put lists
made from your own copy of the game there; without them those rows are shorter.

##  Tested on

- The larp launcher, v1.1.6 and v1.2.3: <https://github.com/gamingwithhomie/larp>
- VODKA v0.5.5, with its `mods` folder beside `vodka.exe`: <https://github.com/skuza-oss/vodka>
- LarpCity loads `.dll` mods from `Larp\mods\` the same way, so Palmline should work there too; not tested yet: <https://github.com/larpcity/larp>

##  Contributing

Rules are in [`AGENTS.md`](AGENTS.md) and [`CONTRIBUTING.md`](CONTRIBUTING.md): every menu string in
every language (`translations/`), never write the game's name, never commit anything from the
game's files. `cargo test --release --locked` must pass. Changes are listed in
[`CHANGELOG.md`](CHANGELOG.md).

## Polski

<p align="center">
  <img src="images/pl/hero.png" alt="Menu Palmline po polsku: zakładki Szybkie, Gracz i Pojazdy" width="100%">
  <br><sub>Szybkie · Gracz · Pojazdy</sub>
</p>
<p align="center">
  <img src="images/pl/pages.png" alt="Menu Palmline po polsku: Postać / Ubrania, Ludzie i Świat" width="100%">
  <br><sub>Postać → Ubrania · Ludzie · Świat</sub>
</p>

<details>
<summary><b>Pokaż opis po polsku</b></summary>

**Palmline** to menu modów do gry uruchamianej przez launcher **larp**. Siedzi w folderze
`mods\` launchera, a w grze otwiera się klawiszem **F8**.

- **Zakładki:** Quick, Player, Weapons, Vehicles, Character, People, World, Police, Teleport, Money,
  Story, Camera, Menu. Zmiana zakładki: **Q / E** (LB / RB na padzie).
- **Zestawy:** Drive, Chaos, Calm. Przytrzymaj **F6** i naciśnij **1 / 2 / 3**, żeby włączyć zestaw
  bez otwierania menu.
- **Szukanie:** **Tab** na dowolnej stronie i kilka liter znajdzie każdą opcję.
- **Na dole:** liczba klatek gry (z logu launchera) i zużycie RAM.
- **Pięć języków:** English, Polski, Русский, Türkçe, 中文 (zakładka Menu → Language).
- **Sterowanie:** tabela klawiszy jest wyżej, w części angielskiej.
- **Co jest w release:** tylko `palmline.dll` i `palmline_core.dll`, zbudowane `cargo build --release
  --locked` z oznaczonego commita tego repo (sumy SHA-256 w `SHA256SUMS.txt`). W środku nie ma plików
  gry, list danych ani innego programu.
- **Pobieranie:** z [Releases](https://github.com/Raxu14/palmline/releases/latest): `palmline.dll` do
  `mods\`, a `palmline_core.dll` do `mods\palmline\`.

Testowane na launcherze larp (v1.1.6 i v1.2.3): <https://github.com/gamingwithhomie/larp>
Testowane też na VODKA v0.5.5 (folder `mods` obok `vodka.exe`): <https://github.com/skuza-oss/vodka>
LarpCity ładuje mody `.dll` z `Larp\mods\` tak samo, więc Palmline powinien tam działać; jeszcze nie testowane: <https://github.com/larpcity/larp>

Zasady dla kontrybutorów są w `AGENTS.md`: każdy napis menu w każdym języku (`translations/`),
nazwy gry nie piszemy, niczego z plików gry nie commitujemy.

</details>

## Русский

<p align="center">
  <img src="images/ru/hero.png" alt="Меню Palmline на русском: вкладки Быстрые, Игрок и Транспорт" width="100%">
  <br><sub>Быстрые · Игрок · Транспорт</sub>
</p>
<p align="center">
  <img src="images/ru/pages.png" alt="Меню Palmline на русском: Персонаж / Одежда, Люди и Мир" width="100%">
  <br><sub>Персонаж → Одежда · Люди · Мир</sub>
</p>

<details>
<summary><b>Показать описание на русском</b></summary>

**Palmline** — внутриигровое мод-меню для игры, запущенной через лаунчер **larp**. Лежит в папке
`mods\` лаунчера; в игре меню открывается клавишей **F8**.

- **Вкладки:** Quick, Player, Weapons, Vehicles, Character, People, World, Police, Teleport, Money,
  Story, Camera, Menu. Переключение — **Q / E** (LB / RB на геймпаде).
- **Наборы:** Drive, Chaos, Calm. Удерживайте **F6** и нажмите **1 / 2 / 3**, чтобы включить набор,
  не открывая меню.
- **Поиск:** нажмите **Tab** на любой странице и введите несколько букв, чтобы найти любую опцию.
- **Внизу:** частота кадров игры (из лога лаунчера) и расход RAM.
- **Пять языков:** English, Polski, Русский, Türkçe, 中文 (вкладка Menu → Language).
- **Управление:** таблица клавиш — выше, в английской части.
- **Что в релизе:** только `palmline.dll` и `palmline_core.dll`, собранные `cargo build --release
  --locked` из отмеченного коммита этого репозитория (SHA-256 в `SHA256SUMS.txt`). Внутри нет файлов
  игры, списков данных и других программ.
- **Скачать:** в [Releases](https://github.com/Raxu14/palmline/releases/latest): `palmline.dll` — в
  `mods\`, а `palmline_core.dll` — в `mods\palmline\`.

Проверено на лаунчере larp (v1.1.6 и v1.2.3): <https://github.com/gamingwithhomie/larp>
Также проверено на VODKA v0.5.5 (папка `mods` рядом с `vodka.exe`): <https://github.com/skuza-oss/vodka>
LarpCity загружает `.dll`-моды из `Larp\mods\` так же, поэтому Palmline должен работать и там; пока не проверено: <https://github.com/larpcity/larp>

Правила для участников — в `AGENTS.md`: каждая строка меню на всех языках (`translations/`),
название игры не пишем, ничего из файлов игры не коммитим.

</details>

---

Based on worldsmith by worldsmithh. Licence: GPL-3.0-or-later ([`LICENSE`](LICENSE)), with the attribution
term in [`NOTICE.md`](NOTICE.md).

Some of the game function ids come from the NativeDB of [ScriptHook VI](https://github.com/modpapi/scripthook-vi),
licensed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/); Palmline uses a few of them as they are.
