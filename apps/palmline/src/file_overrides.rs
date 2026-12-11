//! File overrides, build 1.0.2.1 only (docs/modding.md section 8): game
//! files replaced by loose files in a mods folder, the game folder left
//! untouched. `PALMLINE_FILE_OVERRIDES=0` turns it off.
//!
//! - **Loose files** (`mods\<mount>\<path>` for the title's
//!   `<mount>:/<path>`): the title finds the device for a path through
//!   `rage::fiDevice::GetDevice` (+0x968480, a jump to its body at
//!   +0x968490; all 42 callers go through the jump). For a path the index
//!   has, the hook returns the title's own local-disk device
//!   (`fiDeviceLocal::sm_Instance`, +0x78F5EB0), which every path-taking
//!   method turns into a Windows path through `fiDeviceLocal::FixName`
//!   (+0x11348F0: `FixName(WCHAR out[256], const char* path)`). Its hook
//!   writes the mods file's path there, on a virtual drive of the mods
//!   folder (`palmline_hle::modules::files::mount`), so the title's
//!   `CreateFileW` and friends reach the file through Palmline's own path
//!   translation. Only read-only lookups are redirected, and a lookup for
//!   writing of a path that has a mods file gets no device rather than the
//!   local one: the title never writes into a mods folder.
//!   `PALMLINE_FILE_OVERRIDES_LOG=1` (a developer switch) places the
//!   GetDevice hook also without files and logs each path asked for once.
//! - **Stream files** (`mods\stream\...\<name>.<ext>`, models, textures):
//!   the first time `strPackfileManager::RegisterStreamingFile` (+0x258E220,
//!   `(u32* out, u32 handle)`) runs once the title's `RawStreamer`
//!   (+0x7BC7FC0) exists, the stream files are handed to the streamer
//!   (`GetEntryIndex`, its vtable +0x2A8) and their type and name hashes
//!   read back. From then on an archive entry registered with the same type
//!   and hashes is registered with the loose file's handle instead.
//!   Archives registered before the streamer existed are not looked at
//!   (the log counts them), and neither add-ons (new names) nor assets
//!   already registered are handled: those need a pass on the title's
//!   thread (VISE's "registered_addon" and "replaced_late"), not ported.
//!
//! Nothing is placed when the mods folders hold no override file: no hook,
//! no drive, nothing to pay. With files, a path of a mount that has none
//! costs a compare of its first bytes, and the streamer's hook three of the
//! title's own calls per archive entry while the title registers them.
//!
//! Where it comes from: VISE (keiranross/VISE, MIT, Copyright (c) letilav0;
//! `docs/vfs-modding-guide.md`, `docs/re-deep/rage9-fidevice-vfs-1.0.2.1.md`,
//! `plugins/vise-vfs`): the hooked functions, the addresses and the folder
//! layout. VISE hooks the same `GetDevice` but hands out a copy of the local
//! device whose 18 path-taking methods rewrite the path; here the local
//! device itself is returned and its one path function, FixName, rewrites
//! it. Every address was compared with the executable when this was written
//! (`verify_rvas.py`, kept with the port's notes) and is compared again
//! below, against the instructions that use it, before anything is placed.

use std::ffi::{CString, c_char};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};

use palmline_modhost::overrides::{Index, MAX_KEY};

/// The retail build these offsets are for (1.0.2.1, the BLAKE3 of the exe).
const RETAIL_BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// `rage::fiDevice::GetDevice(path, read_only)`: `jmp body` and 11 int3.
const GET_DEVICE: usize = 0x96_8480;
const GET_DEVICE_THUNK: [u8; 16] = [0xe9, 0x0b, 0, 0, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc];
/// Its body (push rsi; push rdi; push rbx; sub rsp, 0x30; mov ebx, edx).
const GET_DEVICE_BODY: usize = 0x96_8490;
const GET_DEVICE_BODY_ENTRY: [u8; 9] = [0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x89, 0xd3];
/// The mounts' search, which the body ends in.
const GET_DEVICE_MOUNTS: usize = 0x28c_8ec0;
/// `fiDeviceLocal::sm_Instance`, its vtable (81 entries), and entry 1 of
/// it (`OpenEx`), which shows that the table is the one taken to be.
const LOCAL_DEVICE: usize = 0x78f_5eb0;
const LOCAL_VTABLE: usize = 0x62f_dae0;
const LOCAL_OPEN_EX: usize = 0x1b9_8040;
/// `fiDevice::s_DefaultDevice`: the local device, for paths of no mount.
const DEFAULT_DEVICE: usize = 0x693_a270;
/// `fiDeviceLocal::FixName(WCHAR out[256], const char* path) -> out`:
/// push rsi; push rdi; sub rsp, 0x138.
const FIX_NAME: usize = 0x113_48f0;
const FIX_NAME_ENTRY: [u8; 9] = [0x56, 0x57, 0x48, 0x81, 0xec, 0x38, 0x01, 0, 0];
/// FixName's narrow clean-up (`/` to `\`, 255 bytes at most).
const FIX_NAME_CLEAN: usize = 0x54f_8a70;
/// The most WCHARs FixName's caller has room for (with the end).
const FIX_NAME_ROOM: usize = 256;

