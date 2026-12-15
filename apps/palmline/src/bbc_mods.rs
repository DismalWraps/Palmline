//! Third-party mods that use the BBC mod ABI (for example VISF): a flat DLL in
//! a mods folder that exports `bbc_mod_init(base: usize, tls_index: u32)` (C
//! calling convention). Such a mod expects its host to call that export once
//! with the title's image base and the title's TLS index, after the host's own
//! setup and before the title's first instruction; on other hosts a proxy DLL
//! does that. Palmline does it itself, without the proxy:
//!
//! - **Loading.** The legacy loader (`crate::mods::load_mods`) loads them as any
//!   other legacy file the player confirmed, through [`load`]; each DLL that
//!   exports `bbc_mod_init` is noted, in load order.
//! - **The mod's own start stands down.** Loaded by a host without the proxy,
//!   such a DLL may re-route the host program's `LoadLibraryExW` import in its
//!   `DllMain`, to catch the title's image when it is mapped and start itself
//!   (and every DLL of the folder above the program) at the title's entry.
//!   Palmline maps the title with that very call, so any slot of
//!   palmline.exe's import address table such a DLL changes while it loads is
//!   put back at once: only Palmline starts it, once, and the other files of
//!   the mods folders stay with Palmline's loader and its confirmations.
//! - **The start** ([`init_all`], from `run::run` after every hook of
//!   Palmline's, right before the title's main thread starts):
//!   `bbc_mod_init(image base, TLS index)` once per DLL, in load order. The TLS
//!   index is the one Windows gave the image, as read before Palmline's static
//!   TLS redirect set the image's `_tls_index` to 0
//!   (`palmline_loader::title_tls_index`), `u32::MAX` when the image has no
//!   static TLS: what the mods' own loaders pass.
//! - **Data folder** ([`DATA_DIR`]): `<mods folder>\bbc\` beside the DLL holds the
//!   mods' data (VISF: `intimacy\packs\<pack>\`, `intimacy-keys.ini`, its
//!   `mods.ini`). Those mods find it through `BBC_MODS_INI`,
//!   `BBC_INTIMACY_KEYS_INI` and `BBC_INTIMACY_PACKS`, set here before the first
//!   call unless set already; the folder is made then if it is not there (the
//!   switches file is written without making it). The file overrides' scan
//!   leaves the folder out.
//! - **On by default.** VISF's main switch is off unless its `mods.ini` turns
//!   it on; Palmline sets the mod's own variable for it, `BBC_MOD_INTIMACY=1`,
//!   before the first call unless it is set already, so the mod runs unless
//!   `mods.ini` says `0` (the mod reads the file after the variable: the
//!   player's 0 stays off). The log says which.
//! - **Settings on F1 > Mod settings** ([`settings_items`], [`set_setting`]):
//!   a section for each such DLL, made by `palmline_modhost::bbc` from the
//!   mods' files (`mods.ini`, `intimacy-keys.ini`, as the variables above name
//!   them) and from the rows the DLL names itself (read from the file once).
//!   A change is written to the mod's file at once, whole (a new file put in
//!   place of the old).
//! - `PALMLINE_BBC_MODS=0` leaves the calls out (the DLLs still load, and do
//!   nothing); `PALMLINE_NO_MODS=1` loads no mod at all.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The mods' data folder in a mods folder.
pub const DATA_DIR: &str = palmline_modhost::BBC_DATA_DIR;
/// The export Palmline calls.
#[cfg_attr(not(windows), allow(dead_code))]
const INIT_EXPORT: &std::ffi::CStr = c"bbc_mod_init";
/// The switch: `0` leaves the calls out.
const SWITCH: &str = "PALMLINE_BBC_MODS";
/// The mod's own variable for its main switch, and the value that turns it on: set before the
/// first call unless set already (a `0` for the switch in its `mods.ini` still turns it off).
const ON_BY_DEFAULT: (&str, &str) = ("BBC_MOD_INTIMACY", "1");

/// `bbc_mod_init(base, tls_index)`.
type InitFn = unsafe extern "C" fn(usize, u32);

