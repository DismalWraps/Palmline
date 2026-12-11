// SPDX-License-Identifier: GPL-3.0-or-later
//! `scan` on folders made for each test (under the build's target folder,
//! not the system's temp folder).

use super::*;
use std::fs;

/// A fresh folder for one test, beside the test program in the target folder.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let exe = std::env::current_exe().expect("test program path");
        let base = exe.parent().and_then(Path::parent).expect("target folder").join("palmline-modhost-tests");
        let dir = base.join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch folder");
        Scratch(dir)
    }

    fn file(&self, rel: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        path
    }

    fn folder(&self, rel: &str, role: Role) -> Folder {
        let path = self.0.join(rel);
        fs::create_dir_all(&path).unwrap();
        Folder { path, role }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A minimal x86-64 PE DLL whose export table names `export`.
fn dll(export: &str) -> Vec<u8> {
    let mut f = vec![0u8; 0x400];
    let put16 = |f: &mut Vec<u8>, at: usize, v: u16| f[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 = |f: &mut Vec<u8>, at: usize, v: u32| f[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let put64 = |f: &mut Vec<u8>, at: usize, v: u64| f[at..at + 8].copy_from_slice(&v.to_le_bytes());
    f[0..2].copy_from_slice(b"MZ");
    put32(&mut f, 0x3C, 0x40);
    f[0x40..0x44].copy_from_slice(b"PE\0\0");
    // COFF header.
    put16(&mut f, 0x44, 0x8664);
    put16(&mut f, 0x46, 1);
    put16(&mut f, 0x54, 0xF0);
    put16(&mut f, 0x56, 0x2022);
    // PE32+ optional header.
    let o = 0x58;
    put16(&mut f, o, 0x20B);
    put64(&mut f, o + 24, 0x1_8000_0000);
    put32(&mut f, o + 32, 0x1000);
    put32(&mut f, o + 36, 0x200);
    put16(&mut f, o + 40, 6);
    put16(&mut f, o + 48, 6);
    put32(&mut f, o + 56, 0x2000);
    put32(&mut f, o + 60, 0x200);
    put16(&mut f, o + 68, 2);
    put32(&mut f, o + 108, 16);
    // Export directory: RVA 0x1000, 0x80 bytes.
    put32(&mut f, o + 112, 0x1000);
    put32(&mut f, o + 116, 0x80);
    // Section header.
    let s = o + 0xF0;
    f[s..s + 6].copy_from_slice(b".edata");
    put32(&mut f, s + 8, 0x1000);
    put32(&mut f, s + 12, 0x1000);
    put32(&mut f, s + 16, 0x200);
    put32(&mut f, s + 20, 0x200);
    put32(&mut f, s + 36, 0x4000_0040);
    // The export directory at file 0x200 = RVA 0x1000.
    let e = 0x200;
    put32(&mut f, e + 12, 0x1060);
    put32(&mut f, e + 16, 1);
    put32(&mut f, e + 20, 1);
    put32(&mut f, e + 24, 1);
    put32(&mut f, e + 28, 0x1028);
    put32(&mut f, e + 32, 0x102C);
    put32(&mut f, e + 36, 0x1030);
    put32(&mut f, e + 0x28, 0x1800);
    put32(&mut f, e + 0x2C, 0x1040);
    put16(&mut f, e + 0x30, 0);
    let name = export.as_bytes();
    f[e + 0x40..e + 0x40 + name.len()].copy_from_slice(name);
    f[e + 0x60..e + 0x68].copy_from_slice(b"test.dll");
    f
}

fn sha(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(data))
}

fn confirm(scratch: &Scratch, folder: &str, files: &[&[u8]]) {
    let mut text = String::from("# Written by the Palmline launcher.\nformat = 1\n");
    for data in files {
        text.push_str(&format!("\n[[confirmed]]\nfile = \"x.dll\"\nsha256 = \"{}\"\n", sha(data)));
    }
    scratch.file(&format!("{folder}/{CONFIRMATIONS_FILE}"), text.as_bytes());
}

const MANIFEST: &str = r#"[mod]
id = "ID"
name = "Test mod"
version = "1.0.0"
authors = ["Tester"]
license = "GPL-3.0-or-later"
source = "https://example.org/src"
kind = "native"
entry = "mod.dll"
abi = "1.0"
game = ["1.0.2.1"]
"#;

fn sdk_mod(scratch: &Scratch, folder: &str, id: &str, extra: &str) {
    let text = MANIFEST.replace("ID", id) + extra;
    scratch.file(&format!("{folder}/{id}/mod.toml"), text.as_bytes());
    scratch.file(&format!("{folder}/{id}/mod.dll"), &dll("palmline_mod_v1"));
}

fn find<'a>(scan: &'a Scan, id: &str) -> &'a ModEntry {
    scan.mods.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("{id} not found in {:#?}", scan.mods))
}