/// `strPackfileManager::RegisterStreamingFile(u32* out, u32 handle) -> out`:
/// push r15; push r14; push r13 (the three displaced), push r12, ...
const REGISTER: usize = 0x258_e220;
const REGISTER_ENTRY: [u8; 16] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x48];
const REGISTER_DISPLACED: usize = 6;
/// The collection registry (a pointer) and `GetCollection(registry, handle)`.
const COLLECTIONS: usize = 0x98d_4b30;
const GET_COLLECTION: usize = 0x4ef_c9f0;
const GET_COLLECTION_ENTRY: [u8; 5] = [0x48, 0x83, 0xec, 0x28, 0xe8];
/// `rage::RawStreamer::sm_Instance` (a pointer) and the streamer's vtable.
const RAW_STREAMER: usize = 0x7bc_7fc0;
const RAW_VTABLE: usize = 0x631_cdd0;
/// The collection methods (vtable offsets) and the streamer's own entries.
const ENTRY_INDEX: usize = 0x2a8;
const HASH32: usize = 0x2b0;
const HASH64: usize = 0x2b8;
const TYPE_ID: usize = 0x2c0;
const RAW_METHODS: [(usize, usize); 4] = [(ENTRY_INDEX, 0x13d_ef20), (HASH32, 0x9e_d480), (HASH64, 0x1fb_f160), (TYPE_ID, 0x2a8_9930)];
/// `GetEntryIndex(this, path)`: xor r8d, r8d; mov r9d, 0xff; jmp.
const ENTRY_INDEX_ENTRY: [u8; 9] = [0x45, 0x31, 0xc0, 0x41, 0xb9, 0xff, 0, 0, 0];
/// No streamer entry, no type.
const NO_ENTRY: u32 = 0xffff;
const NO_TYPE: u32 = 0xff;

/// An instruction of the title that uses one of the addresses above: where
/// it is, its length, where its 32-bit displacement starts, its first
/// bytes, what the displacement must reach, and what it is.
type Use = (usize, usize, usize, &'static [u8], usize, &'static str);

const LOOSE_USES: [Use; 7] = [
    (0x96_855b, 7, 3, &[0x48, 0x8d, 0x05], LOCAL_DEVICE, "GetDevice's local device"),
    (0x96_863f, 5, 1, &[0xe9], GET_DEVICE_MOUNTS, "GetDevice's jump to the mounts"),
    (0x28c_901d, 7, 3, &[0x48, 0x8b, 0x05], DEFAULT_DEVICE, "the mounts' default device"),
    (0x28c_21a9, 7, 3, &[0x48, 0x8d, 0x05], LOCAL_VTABLE, "the local device's vtable"),
    (0x28c_21bf, 7, 3, &[0x48, 0x89, 0x05], LOCAL_DEVICE, "the local device's making"),
    (0x1b9_8062, 5, 1, &[0xe8], FIX_NAME, "OpenEx's FixName call"),
    (0x113_4904, 5, 1, &[0xe8], FIX_NAME_CLEAN, "FixName's clean-up call"),
];

const STREAM_USES: [Use; 6] = [
    (0x258_e233, 7, 3, &[0x48, 0x8b, 0x0d], COLLECTIONS, "the registration's collection registry"),
    (0x258_e23c, 5, 1, &[0xe8], GET_COLLECTION, "the registration's GetCollection call"),
    (0x258_e49f, 7, 3, &[0x48, 0x8b, 0x1d], RAW_STREAMER, "the single-file registration's streamer"),
    (0x5bd_6a62, 7, 3, &[0x48, 0x89, 0x35], RAW_STREAMER, "the streamer's store"),
    (0x1dd_1ae4, 7, 3, &[0x48, 0x8d, 0x05], RAW_VTABLE, "the streamer's vtable"),
    (0x13d_eff0, 5, 1, &[0xe8], GET_DEVICE, "the streamer's open through GetDevice"),
];