/// A loaded DLL that exports `bbc_mod_init`.
#[derive(Clone)]
struct BbcMod {
    /// Its file name, for the log.
    name: String,
    /// The mods folder it lies in.
    folder: PathBuf,
    init: InitFn,
}

/// The BBC mods loaded, in load order.
static MODS: Mutex<Vec<BbcMod>> = Mutex::new(Vec::new());
/// Set once [`init_all`] ran.
static STARTED: AtomicBool = AtomicBool::new(false);

#[cfg_attr(not(windows), allow(dead_code))]
fn note(path: &Path, init: InitFn) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    MODS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(BbcMod { name, folder, init });
}

/// Whether the calls are made: unless `PALMLINE_BBC_MODS` says off.
fn calls_on(asked: Option<bool>) -> bool {
    asked != Some(false)
}

/// The variables that tell the mods their data folder ([`DATA_DIR`] in
/// `folder`, the mods folder of the first BBC mod), with their values.
fn data_vars(folder: &Path) -> [(&'static str, PathBuf); 3] {
    let data = folder.join(DATA_DIR);
    [
        ("BBC_MODS_INI", data.join("mods.ini")),
        ("BBC_INTIMACY_KEYS_INI", data.join("intimacy-keys.ini")),
        ("BBC_INTIMACY_PACKS", data.join("intimacy").join("packs")),
    ]
}

/// The mods' switches file and keys file: as `BBC_MODS_INI` and `BBC_INTIMACY_KEYS_INI` name
/// them (set by the start, or before it), else in the data folder of `folder`.
fn files(folder: &Path) -> (PathBuf, PathBuf) {
    let [(switches, in_data), (keys, keys_in_data), _] = data_vars(folder);
    let named = |var: &str, or: PathBuf| std::env::var_os(var).filter(|v| !v.is_empty()).map_or(or, PathBuf::from);
    (named(switches, in_data), named(keys, keys_in_data))
}

/// What the switches file's text says of the main switch, for the log.
fn main_switch_said(text: Option<&str>) -> &'static str {
    match text.and_then(|t| palmline_modhost::bbc::ini_value(t, palmline_modhost::bbc::MAIN_SWITCH, false)) {
        None => "not set there: on",
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true") => "on",
        Some(_) => "off",
    }
}

/// The rows a BBC mod's DLL names, read from the file once: whether it is a mod with the files
/// the page knows, and the rows.
fn named_of(dll: &Path) -> (bool, Vec<palmline_modhost::bbc::Named>) {
    static NAMED: Mutex<Vec<(PathBuf, bool, Vec<palmline_modhost::bbc::Named>)>> = Mutex::new(Vec::new());
    let mut seen = NAMED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, known, named)) = seen.iter().find(|(p, _, _)| p == dll) {
        return (*known, named.clone());
    }
    let bytes = std::fs::read(dll).unwrap_or_default();
    let known = palmline_modhost::bbc::knows(&bytes);
    let named = palmline_modhost::bbc::named_after(&bytes, palmline_modhost::bbc::MAIN_SWITCH);
    tracing::info!(
        file = %dll.display(),
        "BBC mod ABI: settings of {} on F1 > Mod settings: {}, {} row(s) named in the DLL",
        dll.file_name().unwrap_or_default().to_string_lossy(),
        if known { "known" } else { "not known" },
        named.len()
    );
    seen.push((dll.to_path_buf(), known, named.clone()));
    (known, named)
}

/// The Mod settings page's sections of the BBC mods loaded, one per DLL in load order (see the
/// module's description); none when no such mod is loaded.
pub fn settings_items() -> Vec<palmline_modhost::menu::SettingItem> {
    let mods = MODS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let Some(first) = mods.first() else { return Vec::new() };
    let (switches, keys) = files(&first.folder);
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    let (switches, keys) = (read(&switches), read(&keys));
    let data = first.folder.join(DATA_DIR);
    mods.iter()
        .flat_map(|m| {
            let (known, named) = named_of(&m.folder.join(&m.name));
            palmline_modhost::bbc::setting_items(&m.name, &data, known, &named, &switches, &keys)
        })
        .collect()
}