fn codes(m: &ModEntry) -> Vec<&'static str> {
    m.problems.iter().map(|p| p.code).collect()
}

#[test]
fn the_test_dll_is_read_as_exporting_the_entry() {
    assert_eq!(exports_entry(&dll("palmline_mod_v1")), Ok(true));
    assert_eq!(exports_entry(&dll("something_else")), Ok(false));
    assert!(exports_entry(b"not a dll at all").is_err());
}

#[test]
fn a_legacy_file_without_confirmation_does_not_load() {
    let s = Scratch::new("legacy-unconfirmed");
    let mods = s.folder("mods", Role::Package);
    s.file("mods/trainer.dll", b"trainer");
    let scan = scan(&[mods]);
    let m = find(&scan, "trainer.dll");
    assert_eq!(m.state, State::NeedsConfirmation);
    assert_eq!(m.kind, Kind::LegacyDll);
    assert_eq!(m.sha256.as_deref(), Some(sha(b"trainer").as_str()));
    assert!(!m.source_known());
    assert_eq!(scan.legacy_load_lists(), vec![Vec::<PathBuf>::new()]);
    assert!(m.summary().contains("confirm it once in the launcher's Mods tab"), "{}", m.summary());
}

#[test]
fn a_confirmed_legacy_file_loads_and_a_changed_one_needs_confirming_again() {
    let s = Scratch::new("legacy-confirmed");
    let mods = s.folder("mods", Role::Package);
    let path = s.file("mods/trainer.dll", b"trainer v1");
    confirm(&s, "mods", &[b"trainer v1"]);
    let first = scan(std::slice::from_ref(&mods));
    assert_eq!(find(&first, "trainer.dll").state, State::Ready);
    assert_eq!(find(&first, "trainer.dll").load_position, Some(1));
    assert_eq!(first.legacy_load_lists(), vec![vec![path.clone()]]);
    fs::write(&path, b"trainer v2").unwrap();
    assert_eq!(find(&scan(&[mods]), "trainer.dll").state, State::NeedsConfirmation);
}

#[test]
fn vicehook_loads_its_asi_when_all_are_confirmed() {
    let s = Scratch::new("vicehook-all");
    let mods = s.folder("mods", Role::Package);
    s.file("mods/ViceHook.dll", b"host");
    s.file("mods/Kerosene.asi", b"kerosene");
    s.file("mods/ViceMenu.asi", b"menu");
    confirm(&s, "mods", &[b"host", b"kerosene", b"menu"]);
    let scan = scan(&[mods]);
    assert_eq!(find(&scan, "ViceHook.dll").state, State::Ready);
    for asi in ["Kerosene.asi", "ViceMenu.asi"] {
        let m = find(&scan, asi);
        assert_eq!((m.state, m.host.as_deref(), m.load_position), (State::LeftToHost, Some("ViceHook.dll"), None));
    }
    assert_eq!(scan.legacy_load_lists()[0].len(), 3);
}