/// Bytes that must be as they are: where, what, and what it is.
const LOOSE_BYTES: [(usize, &[u8], &str); 5] = [
    (GET_DEVICE, &GET_DEVICE_THUNK, "GetDevice's jump"),
    (GET_DEVICE_BODY, &GET_DEVICE_BODY_ENTRY, "GetDevice's body"),
    (FIX_NAME, &FIX_NAME_ENTRY, "FixName's entry"),
    // mov ecx, CP_UTF8 ... mov dword [rsp+0x28], 0x100: UTF-8 into 256 WCHARs.
    (0x113_4909, &[0xb9, 0xe9, 0xfd, 0, 0], "FixName's UTF-8"),
    (0x113_491e, &[0xc7, 0x44, 0x24, 0x28, 0, 1, 0, 0], "FixName's 256 WCHARs"),
];

const STREAM_BYTES: [(usize, &[u8], &str); 6] = [
    (REGISTER, &REGISTER_ENTRY, "RegisterStreamingFile's entry"),
    (GET_COLLECTION, &GET_COLLECTION_ENTRY, "GetCollection's entry"),
    (0x13d_ef20, &ENTRY_INDEX_ENTRY, "GetEntryIndex's entry"),
    // call [rax+0x2c0], [rax+0x2b0], [rax+0x2b8] on the collection.
    (0x258_e24c, &[0xff, 0x90, 0xc0, 0x02, 0, 0], "the registration's type call"),
    (0x258_e2be, &[0xff, 0x90, 0xb0, 0x02, 0, 0], "the registration's hash32 call"),
    (0x258_e2cf, &[0xff, 0x90, 0xb8, 0x02, 0, 0], "the registration's hash64 call"),
];

/// The most lines of hits and replacements written to the log.
const MOST_LINES: u32 = 256;

/// What the run has: the index, the image, and the paths handed out.
struct State {
    base: usize,
    index: Index,
    /// Per loose file (by id): `X:\<rel>` and the end, UTF-16.
    targets: Vec<Vec<u16>>,
    /// Per loose file: its first hit logged.
    logged: Vec<AtomicBool>,
    /// Per stream file: `X:\<rel>` for the streamer.
    stream_paths: Vec<Option<CString>>,
}

static STATE: OnceLock<State> = OnceLock::new();
/// The image's base, set before any hook is placed.
static BASE: AtomicUsize = AtomicUsize::new(0);
static FIX_NAME_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static REGISTER_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static LOOSE_ON: AtomicBool = AtomicBool::new(false);
static HITS: AtomicU64 = AtomicU64::new(0);
static WRITE_REFUSED: AtomicBool = AtomicBool::new(false);
/// `PALMLINE_FILE_OVERRIDES_LOG=1`: the paths asked for go to the log.
static LISTING: AtomicBool = AtomicBool::new(false);
static LISTED: Mutex<Option<std::collections::HashSet<Vec<u8>>>> = Mutex::new(None);
/// The most paths listed.
const MOST_LISTED: usize = 4000;
static LINES: AtomicU64 = AtomicU64::new(0);

/// Which layers `PALMLINE_FILE_OVERRIDES` leaves on: (loose, stream).
/// Unset, `1`, `on`, anything else: both; `0`/`off`/`false`: neither;
/// `loose` or `stream`: that one alone.
fn layers(value: Option<&str>) -> (bool, bool) {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("0" | "off" | "false" | "no") => (false, false),
        Some("loose") => (true, false),
        Some("stream") => (false, true),
        _ => (true, true),
    }
}

/// `X:\<rel>` and the end, UTF-16; None when it does not fit FixName's room.
fn wide_target(drive: char, rel: &str) -> Option<Vec<u16>> {
    let wide: Vec<u16> = format!("{drive}:\\{rel}").encode_utf16().chain([0]).collect();
    (wide.len() <= FIX_NAME_ROOM).then_some(wide)
}

