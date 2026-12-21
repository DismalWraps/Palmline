//! The stop when the file chosen to run is not the game.
//!
//! Players choose the launcher's own exe, `palmline.exe` or another PC
//! game's exe as "the game". Before, such a file ran on until the pieces'
//! function table was missing (exit 1, 0 to 2 s in, no reason a launcher
//! could name), or, for a file another program's folder guards, ended on
//! `os error 5`, which reads like a cache folder's fault. This names the
//! fault at once, with exit code [`EXIT_NOT_THE_GAME`].
//!
//! A file is taken for "not the game" only when its build is unknown and
//! either no `MicrosoftGame.config` lies beside it or it imports a PC
//! library ([`PC_LIBRARIES`]: the console build never does; its window and
//! graphics calls go to `ext-ms-win-rtcore-ntuser-*` and `d3d12_xs.dll`).
//! A known build, or an unknown one with its config and console imports,
//! is not stopped as such.
//!
//! Such an unknown build is the game of another version ([`OtherVersion`],
//! [`judge_version`]) when it also carries the game's name or its config
//! names the supported build's title id. It cannot run: the tables of the
//! title's functions are for the supported build alone, and a start of it
//! ended 1 s in with exit 1 on "no table of the pieces' functions" (testers
//! on another version took that for a fault of theirs or ours). A start that
//! executes it ends at once with exit code [`EXIT_OTHER_VERSION`] and a line
//! that names the version found and the supported one
//! ([`exit_if_other_version`]); a look without `--execute` still binds it.
//!
//! The check runs first, before Safe Mode, the mods or the title's image
//! are set up ([`read_and_judge`]): a file that is no 64-bit program at all
//! (a 32-bit one, one for another processor, no program) is named the same
//! way, where before its parse ended the start with exit 1.

use std::path::Path;

use anyhow::Context;
use palmline_pe::{ImageInfo, PeError};

/// What `run` ends with when the chosen file is not the game. A launcher
/// can name it by this code (78 an unsupported GPU, 79 an unsupported
/// processor, 80 no shader of the game in the chosen folder, 82 another
/// version of the game).
pub const EXIT_NOT_THE_GAME: i32 = 81;

/// What a start that executes the chosen file ends with when it is the game,
/// but of another version than the supported one ([`OtherVersion`]).
pub const EXIT_OTHER_VERSION: i32 = 82;

/// The game's executable, named to the player.
const GAME_EXE: &str = "game_scarlett_master.exe";

/// Libraries of PC programs the console build never imports.
const PC_LIBRARIES: &[&str] = &["user32.dll", "gdi32.dll", "d3d9.dll", "d3d11.dll", "d3d12.dll", "dxgi.dll"];

/// Why the chosen file is not the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// It imports this PC library.
    PcProgram(String),
    /// No `MicrosoftGame.config` lies beside it.
    NoConfig,
    /// Reading it was refused (`os error 5`): another program's folder.
    Denied,
    /// It is no 64-bit x86 program: the words say what it is instead.
    NotAProgram(&'static str),
}

/// The chosen file is not the game: its name (never its full path) and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotTheGame {
    pub name: String,
    pub why: Why,
}

impl std::fmt::Display for NotTheGame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match &self.why {
            Why::PcProgram(dll) => format!("it is a PC program (it uses {dll})"),
            Why::NoConfig => "no MicrosoftGame.config beside it".to_owned(),
            Why::Denied => "reading it was refused (os error 5)".to_owned(),
            Why::NotAProgram(what) => format!("it is {what}"),
        };
        // (Under 150 signs for a usual name: the Windows launcher says a line that far.)
        write!(f, "the chosen file is not the game: {}, {why}; choose {GAME_EXE} in the game's folder", self.name)
    }
}

impl std::error::Error for NotTheGame {}

/// The chosen file is the game, but of a version Palmline has no tables for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherVersion {
    /// Its build: the first eight signs of its hash.
    pub build: String,
    /// The version its config names (`<Identity Version="...">`), where that is
    /// another than the supported one.
    pub version: Option<String>,
    /// The supported version.
    pub supported: &'static str,
}

impl std::fmt::Display for OtherVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let found = match &self.version {
            Some(version) => format!("version {version} (build {})", self.build),
            None => format!("build {} of {GAME_EXE}", self.build),
        };
        // (Under 150 signs: the Windows launcher says a line that far.)
        write!(f, "another version of the game: {found}; Palmline runs version {} only, put back that version's files", self.supported)
    }
}