/// A row of the BBC mods' sections changed to `value` on the Mod settings page: its file written,
/// whole (a new file put in place of the old, so the mod never reads half of it). What to show
/// when it is not written.
pub fn set_setting(key: &str, value: &palmline_modhost::SettingValue) -> Result<(), String> {
    let folder = MODS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).first().map(|m| m.folder.clone());
    let folder = folder.ok_or("no mod of the BBC mod ABI is loaded")?;
    let (switches, keys) = files(&folder);
    let path = |name: &str| if name == palmline_modhost::bbc::KEYS_FILE { keys.clone() } else { switches.clone() };
    let (file, text) = palmline_modhost::bbc::written(key, value, |name| std::fs::read_to_string(path(name)).unwrap_or_default())
        .ok_or_else(|| format!("{key}: not a setting of the mod"))?;
    let path = path(file);
    write_whole(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
    tracing::info!(file = %path.display(), "BBC mod ABI: {key} written to {}", path.display());
    Ok(())
}

/// Writes `text` to a file beside `path` and puts it in place of `path`.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".palmline-new");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Calls `init` of each of `mods` once with `base` and `tls_index`, after
/// `before` was told its name; nothing on a second call.
fn start(mods: &[BbcMod], base: usize, tls_index: u32, started: &AtomicBool, mut before: impl FnMut(&BbcMod)) -> usize {
    if mods.is_empty() || started.swap(true, Ordering::AcqRel) {
        return 0;
    }
    for m in mods {
        before(m);
        // SAFETY: the export the DLL names `bbc_mod_init`, of the ABI's
        // signature; the title image is mapped and set up, and no title code
        // runs yet.
        unsafe { (m.init)(base, tls_index) };
    }
    mods.len()
}

/// Calls `bbc_mod_init` of every BBC mod loaded, once: see the module's
/// description. `base`: the mapped title image; `tls_index`: the index
/// Windows gave it (`palmline_loader::title_tls_index`).
pub fn init_all(base: usize, tls_index: Option<u32>) {
    let mods = MODS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if mods.is_empty() {
        return;
    }
    if !calls_on(palmline_core::switch::asked(SWITCH)) {
        if !STARTED.swap(true, Ordering::AcqRel) {
            tracing::info!("BBC mod ABI: {} mod(s) loaded, bbc_mod_init not called ({SWITCH}=0)", mods.len());
        }
        return;
    }
    // Their switches file is written without making its folder.
    let _ = std::fs::create_dir_all(mods[0].folder.join(DATA_DIR));
    for (var, value) in data_vars(&mods[0].folder) {
        if std::env::var_os(var).is_none_or(|v| v.is_empty()) {
            // SAFETY: before the title runs; the mods read it in the calls below.
            unsafe { std::env::set_var(var, value) };
        }
    }
    let (var, on) = ON_BY_DEFAULT;
    let switches = files(&mods[0].folder).0;
    if std::env::var_os(var).is_none_or(|v| v.is_empty()) {
        // SAFETY: as above.
        unsafe { std::env::set_var(var, on) };
        let said = main_switch_said(std::fs::read_to_string(&switches).ok().as_deref());
        tracing::info!("BBC mod ABI: {var}={on}: the main switch is on unless {} says 0 (it says: {said})", switches.display());
    } else {
        tracing::info!("BBC mod ABI: {var} is set already; left as it is");
    }
    for m in &mods {
        named_of(&m.folder.join(&m.name));
    }
    let tls_index = tls_index.unwrap_or(u32::MAX);
    start(&mods, base, tls_index, &STARTED, |m| {
        tracing::info!(file = %m.name, "BBC mod ABI: bbc_mod_init(base {base:#x}, TLS index {tls_index}) of {}", m.name);
    });
}