/// Looks for override files in the mods folders and, when there are any
/// and the image is the retail build with every checked byte as expected,
/// places the hooks. One line in the log either way.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes; no title thread runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize, size: usize) {
    let (loose_wanted, stream_wanted) = layers(std::env::var("PALMLINE_FILE_OVERRIDES").ok().as_deref());
    if !loose_wanted && !stream_wanted {
        tracing::info!("file overrides: off (PALMLINE_FILE_OVERRIDES=0)");
        return;
    }
    if crate::mods::no_mods() {
        tracing::info!("file overrides: off (PALMLINE_NO_MODS=1)");
        return;
    }
    let folders: Vec<_> = crate::mods::mod_folders().into_iter().map(|f| f.path).collect();
    let index = Index::scan(&folders);
    let loose = if loose_wanted { index.loose().len() } else { 0 };
    let stream = if stream_wanted { index.stream().len() } else { 0 };
    let skipped = index.skipped;
    let summary = format!(
        "{loose} loose file(s) over {} mount(s) [{}], {stream} stream file(s); left out: {} (links {}, bad names {}, too long {}, .rpf {}, duplicates {}, not assets {}, over the limit {})",
        if loose > 0 { index.mounts().len() } else { 0 },
        if loose > 0 { index.mounts().iter().map(|m| format!("{m}:/")).collect::<Vec<_>>().join(" ") } else { String::new() },
        skipped.total(),
        skipped.links,
        skipped.bad_names,
        skipped.too_long,
        skipped.archives,
        skipped.duplicates,
        skipped.not_assets,
        skipped.over_limit,
    );
    // The developer switch that lists the paths the title asks for.
    let listing = loose_wanted && std::env::var("PALMLINE_FILE_OVERRIDES_LOG").is_ok_and(|v| v.trim() == "1");
    if loose == 0 && stream == 0 && !listing {
        tracing::info!(
            "file overrides: none indexed in {} ({summary}); nothing placed",
            folders.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ")
        );
        return;
    }
    if !blake3_hex.eq_ignore_ascii_case(RETAIL_BUILD) {
        tracing::warn!("file overrides: {summary}; not for this game build (1.0.2.1 only), nothing placed");
        return;
    }
    // SAFETY: the caller's image.
    if let Err(why) = unsafe { checks(base, size, loose > 0 || listing, stream > 0) } {
        tracing::warn!("file overrides: {summary}; left out, nothing placed: {why}");
        return;
    }
    // A drive for each mods folder that has files (G: is the title's own
    // package drive, which GetDevice sends to DirectStorage, T: its temp).
    let mut drives = vec![None; folders.len()];
    let used = |fi: usize| {
        (loose > 0 && index.loose().iter().any(|l| l.folder == fi))
            || (stream > 0 && index.stream().iter().any(|s| s.folder == fi))
    };
    for (fi, folder) in folders.iter().enumerate().filter(|(fi, _)| used(*fi)) {
        match palmline_hle::modules::files::mount(folder) {
            Some(letter) if !matches!(letter, 'G' | 'T') => {
                tracing::info!("file overrides: {} is drive {letter}: for the title", folder.display());
                drives[fi] = Some(letter);
            }
            other => tracing::warn!(
                "file overrides: no drive letter for {} ({other:?}); its files are left out",
                folder.display()
            ),
        }
    }
    let targets: Vec<Vec<u16>> = index
        .loose()
        .iter()
        .map(|l| drives[l.folder].and_then(|d| wide_target(d, &l.rel)).unwrap_or_default())
        .collect();
    let stream_paths = index
        .stream()
        .iter()
        .map(|s| drives[s.folder].and_then(|d| CString::new(format!("{d}:\\{}", s.rel)).ok()))
        .collect();
    let logged = index.loose().iter().map(|_| AtomicBool::new(false)).collect();
    BASE.store(base, Release);
    STATE.get_or_init(|| State { base, index, targets, logged, stream_paths });

    let mut placed = Vec::new();
    if loose > 0 || listing {
        LISTING.store(listing, Release);
        // SAFETY: the caller's image, checked.
        match unsafe { place_loose(base, loose > 0) } {
            Ok(()) if loose > 0 => placed.push("loose files (fiDevice::GetDevice, fiDeviceLocal::FixName)"),
            Ok(()) => placed.push("fiDevice::GetDevice, to list the paths asked for (PALMLINE_FILE_OVERRIDES_LOG=1)"),
            Err(why) => tracing::warn!("file overrides: loose files left out: {why}"),
        }
    }
    if stream > 0 {
        // SAFETY: the title's code, checked; the hook has the function's signature.
        match unsafe {
            palmline_loader::detour(
                base + REGISTER,
                &REGISTER_ENTRY[..REGISTER_DISPLACED],
                &[],
                register_streaming_file as *const () as usize,
                &REGISTER_ORIGINAL,
            )
        } {
            Ok(()) => placed.push("stream files (strPackfileManager::RegisterStreamingFile)"),
            Err(why) => tracing::warn!("file overrides: stream files left out: {why}"),
        }
    }
    tracing::info!(
        "file overrides: {summary}; hooked: {}; PALMLINE_FILE_OVERRIDES=0 turns them off",
        if placed.is_empty() { "nothing".to_owned() } else { placed.join(", ") }
    );
}