/// The file's name alone, for the log.
fn name_of(exe: &Path) -> String {
    exe.file_name().map_or_else(|| "?".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// Whether `exe` carries the game's executable name.
fn named_as_game(exe: &Path) -> bool {
    exe.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(GAME_EXE))
}

/// The first PC library among `imports` (DLL names as the image writes them).
fn pc_library<'a>(imports: impl IntoIterator<Item = &'a str>) -> Option<String> {
    imports
        .into_iter()
        .find(|dll| PC_LIBRARIES.iter().any(|pc| dll.eq_ignore_ascii_case(pc)))
        .map(str::to_owned)
}

/// The stop for a file of an unknown build (`known` false) that imports
/// `imports` and has (`has_config`) or lacks its config beside it; `None`
/// for a known build or one that looks like the game.
pub fn judge<'a>(
    exe: &Path,
    known: bool,
    has_config: bool,
    imports: impl IntoIterator<Item = &'a str>,
) -> Option<NotTheGame> {
    if known {
        return None;
    }
    let why = match pc_library(imports) {
        Some(dll) => Why::PcProgram(dll),
        None if !has_config => Why::NoConfig,
        None => return None,
    };
    Some(NotTheGame { name: name_of(exe), why })
}

/// The version a `MicrosoftGame.config`'s text names: its `<Identity>`
/// element's `Version` attribute, when it is a plain version (signs, digits
/// and dots, at most 32).
pub fn config_version(text: &str) -> Option<String> {
    const OPEN: &str = "<Identity";
    let at = text.match_indices(OPEN).map(|(at, _)| at + OPEN.len()).find(|&at| {
        text[at..].starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>')
    })?;
    let element = &text[at..];
    let element = &element[..element.find('>')?];
    let mut from = 0;
    while let Some(i) = element[from..].find("Version") {
        let start = from + i;
        from = start + "Version".len();
        // An attribute of its own, not the end of another's name.
        if !element[..start].ends_with(char::is_whitespace) {
            continue;
        }
        let Some(value) = element[from..].trim_start().strip_prefix('=') else { continue };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|&c| c == '"' || c == '\'')?;
        let value = &value[1..];
        let version = value[..value.find(quote)?].trim();
        let plain = !version.is_empty()
            && version.len() <= 32
            && version.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
        return plain.then(|| version.to_owned());
    }
    None
}

/// The stop for a file of an unknown build (`known` false, `hash` its hash in
/// hex) that is the game all the same, of another version: its config's text
/// `config` lies beside it, none of its `imports` is a PC library, and it
/// carries the game's name or the config names the supported build's title
/// id. `None` for a known build and for any other file.
pub fn judge_version<'a>(
    exe: &Path,
    known: bool,
    hash: &str,
    config: Option<&str>,
    imports: impl IntoIterator<Item = &'a str>,
) -> Option<OtherVersion> {
    let supported = palmline_game::KNOWN_BUILDS.first()?;
    if known || pc_library(imports).is_some() {
        return None;
    }
    let config = config?;
    if !named_as_game(exe) && palmline_hle::runtime::Title::from_manifest(config).id != supported.title_id {
        return None;
    }
    Some(OtherVersion {
        build: hash.chars().take(8).collect(),
        version: config_version(config).filter(|v| v != supported.version),
        supported: supported.version,
    })
}

/// The stop for a read of `exe` that failed with `err`: a refused read
/// (`os error 5`) of a file not named as the game's. A refused read of
/// `game_scarlett_master.exe` keeps its usual error, which names the cause.
pub fn judge_read(exe: &Path, err: &std::io::Error) -> Option<NotTheGame> {
    let denied = err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5);
    (denied && !named_as_game(exe)).then(|| NotTheGame { name: name_of(exe), why: Why::Denied })
}

/// What a failed parse of `exe` says the file is, for a file of an unknown
/// build. A 32-bit program or one for another processor is never the game,
/// whatever its name. A malformed image is named only when the file does not
/// carry the game's name: a damaged copy of the game keeps the parser's error.
pub fn judge_image(exe: &Path, known: bool, err: &PeError) -> Option<NotTheGame> {
    if known {
        return None;
    }
    let what = match err {
        // `palmline_pe`'s words: "expected PE32+, found Pe32" and "machine 0x.. is not AMD64".
        PeError::Unsupported(message) if message.ends_with("found Pe32") => "a 32-bit program",
        PeError::Unsupported(message) if message.starts_with("machine") => "a program for another processor",
        PeError::Unsupported(_) => "no 64-bit Windows program",
        PeError::Malformed(_) if named_as_game(exe) => return None,
        PeError::Malformed(_) => "no 64-bit Windows program",
    };
    Some(NotTheGame { name: name_of(exe), why: Why::NotAProgram(what) })
}