#[test]
fn vicehook_is_held_back_while_an_asi_beside_it_is_unconfirmed() {
    let s = Scratch::new("vicehook-held");
    let mods = s.folder("mods", Role::Package);
    s.file("mods/ViceHook.dll", b"host");
    s.file("mods/Kerosene.asi", b"kerosene");
    s.file("mods/Unknown.asi", b"unknown");
    confirm(&s, "mods", &[b"host", b"kerosene"]);
    let scan = scan(&[mods]);
    let host = find(&scan, "ViceHook.dll");
    assert_eq!(host.state, State::HeldBack);
    assert!(host.problems[0].message.contains("Unknown.asi"), "{:?}", host.problems);
    // Without the host, palmline loads the confirmed .asi itself, as before.
    assert_eq!(find(&scan, "Kerosene.asi").state, State::Ready);
    assert_eq!(find(&scan, "Unknown.asi").state, State::NeedsConfirmation);
    let lists = scan.legacy_load_lists();
    assert_eq!(lists[0].len(), 1);
    assert!(lists[0][0].ends_with("Kerosene.asi"));
}

#[test]
fn a_file_name_seen_in_an_earlier_folder_is_a_duplicate() {
    let s = Scratch::new("legacy-duplicate");
    let root = s.folder("mods", Role::Package);
    let bin = s.folder("bin/mods", Role::Exe);
    s.file("mods/trainer.dll", b"a");
    s.file("bin/mods/Trainer.dll", b"b");
    confirm(&s, "mods", &[b"a", b"b"]);
    let scan = scan(&[root, bin]);
    assert_eq!(scan.mods[0].state, State::Ready);
    assert_eq!(scan.mods[1].state, State::Duplicate);
}

#[test]
fn a_good_sdk_mod_is_ready_and_listed_after_the_legacy_files() {
    let s = Scratch::new("sdk-good");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "hello", "");
    s.file("mods/old.dll", b"old");
    confirm(&s, "mods", &[b"old"]);
    let scan = scan(&[mods]);
    let m = find(&scan, "hello");
    assert_eq!(m.state, State::Ready, "{:?}", m.problems);
    assert_eq!(m.kind, Kind::Native);
    assert_eq!(m.load_position, Some(2));
    assert_eq!(m.file_name().as_deref(), Some("mod.dll"));
    assert!(m.source_known());
    assert_eq!(scan.mods[0].id, "old.dll");
    // SDK mods are not in the legacy lists.
    assert_eq!(scan.legacy_load_lists()[0].len(), 1);
}

#[test]
fn a_mod_without_source_address_or_source_is_refused_and_with_its_source_accepted() {
    let s = Scratch::new("sdk-source");
    let mods = s.folder("mods", Role::Package);
    let no_source = MANIFEST.replace("source = \"https://example.org/src\"\n", "").replace("ID", "nosrc");
    s.file("mods/nosrc/mod.toml", no_source.as_bytes());
    s.file("mods/nosrc/mod.dll", &dll("palmline_mod_v1"));
    let scan1 = scan(std::slice::from_ref(&mods));
    let m = find(&scan1, "nosrc");
    assert_eq!(m.state, State::Refused);
    assert_eq!(codes(m), ["source-missing"]);
    s.file("mods/nosrc/src/lib.rs", b"// the source");
    let scan2 = scan(&[mods]);
    let m = find(&scan2, "nosrc");
    assert_eq!(m.state, State::Ready, "{:?}", m.problems);
    assert!(m.source_in_folder);
}

#[test]
fn a_mod_under_an_incompatible_licence_is_refused() {
    let s = Scratch::new("sdk-licence");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "closed", "");
    let text = MANIFEST.replace("ID", "closed").replace("GPL-3.0-or-later", "LicenseRef-Proprietary");
    s.file("mods/closed/mod.toml", text.as_bytes());
    let scan = scan(&[mods]);
    let m = find(&scan, "closed");
    assert_eq!(m.state, State::Refused);
    assert_eq!(codes(m), ["license-not-compatible"]);
    assert!(m.summary().contains("refused: mod.license"), "{}", m.summary());
}

#[test]
fn entry_problems_are_named() {
    let s = Scratch::new("sdk-entry");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "noexport", "");
    s.file("mods/noexport/mod.dll", &dll("DllMain"));
    sdk_mod(&s, "mods", "notpe", "");
    s.file("mods/notpe/mod.dll", b"MZ but nothing else");
    sdk_mod(&s, "mods", "missing", "");
    fs::remove_file(s.0.join("mods/missing/mod.dll")).unwrap();
    let scan = scan(&[mods]);
    assert_eq!(codes(find(&scan, "noexport")), ["entry-no-export"]);
    assert_eq!(codes(find(&scan, "notpe")), ["entry-invalid"]);
    assert_eq!(codes(find(&scan, "missing")), ["entry-not-found"]);
}