/// FixName's hook first (alone it changes nothing), then GetDevice's;
/// GetDevice's alone when there are no loose files (only listing).
///
/// # Safety
/// The retail image at `base`, checked; no title thread runs yet.
unsafe fn place_loose(base: usize, files: bool) -> Result<(), String> {
    if files {
        // SAFETY: whole instructions, position independent, no branch into them.
        unsafe {
            palmline_loader::detour(base + FIX_NAME, &FIX_NAME_ENTRY, &[], fix_name as *const () as usize, &FIX_NAME_ORIGINAL)
        }
        .map_err(|e| format!("FixName not hooked: {e}"))?;
    }
    // SAFETY: the jump is never run again; the hook calls the body.
    unsafe { palmline_loader::replace(base + GET_DEVICE, &GET_DEVICE_THUNK, get_device as *const () as usize) }
        .map_err(|e| format!("GetDevice not hooked: {e}"))?;
    LOOSE_ON.store(files, Release);
    Ok(())
}

/// Logs a path the title asks GetDevice for, the first time
/// (`PALMLINE_FILE_OVERRIDES_LOG=1`; at most [`MOST_LISTED`]).
fn list(path: *const c_char, read_only: u32) {
    // SAFETY: the title passes a NUL-terminated path (or null).
    let Some(bytes) = (unsafe { c_bytes(path) }) else {
        return;
    };
    let mut seen = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Default::default);
    if seen.len() < MOST_LISTED && seen.insert(bytes.to_ascii_lowercase()) {
        tracing::info!(
            "file overrides: the title asks for {} ({})",
            String::from_utf8_lossy(bytes),
            if read_only & 0xff != 0 { "to read" } else { "to write" }
        );
    }
}

/// Every address above checked against the instructions of the title that
/// use it, and the entries against their bytes.
///
/// # Safety
/// `size` bytes are mapped and readable at `base`.
unsafe fn checks(base: usize, size: usize, loose: bool, stream: bool) -> Result<(), String> {
    let bytes = |at: usize, len: usize| -> Option<&[u8]> {
        // SAFETY: inside the mapped image (checked against its size).
        (at.checked_add(len)? <= size).then(|| unsafe { std::slice::from_raw_parts((base + at) as *const u8, len) })
    };
    let uses = LOOSE_USES.iter().filter(|_| loose).chain(STREAM_USES.iter().filter(|_| stream));
    for &(at, len, disp, op, want, what) in uses {
        let got = bytes(at, len).filter(|b| b.starts_with(op)).map(|b| {
            let d = i32::from_le_bytes([b[disp], b[disp + 1], b[disp + 2], b[disp + 3]]);
            (at as i64 + len as i64 + i64::from(d)) as usize
        });
        if got != Some(want) {
            return Err(format!("{what} at title+{at:#x} does not reach title+{want:#x} ({got:x?})"));
        }
    }
    let expected = LOOSE_BYTES.iter().filter(|_| loose).chain(STREAM_BYTES.iter().filter(|_| stream));
    for &(at, want, what) in expected {
        if bytes(at, want.len()) != Some(want) {
            return Err(format!("{what} at title+{at:#x} is not as expected"));
        }
    }
    Ok(())
}