/// Loads a legacy mod file (`LoadLibraryW`), and notes it if it exports
/// `bbc_mod_init`, putting back what it changed in palmline.exe's import
/// address table as it loaded. The Windows error when it does not load.
#[cfg(windows)]
pub(crate) fn load(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    let before = iat::Table::own().map(|t| (t, t.read()));
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated UTF-16 path.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        return Err(unsafe { GetLastError() });
    }
    // SAFETY: a module just loaded, a NUL-terminated name.
    let Some(init) = (unsafe { GetProcAddress(module, INIT_EXPORT.as_ptr().cast()) }) else {
        return Ok(());
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if let Some((table, before)) = before {
        let put_back = table.put_back(&before);
        if put_back > 0 {
            tracing::info!(
                file = %name,
                "BBC mod ABI: {name} re-routed {put_back} of palmline.exe's imports as it loaded; put back (Palmline starts it)"
            );
        }
    }
    // SAFETY: the ABI's signature of `bbc_mod_init`.
    note(path, unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, InitFn>(init) });
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn load(path: &Path) -> Result<(), u32> {
    crate::mods::load_library(path)
}

/// The slots of a table that differ from `before`, by index.
#[cfg_attr(not(windows), allow(dead_code))]
fn changed(before: &[usize], now: &[usize]) -> Vec<usize> {
    before.iter().zip(now).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect()
}

/// palmline.exe's own import address table.
#[cfg(windows)]
mod iat {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

    /// `IMAGE_DIRECTORY_ENTRY_IAT`.
    const IAT_DIRECTORY: usize = 12;

    #[derive(Clone, Copy)]
    pub(super) struct Table {
        at: usize,
        slots: usize,
    }

    impl Table {
        /// A table of `slots` pointers at `at`.
        #[cfg(test)]
        pub(super) fn at(at: usize, slots: usize) -> Table {
            Table { at, slots }
        }

        /// The main module's table, from its headers' IAT directory.
        pub(super) fn own() -> Option<Table> {
            // SAFETY: the main module's handle is its base; its headers are
            // mapped and only read here.
            unsafe {
                let base = GetModuleHandleW(std::ptr::null()) as usize;
                if base == 0 || (base as *const u16).read_unaligned() != 0x5A4D {
                    return None;
                }
                let pe = base + ((base + 0x3C) as *const u32).read_unaligned() as usize;
                if (pe as *const u32).read_unaligned() != 0x4550 || ((pe + 24) as *const u16).read_unaligned() != 0x20B {
                    return None;
                }
                let dir = pe + 24 + 112 + IAT_DIRECTORY * 8;
                let rva = (dir as *const u32).read_unaligned() as usize;
                let size = ((dir + 4) as *const u32).read_unaligned() as usize;
                (rva != 0 && size >= 8).then_some(Table { at: base + rva, slots: size / 8 })
            }
        }

        pub(super) fn read(&self) -> Vec<usize> {
            // SAFETY: the table lies in the mapped main module.
            (0..self.slots).map(|i| unsafe { ((self.at + i * 8) as *const usize).read_volatile() }).collect()
        }

        /// Writes back every slot that differs from `before`; how many.
        pub(super) fn put_back(&self, before: &[usize]) -> usize {
            let changed = super::changed(before, &self.read());
            for &i in &changed {
                let slot = (self.at + i * 8) as *mut usize;
                let mut old = 0u32;
                // SAFETY: a slot of the table; its protection is put back.
                unsafe {
                    if VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut old) != 0 {
                        slot.write_volatile(before[i]);
                        VirtualProtect(slot.cast(), 8, old, &mut old);
                    }
                }
            }
            changed.len()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static SEEN: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn fake_init(base: usize, tls_index: u32) {
        CALLS.fetch_add(1, Ordering::SeqCst);
        SEEN.lock().unwrap().push((base, tls_index));
    }

    fn fake(name: &str) -> BbcMod {
        BbcMod { name: name.to_owned(), folder: PathBuf::from(r"C:\Palmline\mods"), init: fake_init }
    }