#[test]
fn pinned_files_must_match() {
    let s = Scratch::new("sdk-files");
    let mods = s.folder("mods", Role::Package);
    let good = sha(&dll("palmline_mod_v1"));
    sdk_mod(&s, "mods", "pinned", &format!("\n[files]\n\"mod.dll\" = \"{good}\"\n"));
    sdk_mod(&s, "mods", "tampered", &format!("\n[files]\n\"mod.dll\" = \"{}\"\n", "0".repeat(64)));
    let scan = scan(&[mods]);
    assert_eq!(find(&scan, "pinned").state, State::Ready);
    assert_eq!(codes(find(&scan, "tampered")), ["file-hash-mismatch"]);
}

#[test]
fn order_conflicts_and_cycles_through_the_folders() {
    let s = Scratch::new("sdk-order");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "base", "");
    sdk_mod(&s, "mods", "addon", "\n[load]\nafter = [\"base\"]\n");
    sdk_mod(&s, "mods", "rival", "\n[load]\nconflicts = [\"addon\"]\n");
    sdk_mod(&s, "mods", "loop-a", "\n[load]\nafter = [\"loop-b\"]\n");
    sdk_mod(&s, "mods", "loop-b", "\n[load]\nafter = [\"loop-a\"]\n");
    s.file("mods/order.toml", b"order = [\"rival\", \"ghost\"]\n");
    let scan = scan(&[mods]);
    let ready: Vec<&str> = scan.mods.iter().filter(|m| m.state == State::Ready).map(|m| m.id.as_str()).collect();
    assert_eq!(ready, ["rival", "base"]);
    let addon = find(&scan, "addon");
    assert_eq!((addon.state, addon.conflicts_with.as_deref()), (State::Conflict, Some("rival")));
    assert_eq!(find(&scan, "loop-a").state, State::Cycle);
    assert_eq!(find(&scan, "loop-b").cycle, ["loop-a", "loop-b"]);
    assert_eq!(scan.problems.iter().map(|p| p.code).collect::<Vec<_>>(), ["order-unknown-id"]);
    assert_eq!(scan.order_file.as_deref(), Some(s.0.join("mods/order.toml").as_path()));
}

#[test]
fn the_same_id_in_a_later_folder_is_a_duplicate() {
    let s = Scratch::new("sdk-duplicate");
    let root = s.folder("mods", Role::Package);
    let user = s.folder("user/mods", Role::User);
    sdk_mod(&s, "mods", "hello", "");
    sdk_mod(&s, "user/mods", "hello", "");
    let scan = scan(&[root, user]);
    let states: Vec<(State, Role)> = scan.mods.iter().map(|m| (m.state, m.role)).collect();
    assert_eq!(states, [(State::Ready, Role::Package), (State::Duplicate, Role::User)]);
}

#[test]
fn what_lies_in_disabled_is_listed_and_never_loaded() {
    let s = Scratch::new("disabled");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods/.disabled", "hello", "");
    s.file("mods/.disabled/trainer.asi", b"x");
    confirm(&s, "mods", &[b"x"]);
    let scan = scan(&[mods]);
    assert_eq!(scan.mods.len(), 2);
    assert!(scan.mods.iter().all(|m| m.state == State::Disabled && m.load_position.is_none()));
    assert_eq!(find(&scan, "hello").manifest.as_ref().map(|m| m.name.as_str()), Some("Test mod"));
    assert!(scan.legacy_load_lists()[0].is_empty());
}

#[test]
fn folders_without_a_manifest_are_not_mods() {
    // ViceHook plugins keep data folders beside them.
    let s = Scratch::new("plain-folders");
    let mods = s.folder("mods", Role::Package);
    s.file("mods/ViceMenu/config.ini", b"[menu]");
    assert!(scan(&[mods]).mods.is_empty());
}