/// The title's NUL-terminated string, without the NUL; None when null or
/// longer than any key.
///
/// # Safety
/// `p` is null or a NUL-terminated string.
unsafe fn c_bytes<'a>(p: *const c_char) -> Option<&'a [u8]> {
    if p.is_null() {
        return None;
    }
    let p = p.cast::<u8>();
    // SAFETY: the caller's string, read up to its NUL or MAX_KEY + 1 bytes.
    let len = (0..=MAX_KEY).find(|&i| unsafe { *p.add(i) } == 0)?;
    // SAFETY: `len` bytes before the NUL.
    Some(unsafe { std::slice::from_raw_parts(p, len) })
}

/// The loose file for the title's `path`, if any.
fn loose_for(path: *const c_char) -> Option<(&'static State, usize)> {
    let state = STATE.get()?;
    // SAFETY: the title passes a NUL-terminated path (or null).
    let bytes = unsafe { c_bytes(path) }?;
    let file = state.index.lookup(bytes)?;
    (!state.targets[file.id].is_empty()).then_some((state, file.id))
}

/// Whether the local device and its vtable are the title's, made.
fn local_device_ready(base: usize) -> bool {
    // SAFETY: the image's data, mapped for the run (checked at install).
    unsafe {
        *((base + LOCAL_DEVICE) as *const usize) == base + LOCAL_VTABLE
            && *((base + LOCAL_VTABLE + 8) as *const usize) == base + LOCAL_OPEN_EX
    }
}

/// `rage::fiDevice::GetDevice(path, read_only)` in place of the title's.
extern "system" fn get_device(path: *const c_char, read_only: u32) -> usize {
    if LISTING.load(Relaxed) {
        list(path, read_only);
    }
    if read_only & 0xff != 0
        && LOOSE_ON.load(Acquire)
        && let Some((state, id)) = loose_for(path)
        && local_device_ready(state.base)
    {
        HITS.fetch_add(1, Relaxed);
        if !state.logged[id].swap(true, Relaxed) && LINES.fetch_add(1, Relaxed) < u64::from(MOST_LINES) {
            let file = &state.index.loose()[id];
            tracing::info!(
                "file overrides: {} read from {}",
                file.key,
                state.index.folders()[file.folder].join(&file.rel).display()
            );
        }
        return state.base + LOCAL_DEVICE;
    }
    let base = BASE.load(Acquire);
    type Body = extern "system" fn(*const c_char, u32) -> usize;
    // SAFETY: the title's body, which the replaced jump went to, with its signature.
    let body: Body = unsafe { std::mem::transmute::<usize, Body>(base + GET_DEVICE_BODY) };
    let device = body(path, read_only);
    // A path that has a loose file, asked for writing: the title's own
    // device for it, but never the local one, whose FixName would send the
    // write into the mods folder. No device: the title's write fails as it
    // does for a read-only mount.
    if device == base + LOCAL_DEVICE && read_only & 0xff == 0 && LOOSE_ON.load(Acquire) && loose_for(path).is_some() {
        if !WRITE_REFUSED.swap(true, Relaxed) {
            // SAFETY: the title passes a NUL-terminated path.
            let shown = unsafe { c_bytes(path) }.map(String::from_utf8_lossy).unwrap_or_default();
            tracing::warn!("file overrides: the title asked to write {shown}, which a mods file replaces; refused (said once)");
        }
        return 0;
    }
    device
}

/// `fiDeviceLocal::FixName(out, path)` with the mods file's path for a
/// path the index has.
extern "system" fn fix_name(out: *mut u16, path: *const c_char) -> *mut u16 {
    if !out.is_null()
        && let Some((state, id)) = loose_for(path)
    {
        let target = &state.targets[id];
        // SAFETY: the caller's buffer of FIX_NAME_ROOM WCHARs; the target
        // fits it with its end (`wide_target`).
        unsafe { std::ptr::copy_nonoverlapping(target.as_ptr(), out, target.len()) };
        return out;
    }
    type FixName = extern "system" fn(*mut u16, *const c_char) -> *mut u16;
    // SAFETY: the detour's copy of the title's function, same signature.
    let original: FixName = unsafe { std::mem::transmute::<usize, FixName>(FIX_NAME_ORIGINAL.load(Acquire)) };
    original(out, path)
}

/// A stream file the streamer took: its handle and the hashes it read.
#[derive(Clone, Copy)]
struct Bound {
    file: usize,
    raw: u32,
    hash64: u64,
}

/// The bound stream files by (type, hash32), and which types there are.
struct Table {
    by_key: std::collections::HashMap<(u32, u32), Bound>,
    types: [u64; 4],
}