/// The chosen file, read, hashed and parsed once by [`read_and_judge`].
pub struct Chosen {
    /// The file's bytes.
    pub bytes: Vec<u8>,
    /// Their parse.
    pub info: ImageInfo,
    /// Their BLAKE3: the build.
    pub hash: blake3::Hash,
    /// The known build it is, if any.
    pub build: Option<&'static palmline_game::KnownBuild>,
    /// The game of another version, where it is that ([`judge_version`]).
    pub other_version: Option<OtherVersion>,
}

/// Reads `exe` and judges it before anything is set up for it: the error is
/// a [`NotTheGame`] (see [`exit_if_not_the_game`]) when the file is not the
/// game. Prints the `build` line. A file that passes is handed to `run`
/// as read, so it is read, hashed and parsed once.
pub fn read_and_judge(exe: &Path) -> anyhow::Result<Chosen> {
    let bytes = match std::fs::read(exe) {
        Ok(bytes) => bytes,
        // Another program's guarded folder (`os error 5`): a wrong file, not a cache fault.
        Err(e) => match judge_read(exe, &e) {
            Some(not) => return Err(not.into()),
            None => return Err(e).with_context(|| format!("reading {}", exe.display())),
        },
    };
    let hash = blake3::hash(&bytes);
    let hex = hash.to_hex();
    let build = palmline_game::identify(&hex);
    match build {
        Some(build) => println!("build          {} ({hex})", build.label),
        None => println!("build          unknown ({hex})"),
    }
    let info = match ImageInfo::parse(&bytes) {
        Ok(info) => info,
        Err(e) => match judge_image(exe, build.is_some(), &e) {
            Some(not) => return Err(not.into()),
            None => return Err(e.into()),
        },
    };
    // The launcher's exe, palmline.exe or another PC game's.
    let dir = exe.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let config_path = dir.join("MicrosoftGame.config");
    let has_config = config_path.is_file();
    if let Some(not) = judge(exe, build.is_some(), has_config, info.imports.iter().map(|m| m.dll.as_str())) {
        return Err(not.into());
    }
    // The game of another version: stopped when a start executes it (`exit_if_other_version`).
    let config = has_config.then(|| std::fs::read_to_string(&config_path).unwrap_or_default());
    let imports = info.imports.iter().map(|m| m.dll.as_str());
    let other_version = judge_version(exe, build.is_some(), hex.as_str(), config.as_deref(), imports);
    Ok(Chosen { bytes, info, hash, build, other_version })
}

/// Ends the process with [`EXIT_NOT_THE_GAME`] and the reason's line when
/// `result` failed for that; otherwise returns. Called after the run's crash
/// marker is cleared, so the next start is not taken for one after a crash.
pub fn exit_if_not_the_game<T>(result: &anyhow::Result<T>) {
    if let Err(e) = result
        && let Some(not) = e.downcast_ref::<NotTheGame>()
    {
        end(&not.to_string(), EXIT_NOT_THE_GAME);
    }
}

/// Ends the process with [`EXIT_OTHER_VERSION`] and the line that names the
/// version when `chosen` is the game of another version ([`judge_version`]);
/// otherwise returns. For a start that executes the title, before Safe Mode,
/// the crash marker and the mods, as [`exit_if_not_the_game`].
pub fn exit_if_other_version(chosen: &Chosen) {
    if let Some(other) = &chosen.other_version {
        end(&other.to_string(), EXIT_OTHER_VERSION);
    }
}

