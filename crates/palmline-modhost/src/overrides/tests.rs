// SPDX-License-Identifier: GPL-3.0-or-later
//! The override index on folders made for each test (under the build's
//! target folder, not the system's temp folder).

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let exe = std::env::current_exe().expect("test program path");
        let base = exe.parent().and_then(Path::parent).expect("target folder").join("palmline-overrides-tests");
        let dir = base.join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch folder");
        Scratch(dir)
    }

    fn file(&self, rel: &str) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"x").unwrap();
        path
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn key(path: &str) -> Option<String> {
    let mut buf = [0u8; MAX_KEY];
    key_of(path.as_bytes(), &mut buf).map(|n| String::from_utf8(buf[..n].to_vec()).unwrap())
}

#[test]
fn keys_are_lower_case_with_forward_slashes() {
    assert_eq!(key("common:/data/handling.meta").as_deref(), Some("common:/data/handling.meta"));
    assert_eq!(key("COMMON:\\Data\\Handling.META").as_deref(), Some("common:/data/handling.meta"));
    assert_eq!(key("common:data/x.meta").as_deref(), Some("common:/data/x.meta"));
    assert_eq!(key("common://data\\/./x.meta").as_deref(), Some("common:/data/x.meta"));
    assert_eq!(key("G:\\x64\\a.xml").as_deref(), Some("g:/x64/a.xml"));
    assert_eq!(key("dlc_pack-2:/a").as_deref(), Some("dlc_pack-2:/a"));
    // Bytes above ASCII are kept as they are (the title compares ASCII only).
    assert_eq!(key("common:/Ä.meta").as_deref(), Some("common:/Ä.meta"));
}

#[test]
fn keys_refuse_what_cannot_be_an_override() {
    for path in [
        "",
        "data/handling.meta",
        ":/data/x",
        "common:/",
        "common:",
        "common:/data/../x",
        "common:/..",
        "com mon:/x",
        "com.mon:/x",
        "common:/a:b",
        "common:/a\u{1}b",
        "common:/a\u{7f}",
        "an-awfully-long-mount-name-over-32:/x",
    ] {
        assert_eq!(key(path), None, "{path:?}");
    }
    let long = format!("common:/{}", "a".repeat(MAX_KEY));
    assert_eq!(key(&long), None);
    let fits = format!("common:/{}", "a".repeat(MAX_KEY - "common:/".len()));
    assert_eq!(key(&fits).map(|k| k.len()), Some(MAX_KEY));
}

#[test]
fn stream_assets_are_z_extensions() {
    for yes in ["car.ztd", "car.ZDR", "a.zft", "x.zmap", "x.ztyp", "x.zmt", "pack.of.car.zcd"] {
        assert!(is_stream_asset(yes), "{yes}");
    }
    for no in ["README", "readme.txt", "notes.md", "a.ini", ".ztd", "car.z", "car.zabcdef", "car.rpf", "car.z-d"] {
        assert!(!is_stream_asset(no), "{no}");
    }
}

/// The layout of docs/modding.md section 8, over two mods folders.
fn layout(s: &Scratch) -> (PathBuf, PathBuf) {
    let package = s.dir("pkg/mods");
    s.file("pkg/mods/common/data/handling.meta");
    s.file("pkg/mods/Update/Data/Levels/DLCList.xml");
    s.file("pkg/mods/platform/data/events.ymt");
    s.file("pkg/mods/stream/my_pack/Car.ztd");
    s.file("pkg/mods/stream/my_pack/car.zft");
    s.file("pkg/mods/stream/README.txt");
    s.file("pkg/mods/g/common.rpf");
    s.file("pkg/mods/hello/mod.toml");
    s.file("pkg/mods/hello/data/x.meta");
    s.file("pkg/mods/.disabled/common/data/off.meta");
    s.file("pkg/mods/common/.hidden/x.meta");
    s.file("pkg/mods/ViceHook.dll");
    s.file("pkg/mods/My Mod/data/x.meta");
    let user = s.dir("user/mods");
    s.file("user/mods/COMMON/data/HANDLING.meta");
    s.file("user/mods/COMMON/data/other.meta");
    s.file("user/mods/stream/car.ztd");
    s.file("user/mods/stream/bike.ydr");
    (package, user)
}