impl Table {
    fn has_type(&self, t: u32) -> bool {
        t < 256 && self.types[(t / 64) as usize] >> (t % 64) & 1 != 0
    }
}

const BIND_IDLE: u8 = 0;
const BIND_BUSY: u8 = 1;
const BIND_DONE: u8 = 2;
static BIND: AtomicU8 = AtomicU8::new(BIND_IDLE);
static TABLE: OnceLock<Table> = OnceLock::new();
/// Registrations before the streamer existed (not looked at).
static EARLY: AtomicU64 = AtomicU64::new(0);
static REPLACED: AtomicU64 = AtomicU64::new(0);
/// Stream files already named in the log as replacing.
static REPLACED_SEEN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

type CollectionCall = extern "system" fn(usize, u32) -> u32;
type CollectionCall64 = extern "system" fn(usize, u32) -> u64;

/// The method at `offset` of the vtable of the object at `this`.
///
/// # Safety
/// `this` is a live object of the title with a vtable that long.
unsafe fn method(this: usize, offset: usize) -> usize {
    // SAFETY: the caller's object.
    unsafe { *((*(this as *const usize) + offset) as *const usize) }
}

/// The streamer, when the title has made it and it is the one taken to be.
fn streamer(base: usize) -> Option<usize> {
    // SAFETY: the image's data, mapped for the run (checked at install).
    let raw = unsafe { *((base + RAW_STREAMER) as *const usize) };
    // SAFETY: the title's object, its vtable compared before any entry is read.
    (raw != 0
        && unsafe { *(raw as *const usize) } == base + RAW_VTABLE
        && RAW_METHODS.iter().all(|&(off, rva)| unsafe { method(raw, off) } == base + rva))
    .then_some(raw)
}

/// The table, binding the stream files on the first call that finds the
/// streamer made. None while it is not (or another call binds).
fn table(state: &State) -> Option<&'static Table> {
    if BIND.load(Acquire) == BIND_DONE {
        return TABLE.get();
    }
    if BIND.compare_exchange(BIND_IDLE, BIND_BUSY, AcqRel, Acquire).is_err() {
        return None;
    }
    let Some(raw) = streamer(state.base) else {
        EARLY.fetch_add(1, Relaxed);
        BIND.store(BIND_IDLE, Release);
        return None;
    };
    let table = TABLE.get_or_init(|| bind(state, raw));
    BIND.store(BIND_DONE, Release);
    Some(table)
}

/// Hands every stream file to the streamer and reads back what it makes of it.
fn bind(state: &State, raw: usize) -> Table {
    type EntryIndex = extern "system" fn(usize, *const c_char) -> u32;
    // SAFETY: the streamer's methods, compared in `streamer`.
    let (entry_index, type_id, hash32, hash64) = unsafe {
        (
            std::mem::transmute::<usize, EntryIndex>(method(raw, ENTRY_INDEX)),
            std::mem::transmute::<usize, CollectionCall>(method(raw, TYPE_ID)),
            std::mem::transmute::<usize, CollectionCall>(method(raw, HASH32)),
            std::mem::transmute::<usize, CollectionCall64>(method(raw, HASH64)),
        )
    };
    let mut table = Table { by_key: Default::default(), types: [0; 4] };
    let mut failed = 0;
    for (file, path) in state.stream_paths.iter().enumerate() {
        let rel = &state.index.stream()[file].rel;
        let Some(path) = path else {
            failed += 1;
            continue;
        };
        let entry = entry_index(raw, path.as_ptr()) & 0xffff;
        if entry == NO_ENTRY {
            failed += 1;
            tracing::warn!("file overrides: the streamer did not take {rel}");
            continue;
        }
        let t = type_id(raw, entry);
        if t >= NO_TYPE {
            failed += 1;
            tracing::warn!("file overrides: {rel} is no streamed type the game knows");
            continue;
        }
        let key = (t, hash32(raw, entry));
        let bound = Bound { file, raw: entry, hash64: hash64(raw, entry) };
        if table.by_key.insert(key, bound).is_some() {
            tracing::warn!("file overrides: {rel} has the name hash of another stream file; the later one is used");
        }
        table.types[(t / 64) as usize] |= 1 << (t % 64);
    }
    tracing::info!(
        "file overrides: {} of {} stream file(s) given to the game's streamer ({failed} not); {} archive entries registered before the streamer existed were not looked at",
        table.by_key.len(),
        state.stream_paths.len(),
        EARLY.load(Relaxed)
    );
    table
}