#[test]
fn a_broken_confirmations_file_is_a_warning_and_confirms_nothing() {
    let s = Scratch::new("confirmations-broken");
    let mods = s.folder("mods", Role::Package);
    s.file("mods/trainer.dll", b"t");
    s.file(&format!("mods/{CONFIRMATIONS_FILE}"), b"[[confirmed]\nsha256 =");
    let scan = scan(&[mods]);
    assert_eq!(find(&scan, "trainer.dll").state, State::NeedsConfirmation);
    assert_eq!(scan.problems[0].code, "confirmations-unreadable");
}

#[test]
fn the_json_has_every_documented_field() {
    let s = Scratch::new("json");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "hello", "\n[actions]\ngreet = \"Say hello\"\n\n[settings.greeting]\ntype = \"string\"\ndefault = \"Hi\"\n");
    s.file("mods/trainer.dll", b"t");
    let text = scan(&[mods]).to_json("0.1.0", false, false);
    for key in [
        "\"format\": 1",
        "\"palmline_version\": \"0.1.0\"",
        "\"abi\": \"1.0\"",
        "\"sdk_mods_run\": false",
        "\"no_mods\": false",
        "\"role\": \"package\"",
        "\"confirmations\": []",
        "\"order_file\": null",
        "\"state\": \"needs-confirmation\"",
        "\"kind\": \"legacy-dll\"",
        "\"state\": \"ready\"",
        "\"load_position\": 1",
        "\"source_known\": true",
        "\"code\": \"legacy-not-confirmed\"",
        "\"id\": \"greet\"",
        "\"default\": \"Hi\"",
        "\"file\": \"mod.dll\"",
    ] {
        assert!(text.contains(key), "{key} missing in\n{text}");
    }
}

#[test]
fn check_folder_reads_one_mod() {
    let s = Scratch::new("check");
    sdk_mod(&s, "mods", "hello", "");
    assert_eq!(check_folder(&s.0.join("mods/hello")).state, State::Ready);
    s.folder("mods/empty", Role::Package);
    let empty = check_folder(&s.0.join("mods/empty"));
    assert_eq!((empty.state, codes(&empty)), (State::Refused, vec!["manifest-unreadable"]));
}

#[test]
fn default_folders_follow_the_loader() {
    let root = Path::new("Palmline");
    let local = Path::new("Local");
    let folders = default_folders(Some(&root.join("bin").join("palmline.exe")), Some(local));
    let shown: Vec<(PathBuf, Role)> = folders.into_iter().map(|f| (f.path, f.role)).collect();
    assert_eq!(
        shown,
        [
            (root.join("mods"), Role::Package),
            (root.join("bin").join("mods"), Role::Exe),
            (local.join("palmline").join("mods"), Role::User),
        ]
    );
}

#[test]
fn without_a_bin_folder_the_package_is_the_exes_own_folder() {
    let pkg = Path::new("Games").join("Palmline");
    let local = Path::new("Local");
    let folders = default_folders(Some(&pkg.join("palmline.exe")), Some(local));
    let shown: Vec<(PathBuf, Role)> = folders.into_iter().map(|f| (f.path, f.role)).collect();
    // Not "Games\mods" (outside the package), and no second "exe" entry.
    assert_eq!(shown, [(pkg.join("mods"), Role::Package), (local.join("palmline").join("mods"), Role::User)]);
    // `bin` in any case counts; another name beside it does not.
    let upper = default_folders(Some(&pkg.join("BIN").join("palmline.exe")), None);
    assert_eq!(upper[0].path, pkg.join("mods"));
    let other = default_folders(Some(&pkg.join("binaries").join("palmline.exe")), None);
    assert_eq!((other.len(), other[0].path.clone(), other[0].role), (1, pkg.join("binaries").join("mods"), Role::Package));
}