#[test]
fn scan_takes_mounts_and_stream_and_leaves_the_rest() {
    let s = Scratch::new("scan");
    let (package, user) = layout(&s);
    let index = Index::scan(&[package.clone(), user.clone(), s.0.join("missing")]);
    let keys: Vec<_> = index.loose().iter().map(|l| (l.key.as_str(), l.folder, l.rel.as_str())).collect();
    // Folders in order; in a folder by name, bytewise (upper case first).
    assert_eq!(
        keys,
        [
            ("update:/data/levels/dlclist.xml", 0, "Update\\Data\\Levels\\DLCList.xml"),
            ("common:/data/handling.meta", 0, "common\\data\\handling.meta"),
            ("platform:/data/events.ymt", 0, "platform\\data\\events.ymt"),
            ("common:/data/other.meta", 1, "COMMON\\data\\other.meta"),
        ]
    );
    assert!(index.loose().iter().enumerate().all(|(i, l)| l.id == i));
    assert_eq!(index.mounts(), ["common", "platform", "update"]);
    let stream: Vec<_> = index.stream().iter().map(|f| (f.name.as_str(), f.folder, f.rel.as_str())).collect();
    assert_eq!(
        stream,
        [("car.ztd", 0, "stream\\my_pack\\Car.ztd"), ("car.zft", 0, "stream\\my_pack\\car.zft")]
    );
    // user's handling.meta and car.ztd lose to the package's; README.txt
    // and bike.ydr are no stream assets; common.rpf is an archive.
    assert_eq!(index.skipped.duplicates, 2);
    assert_eq!(index.skipped.not_assets, 2);
    assert_eq!(index.skipped.archives, 1);
    assert_eq!(index.skipped.links, 0);
    assert!(!index.is_empty());
    assert_eq!(index.folders(), [package, user, s.0.join("missing")]);
}

#[test]
fn lookup_matches_like_the_title() {
    let s = Scratch::new("lookup");
    let (package, user) = layout(&s);
    let index = Index::scan(&[package, user]);
    let rel = |p: &str| index.lookup(p.as_bytes()).map(|l| (l.folder, l.rel.clone()));
    let handling = Some((0, "common\\data\\handling.meta".to_owned()));
    assert_eq!(rel("common:/data/handling.meta"), handling);
    assert_eq!(rel("COMMON:/DATA/HANDLING.META"), handling);
    assert_eq!(rel("common:\\data\\handling.meta"), handling);
    assert_eq!(rel("common:/data//./handling.meta"), handling);
    assert_eq!(rel("common:/data/other.meta"), Some((1, "COMMON\\data\\other.meta".to_owned())));
    assert_eq!(rel("UPDATE:/data/levels/dlclist.xml").map(|r| r.0), Some(0));
    // Not modded, another mount, no mount, a way out, a folder.
    assert_eq!(rel("common:/data/carcols.meta"), None);
    assert_eq!(rel("update:/data/handling.meta"), None);
    assert_eq!(rel("x64:/data/handling.meta"), None);
    assert_eq!(rel("data/handling.meta"), None);
    assert_eq!(rel("common:/data/x/../handling.meta"), None);
    assert_eq!(rel("common:/data"), None);
    // SDK mod folders, `.disabled`, hidden parts and archives are no mounts or files.
    assert_eq!(rel("hello:/data/x.meta"), None);
    assert_eq!(rel("common:/data/off.meta"), None);
    assert_eq!(rel("common:/.hidden/x.meta"), None);
    assert_eq!(rel("g:/common.rpf"), None);
}

#[test]
fn an_empty_or_missing_folder_gives_an_empty_index() {
    let s = Scratch::new("empty");
    let empty = s.dir("mods");
    s.file("mods/ViceHook.dll");
    s.file("mods/hello/mod.toml");
    let index = Index::scan(&[empty, s.0.join("nothing-here")]);
    assert!(index.is_empty());
    assert_eq!(index.skipped.total(), 0);
    assert_eq!(index.lookup(b"common:/data/handling.meta"), None);
}

#[test]
fn the_data_folder_of_bbc_mods_is_no_mount() {
    let s = Scratch::new("bbc");
    let mods = s.dir("mods");
    s.file("mods/bbc_mods.dll");
    s.file("mods/bbc/mods.ini");
    s.file("mods/BBC/intimacy/packs/one/pack.json");
    let index = Index::scan(&[mods]);
    assert!(index.is_empty());
    assert!(index.mounts().is_empty());
    assert_eq!(index.skipped.total(), 0);
}

#[test]
fn paths_too_long_for_the_title_are_left_out() {
    let s = Scratch::new("long");
    let mods = s.dir("mods");
    let deep = format!("mods/common/{}/{}.meta", "d".repeat(120), "f".repeat(140));
    s.file(&deep);
    s.file(&format!("mods/stream/{}.ztd", "t".repeat(MAX_PATH_UNITS)));
    let index = Index::scan(&[mods]);
    assert!(index.is_empty());
    assert_eq!(index.skipped.too_long, 2);
}

#[test]
fn links_are_not_followed() {
    let s = Scratch::new("links");
    let mods = s.dir("mods");
    let outside = s.dir("outside");
    s.file("outside/handling.meta");
    s.file("mods/common/data/kept.meta");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, mods.join("common").join("linked")).is_ok();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, mods.join("common").join("linked")).is_ok();
    let index = Index::scan(&[mods]);
    assert_eq!(index.loose().len(), 1);
    assert!(index.lookup(b"common:/linked/handling.meta").is_none());
    if made {
        assert_eq!(index.skipped.links, 1);
    } else {
        // Making a link needs a right this account lacks: nothing to see.
        eprintln!("links_are_not_followed: no link could be made here");
    }
}