/// Says `line` and ends the process with `code`.
fn end(line: &str, code: i32) -> ! {
    println!("{line}");
    palmline_core::logging::flush();
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &[&str] = &["xgameruntime.dll", "d3d12_xs.dll", "ext-ms-win-rtcore-ntuser-window-l1-1-0.dll", "kernel32.dll"];

    #[test]
    fn a_known_build_is_never_stopped() {
        assert_eq!(judge(Path::new("palmline.exe"), true, false, ["user32.dll"]), None);
    }

    #[test]
    fn an_unknown_build_with_its_config_and_console_imports_runs_on() {
        assert_eq!(judge(Path::new("D:/game/game_scarlett_master.exe"), false, true, GAME.iter().copied()), None);
    }

    #[test]
    fn a_pc_program_is_stopped_even_with_a_config_beside_it() {
        let not = judge(Path::new("C:/XboxGames/Other/Content/other.exe"), false, true, ["KERNEL32.dll", "USER32.dll", "d3d12.dll"])
            .unwrap();
        assert_eq!(not.why, Why::PcProgram("USER32.dll".to_owned()));
        assert_eq!(not.name, "other.exe");
    }

    #[test]
    fn a_file_without_its_config_is_stopped() {
        let not = judge(Path::new("D:/Palmline/Palmline-Launcher.exe"), false, false, ["mscoree.dll"]).unwrap();
        assert_eq!(not.why, Why::NoConfig);
    }

    #[test]
    fn the_line_names_the_file_only_and_the_game_exe() {
        let not = judge(Path::new("D:/Users/someone/Palmline/palmline.exe"), false, false, ["dxgi.dll"]).unwrap();
        let line = not.to_string();
        assert!(line.starts_with("the chosen file is not the game"), "{line}");
        assert!(line.contains("palmline.exe") && !line.contains("someone") && !line.contains("Users"), "{line}");
        assert!(line.contains("choose game_scarlett_master.exe in the game's folder"), "{line}");
        assert!(line.len() < 150, "{} signs: {line}", line.len());
        let launcher = judge(Path::new("D:/Palmline/Palmline-Launcher.exe"), false, false, ["mscoree.dll"]).unwrap();
        assert!(launcher.to_string().len() < 150, "{launcher}");
    }

    #[test]
    fn a_refused_read_is_named_unless_it_is_the_game_exe() {
        let denied = std::io::Error::from_raw_os_error(5);
        let not = judge_read(Path::new("C:/XboxGames/Other/Content/other.exe"), &denied).unwrap();
        assert_eq!(not.why, Why::Denied);
        assert!(not.to_string().starts_with("the chosen file is not the game: other.exe"));
        assert_eq!(judge_read(Path::new("D:/game/GAME_SCARLETT_MASTER.EXE"), &denied), None);
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(judge_read(Path::new("other.exe"), &missing), None);
    }

    /// A PE header of `magic` (0x10b PE32, 0x20b PE32+) for `machine`, nothing after it.
    fn header(machine: u16, magic: u16) -> Vec<u8> {
        let mut data = vec![0u8; 0x40 + 4 + 20 + 240];
        data[..2].copy_from_slice(b"MZ");
        data[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        data[0x40..0x44].copy_from_slice(b"PE\0\0");
        data[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        data[0x44 + 16..0x44 + 18].copy_from_slice(&240u16.to_le_bytes());
        data[0x58..0x5a].copy_from_slice(&magic.to_le_bytes());
        data
    }

    fn parse_error(bytes: &[u8]) -> PeError {
        ImageInfo::parse(bytes).expect_err("no image we take")
    }

    #[test]
    fn a_32_bit_program_is_not_the_game_whatever_its_name() {
        let err = parse_error(&header(0x14c, 0x10b));
        for exe in ["D:/game/setup.exe", "D:/game/game_scarlett_master.exe"] {
            let not = judge_image(Path::new(exe), false, &err).unwrap();
            assert_eq!(not.why, Why::NotAProgram("a 32-bit program"));
            let line = not.to_string();
            assert!(line.starts_with("the chosen file is not the game: ") && line.contains("it is a 32-bit program"), "{line}");
            assert!(line.len() < 150, "{line}");
        }
    }

    #[test]
    fn a_program_for_another_processor_is_not_the_game() {
        let err = parse_error(&header(0xaa64, 0x20b));
        let not = judge_image(Path::new("D:/x/arm.exe"), false, &err).unwrap();
        assert_eq!(not.why, Why::NotAProgram("a program for another processor"));
    }

    #[test]
    fn a_file_that_is_no_program_is_not_the_game_unless_it_carries_the_name() {
        let err = parse_error(b"[InternetShortcut]");
        let not = judge_image(Path::new("D:/x/game.url"), false, &err).unwrap();
        assert_eq!(not.why, Why::NotAProgram("no 64-bit Windows program"));
        // A damaged copy of the game keeps the parser's own error.
        assert_eq!(judge_image(Path::new("D:/x/game_scarlett_master.exe"), false, &err), None);
        // A known build is never judged.
        assert_eq!(judge_image(Path::new("D:/x/game.url"), true, &err), None);
    }

    #[test]
    fn read_and_judge_stops_a_32_bit_program_before_anything_else() {
        let dir = std::env::temp_dir().join(format!("palmline-ntg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("tool32.exe");
        std::fs::write(&exe, header(0x14c, 0x10b)).unwrap();
        // Its config beside it does not save it.
        std::fs::write(dir.join("MicrosoftGame.config"), "<Game/>").unwrap();
        let err = read_and_judge(&exe).err().expect("a stop");
        let _ = std::fs::remove_dir_all(&dir);
        let not = err.downcast_ref::<NotTheGame>().expect("the stop of a wrong file");
        assert_eq!(not.why, Why::NotAProgram("a 32-bit program"));
        assert_eq!(not.name, "tool32.exe");
    }

    #[test]
    fn read_and_judge_names_a_refused_or_missing_read_as_before() {
        let missing = read_and_judge(Path::new("Z:/no/such/dir/other.exe")).err().expect("an error");
        assert!(missing.downcast_ref::<NotTheGame>().is_none(), "{missing:#}");
    }

    /// A minimal 64-bit x86 image with no imports, as the PE parser takes it.
    fn image64() -> Vec<u8> {
        let mut data = header(0x8664, 0x20b);
        let optional = 0x58;
        data[optional + 16..optional + 20].copy_from_slice(&0x1234u32.to_le_bytes());
        data[optional + 24..optional + 32].copy_from_slice(&0x1_4000_0000u64.to_le_bytes());
        data[optional + 56..optional + 60].copy_from_slice(&0x2000u32.to_le_bytes());
        data[optional + 60..optional + 64].copy_from_slice(&0x200u32.to_le_bytes());
        data[optional + 68..optional + 70].copy_from_slice(&3u16.to_le_bytes());
        data[optional + 108..optional + 112].copy_from_slice(&16u32.to_le_bytes());
        data
    }

    const CONFIG: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<Game configVersion=\"1\">\r\n  \
        <Identity Name=\"Some.Package\" Publisher=\"CN=Someone\" Version=\"1.0.3.0\" />\r\n  \
        <TitleId>7952987A</TitleId>\r\n</Game>\r\n";
    const HASH: &str = "72cf8b80c3ac2303d3ea191511c5b8bb90b4b185bac79ed435104fb68560a382";

    #[test]
    fn the_game_of_another_version_is_told_by_its_name_or_its_title_id() {
        let supported = palmline_game::KNOWN_BUILDS[0];
        let game = Path::new("D:/game/game_scarlett_master.exe");
        let other = judge_version(game, false, HASH, Some(CONFIG), GAME.iter().copied()).expect("another version");
        assert_eq!(other.build, "72cf8b80");
        assert_eq!(other.version.as_deref(), Some("1.0.3.0"));
        assert_eq!(other.supported, supported.version);
        // Renamed, its config's title id tells it.
        assert!(judge_version(Path::new("D:/game/renamed.exe"), false, HASH, Some(CONFIG), GAME.iter().copied()).is_some());
        // Neither the name nor the title id: another console program, not stopped here.
        let other_title = CONFIG.replace("7952987A", "12345678");
        assert_eq!(judge_version(Path::new("D:/x/other.exe"), false, HASH, Some(&other_title), GAME.iter().copied()), None);
        // But with the game's name it is the game all the same.
        assert!(judge_version(game, false, HASH, Some(&other_title), GAME.iter().copied()).is_some());
        // A known build, no config beside it, or a PC program: never another version.
        assert_eq!(judge_version(game, true, supported.blake3, Some(CONFIG), GAME.iter().copied()), None);
        assert_eq!(judge_version(game, false, HASH, None, GAME.iter().copied()), None);
        assert_eq!(judge_version(game, false, HASH, Some(CONFIG), ["kernel32.dll", "USER32.dll"]), None);
    }

    #[test]
    fn the_supported_build_is_named_with_its_version_and_title_id() {
        let supported = palmline_game::KNOWN_BUILDS[0];
        assert_eq!(supported.version, "1.0.2.1");
        assert_eq!(supported.title_id, 0x7952_987A);
        assert_eq!(palmline_hle::runtime::Title::from_manifest(CONFIG).id, supported.title_id);
    }

    #[test]
    fn a_config_naming_the_supported_version_names_the_build_alone() {
        let same = CONFIG.replace("1.0.3.0", palmline_game::KNOWN_BUILDS[0].version);
        let other = judge_version(Path::new("D:/game/game_scarlett_master.exe"), false, HASH, Some(&same), GAME.iter().copied()).unwrap();
        assert_eq!(other.version, None);
        let line = other.to_string();
        assert!(line.contains("build 72cf8b80 of game_scarlett_master.exe"), "{line}");
    }

    #[test]
    fn the_config_version_is_the_identity_elements_own() {
        assert_eq!(config_version(CONFIG).as_deref(), Some("1.0.3.0"));
        assert_eq!(config_version("<Identity Version='2.1.0.0' Name='x'/>").as_deref(), Some("2.1.0.0"));
        assert_eq!(config_version("<Identity\r\n  Name=\"x\"\r\n  Version = \"1.0.2.1\"\r\n/>").as_deref(), Some("1.0.2.1"));
        // Another attribute ending in "Version", or another element's.
        assert_eq!(config_version("<Identity Name=\"x\" MinVersion=\"1.0\"/><Other Version=\"9\"/>"), None);
        assert_eq!(config_version("<IdentityX Version=\"1.0\"/>"), None);
        assert_eq!(config_version("<Game configVersion=\"1\"><TitleId>1</TitleId></Game>"), None);
        // Nothing but a plain version is said.
        assert_eq!(config_version("<Identity Version=\"C:\\Users\\someone\"/>"), None);
        assert_eq!(config_version("<Identity Version=\"\"/>"), None);
    }

    #[test]
    fn the_line_of_another_version_names_both_versions_and_no_path() {
        let other = judge_version(Path::new("D:/Users/someone/game/game_scarlett_master.exe"), false, HASH, Some(CONFIG), GAME.iter().copied()).unwrap();
        let line = other.to_string();
        assert!(line.starts_with("another version of the game: version 1.0.3.0 (build 72cf8b80)"), "{line}");
        assert!(line.contains("Palmline runs version 1.0.2.1 only"), "{line}");
        assert!(!line.contains("someone") && !line.contains("Users"), "{line}");
        // Not the line of a file that is not the game, which a launcher reads as another cause.
        assert!(!line.contains("the chosen file is not the game"), "{line}");
        assert!(line.len() < 150, "{} signs: {line}", line.len());
        let bare = OtherVersion { build: "72cf8b80".into(), version: None, supported: "1.0.2.1" }.to_string();
        assert!(bare.len() < 150, "{} signs: {bare}", bare.len());
    }

    #[test]
    fn the_exit_codes_are_apart() {
        assert_ne!(EXIT_OTHER_VERSION, EXIT_NOT_THE_GAME);
        assert!(!(78..=81).contains(&EXIT_OTHER_VERSION));
    }

    #[test]
    fn read_and_judge_tells_another_version_apart_from_a_file_that_is_not_the_game() {
        let dir = std::env::temp_dir().join(format!("palmline-ntg-version-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("game_scarlett_master.exe");
        std::fs::write(&exe, image64()).unwrap();
        // Without its config beside it: not the game (as before).
        let without = read_and_judge(&exe).err().expect("a stop");
        assert_eq!(without.downcast_ref::<NotTheGame>().map(|n| n.why.clone()), Some(Why::NoConfig));
        // With it: read, and named as another version for the start to stop.
        std::fs::write(dir.join("MicrosoftGame.config"), CONFIG).unwrap();
        let chosen = read_and_judge(&exe);
        let _ = std::fs::remove_dir_all(&dir);
        let chosen = chosen.expect("the game of another version is read");
        let other = chosen.other_version.expect("another version");
        assert_eq!(other.version.as_deref(), Some("1.0.3.0"));
        assert_eq!(other.build, chosen.hash.to_hex()[..8]);
    }

    #[test]
    fn the_stop_is_found_through_anyhow() {
        let not = NotTheGame { name: "x.exe".to_owned(), why: Why::NoConfig };
        let err: anyhow::Error = not.clone().into();
        assert_eq!(err.downcast_ref::<NotTheGame>(), Some(&not));
    }
}
