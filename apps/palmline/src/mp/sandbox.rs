//! The multiplayer save sandbox: while `PALMLINE_MP` names a session, the
//! title's saves, its persistent local storage, its settings and its
//! achievements live in a folder of their own (`<data>/<title id>/mp/`), so
//! nothing a session does can reach the story's saves. At each start with a
//! session the sandbox is made anew from the story's folder: the player
//! comes into the session with the story's progress, and what the session
//! writes is thrown away at the next one. The story's folder is only read.
//!
//! Where a copy fails the session goes on in the sandbox as far as it came
//! (an empty one at worst): it never falls back to the story's folder.

use std::path::{Path, PathBuf};

/// The sandbox's folder inside the title's data folder.
pub const FOLDER: &str = "mp";

/// What is copied from the story's folder: the two folders and the two
/// files that `palmline_hle::runtime::Title` puts beside each other.
const DIRS: &[&str] = &["saves", "storage"];
const FILES: &[&str] = &["settings.ini", "achievements.txt"];

/// Whether `PALMLINE_MP`'s value asks for a session (`host...`, `join...`
/// or `hub`): the same words `session::parse_role` takes as off are off.
pub fn asked(value: Option<&str>) -> bool {
    let Some(v) = value else { return false };
    let v = v.trim().to_ascii_lowercase();
    !matches!(v.as_str(), "" | "0" | "off" | "no" | "false")
}

/// Makes `<title>/mp` anew from `<title>` (the story's folder) and returns
/// it, with what could not be copied. `title` itself is only read.
pub fn make(title: &Path) -> (PathBuf, Vec<String>) {
    let sandbox = title.join(FOLDER);
    let mut problems = Vec::new();
    for dir in DIRS {
        let to = sandbox.join(dir);
        if to.exists()
            && let Err(e) = std::fs::remove_dir_all(&to)
        {
            problems.push(format!("{}: {e}", to.display()));
            continue;
        }
        let from = title.join(dir);
        if from.is_dir() {
            copy_dir(&from, &to, &mut problems);
        } else if let Err(e) = std::fs::create_dir_all(&to) {
            problems.push(format!("{}: {e}", to.display()));
        }
    }
    for file in FILES {
        let (from, to) = (title.join(file), sandbox.join(file));
        if from.is_file() {
            if let Err(e) = std::fs::copy(&from, &to) {
                problems.push(format!("{}: {e}", to.display()));
            }
        } else if to.exists()
            && let Err(e) = std::fs::remove_file(&to)
        {
            problems.push(format!("{}: {e}", to.display()));
        }
    }
    (sandbox, problems)
}

/// Copies the tree `from` into `to` (made), file by file; links are not
/// followed and not copied.
fn copy_dir(from: &Path, to: &Path, problems: &mut Vec<String>) {
    if let Err(e) = std::fs::create_dir_all(to) {
        problems.push(format!("{}: {e}", to.display()));
        return;
    }
    let entries = match std::fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) => {
            problems.push(format!("{}: {e}", from.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target, problems);
        } else if kind.is_file()
            && let Err(e) = std::fs::copy(entry.path(), &target)
        {
            problems.push(format!("{}: {e}", target.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("palmline-mp-sandbox-{name}-{}-{unique}", std::process::id()))
    }

    #[test]
    fn the_words_that_ask_for_a_session() {
        assert!(asked(Some("host")));
        assert!(asked(Some("host:28000")));
        assert!(asked(Some("join:192.168.1.20")));
        assert!(asked(Some("hub")), "a hub session plays in the sandbox too");
        for off in [None, Some(""), Some("0"), Some("off"), Some(" No "), Some("false")] {
            assert!(!asked(off), "{off:?}");
        }
    }

    #[test]
    fn the_sandbox_is_made_anew_and_the_story_is_only_read() {
        let title = temp("anew");
        std::fs::create_dir_all(title.join("saves/slot1/v3")).unwrap();
        std::fs::write(title.join("saves/slot1/v3/0"), b"story").unwrap();
        std::fs::create_dir_all(title.join("storage")).unwrap();
        std::fs::write(title.join("storage/profile.bin"), b"profile").unwrap();
        std::fs::write(title.join("settings.ini"), b"console=s").unwrap();

        // What an earlier session left must not survive into this one.
        std::fs::create_dir_all(title.join("mp/saves/old")).unwrap();
        std::fs::write(title.join("mp/saves/old/0"), b"session").unwrap();
        std::fs::write(title.join("mp/achievements.txt"), b"from a session").unwrap();

        let (sandbox, problems) = make(&title);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(sandbox, title.join("mp"));
        assert_eq!(std::fs::read(sandbox.join("saves/slot1/v3/0")).unwrap(), b"story");
        assert_eq!(std::fs::read(sandbox.join("storage/profile.bin")).unwrap(), b"profile");
        assert_eq!(std::fs::read(sandbox.join("settings.ini")).unwrap(), b"console=s");
        assert!(!sandbox.join("saves/old").exists(), "the last session's save is gone");
        assert!(!sandbox.join("achievements.txt").exists(), "the story has none, so the sandbox has none");

        // A session's write stays in the sandbox.
        std::fs::write(sandbox.join("saves/slot1/v3/0"), b"changed in the session").unwrap();
        assert_eq!(std::fs::read(title.join("saves/slot1/v3/0")).unwrap(), b"story");
        let _ = std::fs::remove_dir_all(&title);
    }

    #[test]
    fn a_title_without_saves_gets_empty_folders() {
        let title = temp("empty");
        std::fs::create_dir_all(&title).unwrap();
        let (sandbox, problems) = make(&title);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(sandbox.join("saves").is_dir() && sandbox.join("storage").is_dir());
        let _ = std::fs::remove_dir_all(&title);
    }
}
