// SPDX-License-Identifier: GPL-3.0-or-later
//! Quarantine: mods that faulted, crashed or hung are not loaded at the next
//! start until the player lets them again.
//!
//! Native mods run in the game's process, so a mod that crashes takes the
//! game with it; the least the host can do is not let it happen twice
//! unasked. When a mod reports a fault (the SDK does on a panic), when the
//! game crashes in a mod's code or inside one of its callbacks, or when a
//! callback blocks the game too long, the host writes the mod into
//! `quarantine.toml` in the mods folder the mod lies in. The scan then
//! reports it as `quarantined` and leaves it out, and so the mods that
//! require it.
//!
//! An entry holds the SHA-256 of the mod's entry DLL as it was: a new build
//! of the mod is not held. The launcher's Mods tab or F1 > Mods lets the
//! mod load again by removing its entry ([`remove`]); deleting the file
//! does the same for every mod of the folder.

use std::path::Path;

/// The file, in a mods folder.
pub const FILE: &str = "quarantine.toml";

/// One held mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// The entry DLL's SHA-256 (lower-case hex) when it was held; empty:
    /// any build of the mod is held.
    pub sha256: String,
    /// What happened, in English, for the log and the launcher.
    pub reason: String,
}

/// The entries of the folder's file; none when there is no file. An entry
/// that cannot be read is left out (the file is written only by Palmline).
pub fn read(folder: &Path) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(folder.join(FILE)) else { return Vec::new() };
    parse(&text)
}

fn parse(text: &str) -> Vec<Entry> {
    let Ok(doc) = text.parse::<toml::Table>() else { return Vec::new() };
    let Some(list) = doc.get("quarantined").and_then(toml::Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|v| {
            let t = v.as_table()?;
            let field = |k: &str| t.get(k).and_then(toml::Value::as_str).map(str::to_owned);
            Some(Entry { id: field("id")?, sha256: field("sha256").unwrap_or_default(), reason: field("reason").unwrap_or_default() })
        })
        .filter(|e| crate::manifest::valid_id(&e.id))
        .collect()
}

/// The entry that holds the mod `id` whose entry DLL has `sha256`, if any.
pub fn holds<'a>(entries: &'a [Entry], id: &str, sha256: Option<&str>) -> Option<&'a Entry> {
    entries.iter().find(|e| e.id == id && (e.sha256.is_empty() || sha256.is_some_and(|s| s.eq_ignore_ascii_case(&e.sha256))))
}

/// A TOML basic string.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render(entries: &[Entry]) -> String {
    let mut out = String::from(
        "# Written by Palmline: mods that faulted, crashed or hung, not loaded until\n\
         # the player lets them again (launcher Mods tab or F1 > Mods). Removing an\n\
         # entry, or this file, lets the mod load at the next start.\n\
         format = 1\n",
    );
    for e in entries {
        out.push_str(&format!(
            "\n[[quarantined]]\nid = {}\nsha256 = {}\nreason = {}\n",
            quoted(&e.id),
            quoted(&e.sha256),
            quoted(&e.reason)
        ));
    }
    out
}

/// Writes the folder's file with `entries`, or removes it when there are none.
fn write(folder: &Path, entries: &[Entry]) -> std::io::Result<()> {
    let path = folder.join(FILE);
    if entries.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    // Written beside and renamed over, so a crash while writing leaves the old file.
    let new = folder.join(format!("{FILE}.new"));
    std::fs::write(&new, render(entries))?;
    std::fs::rename(&new, &path)
}

/// Holds `entry`'s mod: adds it to the folder's file, in place of an entry
/// of the same id.
pub fn add(folder: &Path, entry: Entry) -> std::io::Result<()> {
    let mut entries = read(folder);
    entries.retain(|e| e.id != entry.id);
    entries.push(entry);
    write(folder, &entries)
}

/// Lets the mod `id` load again. Whether it was held.
pub fn remove(folder: &Path, id: &str) -> std::io::Result<bool> {
    let mut entries = read(folder);
    let before = entries.len();
    entries.retain(|e| e.id != id);
    if entries.len() == before {
        return Ok(false);
    }
    write(folder, &entries)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, sha: &str, reason: &str) -> Entry {
        Entry { id: id.into(), sha256: sha.into(), reason: reason.into() }
    }

    #[test]
    fn what_is_written_reads_back_even_with_quotes_and_newlines() {
        let list = [entry("a", "ab12", "it said \"no\"\nand C:\\x"), entry("b-c", "", "hung for 5 s")];
        assert_eq!(parse(&render(&list)), list);
    }

    #[test]
    fn a_new_build_of_the_mod_is_not_held() {
        let list = [entry("a", "ab12", "")];
        assert!(holds(&list, "a", Some("AB12")).is_some());
        assert!(holds(&list, "a", Some("cd34")).is_none());
        assert!(holds(&list, "a", None).is_none());
        assert!(holds(&list, "b", Some("ab12")).is_none());
        // No hash recorded: any build is held.
        assert!(holds(&[entry("a", "", "")], "a", Some("cd34")).is_some());
    }

    #[test]
    fn broken_files_and_entries_are_skipped() {
        assert!(parse("not toml [").is_empty());
        assert!(parse("[[quarantined]]\nid = \"Bad Id\"\n").is_empty());
        assert_eq!(parse("[[quarantined]]\nid = \"ok\"\n"), [entry("ok", "", "")]);
    }
}