    #[test]
    fn each_mod_is_started_once_with_the_base_and_the_tls_index_in_load_order() {
        let started = AtomicBool::new(false);
        let mut told = Vec::new();
        let mods = [fake("bbc_mods.dll"), fake("other.dll")];
        let n = start(&mods, 0x7ff6_0000_0000, 3, &started, |m| told.push(m.name.clone()));
        assert_eq!(n, 2);
        assert_eq!(told, ["bbc_mods.dll", "other.dll"]);
        // A second start calls nothing.
        assert_eq!(start(&mods, 0x7ff6_0000_0000, 3, &started, |_| panic!("started twice")), 0);
        let seen = SEEN.lock().unwrap();
        assert!(seen.iter().filter(|s| **s == (0x7ff6_0000_0000, 3)).count() >= 2, "{seen:?}");
    }

    #[test]
    fn without_a_mod_nothing_starts_and_a_later_start_still_can() {
        let started = AtomicBool::new(false);
        assert_eq!(start(&[], 1, 0, &started, |_| panic!("no mod")), 0);
        assert!(!started.load(Ordering::SeqCst));
    }

    #[test]
    fn only_an_off_word_leaves_the_calls_out() {
        assert!(calls_on(None));
        assert!(calls_on(Some(true)));
        assert!(!calls_on(Some(false)));
    }

    #[test]
    fn the_data_folder_lies_beside_the_dll_in_its_mods_folder() {
        let vars = data_vars(Path::new(r"C:\Palmline\mods"));
        assert_eq!(vars[0], ("BBC_MODS_INI", PathBuf::from(r"C:\Palmline\mods\bbc\mods.ini")));
        assert_eq!(vars[1], ("BBC_INTIMACY_KEYS_INI", PathBuf::from(r"C:\Palmline\mods\bbc\intimacy-keys.ini")));
        assert_eq!(vars[2], ("BBC_INTIMACY_PACKS", PathBuf::from(r"C:\Palmline\mods\bbc\intimacy\packs")));
    }

    #[test]
    fn the_files_lie_in_the_data_folder_unless_a_variable_names_them() {
        let (switches, keys) = files(Path::new(r"C:\Palmline\mods"));
        // The test program sets neither variable.
        if std::env::var_os("BBC_MODS_INI").is_none() {
            assert_eq!(switches, PathBuf::from(r"C:\Palmline\mods\bbc\mods.ini"));
        }
        if std::env::var_os("BBC_INTIMACY_KEYS_INI").is_none() {
            assert_eq!(keys, PathBuf::from(r"C:\Palmline\mods\bbc\intimacy-keys.ini"));
        }
    }

    #[test]
    fn the_log_says_what_the_switches_file_says_of_the_main_switch() {
        assert_eq!(main_switch_said(None), "not set there: on");
        assert_eq!(main_switch_said(Some("; nothing\n")), "not set there: on");
        assert_eq!(main_switch_said(Some("intimacy.enabled = 0\n")), "off");
        assert_eq!(main_switch_said(Some("intimacy.enabled = 1\n")), "on");
    }

    #[test]
    fn the_slots_a_dll_changed_are_found() {
        assert_eq!(changed(&[1, 2, 3, 4], &[1, 9, 3, 8]), [1, 3]);
        assert!(changed(&[1, 2], &[1, 2]).is_empty());
    }

    /// The slots are put back as they were: a slot re-routed the way a BBC
    /// mod's `DllMain` does it (aimed at a function of its own) holds the
    /// original again, and an unchanged table stays so. On a table of the
    /// test's own, since the test program's imports are in use by the other
    /// tests.
    #[cfg(windows)]
    #[test]
    fn a_rerouted_slot_is_put_back() {
        let mut slots: Vec<usize> = vec![0x1000, 0x2000, 0x3000, 0];
        let before = slots.clone();
        let table = iat::Table::at(slots.as_mut_ptr() as usize, slots.len());
        assert_eq!(table.put_back(&before), 0);
        slots[1] = fake_init as *const () as usize;
        assert_eq!(table.read()[1], fake_init as *const () as usize);
        assert_eq!(table.put_back(&before), 1);
        assert_eq!(slots, before);
    }

    /// palmline.exe's own table is found from its headers (here the test
    /// program's) and read.
    #[cfg(windows)]
    #[test]
    fn the_programs_own_table_is_found() {
        let table = iat::Table::own().expect("the IAT directory");
        assert!(table.read().iter().any(|&v| v != 0));
    }
}