#[test]
fn a_mod_requiring_one_that_does_not_load_is_left_out() {
    let s = Scratch::new("sdk-requires");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "menu-lib", "");
    sdk_mod(&s, "mods", "trainer", "\n[load]\nrequires = [\"menu-lib\"]\n");
    sdk_mod(&s, "mods", "orphan", "\n[load]\nrequires = [\"not-installed\"]\n");
    let scan = scan(&[mods]);
    let ready: Vec<&str> = scan.mods.iter().filter(|m| m.state == State::Ready).map(|m| m.id.as_str()).collect();
    assert_eq!(ready, ["menu-lib", "trainer"]);
    let orphan = find(&scan, "orphan");
    assert_eq!((orphan.state, orphan.missing.as_deref()), (State::Missing, Some("not-installed")));
    assert_eq!(codes(orphan), ["missing-requirement"]);
    assert!(scan.to_json("0.1.0", false, true).contains("\"state\": \"missing-requirement\""));
    assert!(scan.to_json("0.1.0", false, true).contains("\"sdk_mods_run\": true"));
    // What the host starts: the ready SDK mods in load order, with where
    // their entry, settings and quarantine are.
    let started: Vec<&str> = scan.sdk_ready().map(|m| m.id.as_str()).collect();
    assert_eq!(started, ["menu-lib", "trainer"]);
    let spec = find(&scan, "trainer").spec().unwrap();
    assert_eq!(spec.entry, s.0.join("mods").join("trainer").join("mod.dll"));
    assert_eq!((spec.dir, spec.mods_folder), (s.0.join("mods").join("trainer"), s.0.join("mods")));
    assert_eq!(spec.sha256, sha(&dll("palmline_mod_v1")));
}

#[test]
fn a_quarantined_mod_is_held_until_a_new_build_or_the_player_lets_it() {
    let s = Scratch::new("quarantine");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "crashy", "");
    sdk_mod(&s, "mods", "needs-crashy", "\n[load]\nrequires = [\"crashy\"]\n");
    let built = sha(&dll("palmline_mod_v1"));
    quarantine::add(&mods.path, quarantine::Entry { id: "crashy".into(), sha256: built, reason: "a panic in its tick".into() }).unwrap();
    let held = scan(std::slice::from_ref(&mods));
    let crashy = find(&held, "crashy");
    assert_eq!(crashy.state, State::Quarantined);
    assert!(crashy.problems[0].message.contains("a panic in its tick"));
    assert_eq!(find(&held, "needs-crashy").state, State::Missing);

    // Another build of the mod is not held.
    quarantine::add(&mods.path, quarantine::Entry { id: "crashy".into(), sha256: "00".repeat(32), reason: String::new() }).unwrap();
    assert_eq!(find(&scan(std::slice::from_ref(&mods)), "crashy").state, State::Ready);

    // Let again: the entry and the file go.
    assert!(quarantine::remove(&mods.path, "crashy").unwrap());
    assert!(!mods.path.join(quarantine::FILE).exists());
    assert!(!quarantine::remove(&mods.path, "crashy").unwrap());
}

#[test]
fn turning_a_mod_off_moves_it_into_disabled_and_back() {
    let s = Scratch::new("set-disabled");
    let mods = s.folder("mods", Role::Package);
    sdk_mod(&s, "mods", "hello", "");
    s.file("mods/trainer.asi", b"x");
    let off = set_disabled(&mods.path.join("hello"), &mods.path, true).unwrap();
    assert_eq!(off, mods.path.join(DISABLED_DIR).join("hello"));
    set_disabled(&mods.path.join("trainer.asi"), &mods.path, true).unwrap();
    let scan1 = scan(std::slice::from_ref(&mods));
    assert!(scan1.mods.iter().all(|m| m.state == State::Disabled), "{:#?}", scan1.mods);
    let on = set_disabled(&off, &mods.path, false).unwrap();
    assert_eq!(on, mods.path.join("hello"));
    assert_eq!(find(&scan(std::slice::from_ref(&mods)), "hello").state, State::Ready);
    // Nothing is overwritten, and nothing outside the folder is moved.
    sdk_mod(&s, "mods/.disabled", "hello", "");
    assert!(set_disabled(&on, &mods.path, true).is_err());
    assert!(set_disabled(&s.0.join("elsewhere"), &mods.path, true).is_err());
}
