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
//! A known build, or an unknown one with its config and console imports
//! (another version), keeps the usual path.

use std::path::Path;

/// What `run` ends with when the chosen file is not the game. A launcher
/// can name it by this code (78 an unsupported GPU, 79 an unsupported
/// processor, 80 no shader of the game in the chosen folder).
pub const EXIT_NOT_THE_GAME: i32 = 81;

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
        };
        // (Under 150 signs for a usual name: the Windows launcher says a line that far.)
        write!(f, "the chosen file is not the game: {}, {why}; choose {GAME_EXE} in the game's folder", self.name)
    }
}

impl std::error::Error for NotTheGame {}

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

/// The stop for a read of `exe` that failed with `err`: a refused read
/// (`os error 5`) of a file not named as the game's. A refused read of
/// `game_scarlett_master.exe` keeps its usual error, which names the cause.
pub fn judge_read(exe: &Path, err: &std::io::Error) -> Option<NotTheGame> {
    let denied = err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(5);
    (denied && !named_as_game(exe)).then(|| NotTheGame { name: name_of(exe), why: Why::Denied })
}

/// Ends the process with [`EXIT_NOT_THE_GAME`] and the reason's line when
/// `result` failed for that; otherwise returns. Called after the run's crash
/// marker is cleared, so the next start is not taken for one after a crash.
pub fn exit_if_not_the_game(result: &anyhow::Result<()>) {
    if let Err(e) = result
        && let Some(not) = e.downcast_ref::<NotTheGame>()
    {
        println!("{not}");
        palmline_core::logging::flush();
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(EXIT_NOT_THE_GAME);
    }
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

    #[test]
    fn the_stop_is_found_through_anyhow() {
        let not = NotTheGame { name: "x.exe".to_owned(), why: Why::NoConfig };
        let err: anyhow::Error = not.clone().into();
        assert_eq!(err.downcast_ref::<NotTheGame>(), Some(&not));
    }
}