/// The loose file's streamer handle for an archive entry it replaces.
fn replacement(state: &State, handle: u32) -> Option<u32> {
    if handle >> 16 == 0 {
        return None;
    }
    let table = table(state)?;
    // SAFETY: the image's data; the registry and collections are the
    // title's, called as RegisterStreamingFile itself calls them.
    unsafe {
        let registry = *((state.base + COLLECTIONS) as *const usize);
        if registry == 0 {
            return None;
        }
        type GetCollection = extern "system" fn(usize, u32) -> usize;
        let get = std::mem::transmute::<usize, GetCollection>(state.base + GET_COLLECTION);
        let collection = get(registry, handle);
        if collection == 0 {
            return None;
        }
        let t = std::mem::transmute::<usize, CollectionCall>(method(collection, TYPE_ID))(collection, handle);
        if !table.has_type(t) {
            return None;
        }
        let h32 = std::mem::transmute::<usize, CollectionCall>(method(collection, HASH32))(collection, handle);
        let bound = table.by_key.get(&(t, h32))?;
        let h64 = std::mem::transmute::<usize, CollectionCall64>(method(collection, HASH64))(collection, handle);
        if bound.hash64 != 0 && h64 != 0 && bound.hash64 != h64 {
            return None;
        }
        REPLACED.fetch_add(1, Relaxed);
        let mut seen = REPLACED_SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.contains(&bound.file) && seen.len() < MOST_LINES as usize {
            seen.push(bound.file);
            let file = &state.index.stream()[bound.file];
            tracing::info!(
                "file overrides: {} replaces the archive's {} (entry {handle:#x}, type {t})",
                state.index.folders()[file.folder].join(&file.rel).display(),
                file.name
            );
        }
        Some(bound.raw)
    }
}

/// `strPackfileManager::RegisterStreamingFile(out, handle)`, an archive
/// entry with a stream file of its name given the file's handle.
extern "system" fn register_streaming_file(out: *mut u32, handle: u32) -> *mut u32 {
    let handle = STATE.get().and_then(|s| replacement(s, handle)).unwrap_or(handle);
    type Register = extern "system" fn(*mut u32, u32) -> *mut u32;
    // SAFETY: the detour's copy of the title's function, same signature.
    let original: Register = unsafe { std::mem::transmute::<usize, Register>(REGISTER_ORIGINAL.load(Acquire)) };
    original(out, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_picks_the_layers() {
        assert_eq!(layers(None), (true, true));
        assert_eq!(layers(Some("1")), (true, true));
        assert_eq!(layers(Some("")), (true, true));
        assert_eq!(layers(Some("0")), (false, false));
        assert_eq!(layers(Some(" OFF ")), (false, false));
        assert_eq!(layers(Some("loose")), (true, false));
        assert_eq!(layers(Some("Stream")), (false, true));
    }

    #[test]
    fn targets_fit_the_title_s_buffer() {
        let t = wide_target('Y', "common\\data\\handling.meta").unwrap();
        assert_eq!(String::from_utf16(&t[..t.len() - 1]).unwrap(), "Y:\\common\\data\\handling.meta");
        assert_eq!(t.last(), Some(&0));
        let longest = "a".repeat(palmline_modhost::overrides::MAX_PATH_UNITS);
        assert!(wide_target('Y', &longest).is_some_and(|t| t.len() <= FIX_NAME_ROOM));
        assert!(wide_target('Y', &"a".repeat(FIX_NAME_ROOM)).is_none());
    }

    #[test]
    fn the_checked_tables_are_well_formed() {
        for (at, len, disp, op, _, what) in LOOSE_USES.iter().chain(STREAM_USES.iter()) {
            assert!(disp + 4 == *len && op.len() == *disp, "{what} at {at:#x}");
        }
        assert_eq!(&REGISTER_ENTRY[..REGISTER_DISPLACED], &[0x41, 0x57, 0x41, 0x56, 0x41, 0x55]);
        let mut t = Table { by_key: Default::default(), types: [0; 4] };
        t.types[1] |= 1 << 3;
        assert!(t.has_type(67) && !t.has_type(3) && !t.has_type(NO_TYPE + 1000));
    }
}
