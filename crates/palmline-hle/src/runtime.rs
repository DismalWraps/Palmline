//! Process-wide state the implementations need.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

static MAIN_IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);

/// Records where the title's main image is mapped. The title expects
/// `GetModuleHandle(NULL)` and friends to return this, not our own exe.
pub fn set_main_image(base: usize) {
    MAIN_IMAGE_BASE.store(base, Ordering::Release);
}

pub fn main_image() -> Option<usize> {
    match MAIN_IMAGE_BASE.load(Ordering::Acquire) {
        0 => None,
        base => Some(base),
    }
}

/// The `SizeOfImage` of the image mapped at `base`.
pub(crate) fn image_size(base: usize) -> usize {
    // SAFETY: a mapped image keeps its headers: `e_lfanew` at 0x3c, and the
    // 64-bit optional header's `SizeOfImage` at NT headers + 0x50.
    unsafe {
        let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
        ((nt + 0x50) as *const u32).read_unaligned() as usize
    }
}

/// Original file of each title image we mapped, by base address.
static IMAGE_PATHS: Mutex<Vec<(usize, PathBuf)>> = Mutex::new(Vec::new());

/// Records the file a title image was mapped from: the title asks for its
/// own path (`GetModuleFileName`) to find its data, and must not get our
/// cache copy.
pub fn set_image_path(base: usize, path: &Path) {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut paths = IMAGE_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    paths.retain(|(b, _)| *b != base);
    paths.push((base, path));
}

/// Forgets a title image that was unmapped again.
pub fn forget_image(base: usize) {
    let mut paths = IMAGE_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    paths.retain(|(b, _)| *b != base);
}

pub fn image_path(base: usize) -> Option<PathBuf> {
    let paths = IMAGE_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    paths
        .iter()
        .find(|(b, _)| *b == base)
        .map(|(_, p)| p.clone())
}

/// The title image whose original file is called `file` (any case).
pub fn image_named(file: &str) -> Option<usize> {
    let paths = IMAGE_PATHS.lock().unwrap_or_else(|e| e.into_inner());
    paths
        .iter()
        .find(|(_, p)| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(file)))
        .map(|(b, _)| *b)
}

/// Maps a title DLL the title loads itself (`LoadLibrary`) and returns its
/// base; `Ok(None)` if `file` is not one of the title's DLLs.
pub type TitleDllLoader = Box<dyn Fn(&str) -> Result<Option<usize>, String> + Send + Sync>;

static TITLE_DLL_LOADER: std::sync::OnceLock<TitleDllLoader> = std::sync::OnceLock::new();

/// Set once, by whoever mapped the title (it knows the folders and the
/// resolver); later calls are ignored.
pub fn set_title_dll_loader(loader: TitleDllLoader) {
    let _ = TITLE_DLL_LOADER.set(loader);
}

pub fn load_title_dll(file: &str) -> Result<Option<usize>, String> {
    TITLE_DLL_LOADER.get().map_or(Ok(None), |load| load(file))
}

/// What the title's manifest (`MicrosoftGame.config` beside its executable)
/// says about it, and where its persistent local storage lives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Title {
    pub id: u32,
    /// The store's product id (empty if the manifest has none).
    pub store_id: String,
    /// Persistent local storage: our folder for it and the title's quota.
    /// Game saves live beside it ([`Title::saves`]).
    pub storage: PathBuf,
    pub storage_bytes: u64,
}

impl Title {
    /// Id, store id and storage quota from the manifest (zero or empty
    /// where it has none); the storage folder is left for the caller.
    pub fn from_manifest(text: &str) -> Title {
        let elements = elements(text);
        let get = |path: &str| {
            elements
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, text)| text.as_str())
        };
        // The manifest may spell the id with a `0x` prefix or with spaces
        // inside it (`0x0000 1234`); both used to fail the parse and the
        // title silently became id 0.
        let id = get("Game/TitleId").and_then(|v| {
            let digits: String = v.chars().filter(|c| !c.is_whitespace()).collect();
            let digits = digits
                .strip_prefix("0x")
                .or_else(|| digits.strip_prefix("0X"))
                .unwrap_or(&digits);
            u32::from_str_radix(digits, 16).ok()
        });
        let storage_mb = get("Game/PersistentLocalStorage/SizeMB").and_then(|v| v.parse().ok());
        Title {
            id: id.unwrap_or(0),
            store_id: get("Game/StoreId").unwrap_or_default().to_owned(),
            storage: PathBuf::new(),
            // Saturating: `SizeMB * 1 MiB` wraps in u64 once SizeMB >= 2^44
            // (for example 2^44 wraps to 0). Clamp overflowing manifests to
            // the largest MiB-aligned value below u64::MAX.
            storage_bytes: storage_mb
                .unwrap_or(0_u64)
                .checked_mul(1_u64 << 20)
                .unwrap_or(u64::MAX & !((1_u64 << 20) - 1)),
        }
    }

    /// Where game saves live: next to persistent local storage, under the
    /// data directory, never the cache.
    pub fn saves(&self) -> PathBuf {
        self.storage.with_file_name("saves")
    }

    /// The title's achievements as Palmline keeps them
    /// (`modules::achievements`): beside the saves, so a save profile has its
    /// own.
    pub fn achievements_file(&self) -> PathBuf {
        self.storage.with_file_name("achievements.txt")
    }

    /// The layer's settings file for the title (`crate::settings`): beside
    /// the saves.
    pub fn settings_file(&self) -> PathBuf {
        self.storage.with_file_name("settings.ini")
    }
}

#[cfg(test)]
mod title_id_tests {
    use super::*;

    /// A `TitleId` spelled with a `0x` prefix (or with spaces inside it) is
    /// still the id it names, not 0.
    #[test]
    fn a_prefixed_or_spaced_title_id_is_the_id_it_names() {
        let prefixed = Title::from_manifest("<Game><TitleId>0x00001234</TitleId></Game>");
        assert_eq!(prefixed.id, 0x1234);
        assert_eq!(format!("{:08X}", prefixed.id), "00001234");

        let spaced = Title::from_manifest("<Game><TitleId>0x0000 1234</TitleId></Game>");
        assert_eq!(spaced.id, 0x1234);

        let upper = Title::from_manifest("<Game><TitleId>0X00001234</TitleId></Game>");
        assert_eq!(upper.id, 0x1234);

        // A well-formed manifest is unchanged.
        let plain = Title::from_manifest("<Game><TitleId>00001234</TitleId></Game>");
        assert_eq!(plain.id, 0x1234);

        // A body that is not hex at all still leaves the id 0.
        let junk = Title::from_manifest("<Game><TitleId>not hex</TitleId></Game>");
        assert_eq!(junk.id, 0);
    }
}

/// Each element of an XML text as its path from the root (`Game/TitleId`)
/// and its trimmed text up to the first child, the predefined entities
/// decoded; comments, CDATA sections, declarations and attributes are
/// skipped.
fn elements(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut path: Vec<&str> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        rest = &rest[open..];
        let end = if rest.starts_with("<!--") {
            rest.find("-->").map(|e| e + 3)
        } else if rest.starts_with("<![CDATA[") {
            rest.find("]]>").map(|e| e + 3)
        } else {
            rest.find('>').map(|e| e + 1)
        };
        let Some(end) = end else { break };
        let tag = &rest[1..end - 1];
        rest = &rest[end..];
        if tag.starts_with(['!', '?']) {
            continue;
        }
        if let Some(name) = tag.strip_prefix('/') {
            if let Some(at) = path.iter().rposition(|n| *n == name.trim()) {
                path.truncate(at);
            }
            continue;
        }
        let closed = tag.ends_with('/');
        let name = tag
            .trim_end_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");
        path.push(name);
        let body = rest[..rest.find('<').unwrap_or(rest.len())].trim();
        let body = [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&amp;", "&")]
            .iter()
            .fold(body.to_owned(), |b, (entity, c)| b.replace(entity, c));
        out.push((path.join("/"), body));
        if closed {
            path.pop();
        }
    }
    out
}

static TITLE: Mutex<Option<Title>> = Mutex::new(None);

pub fn set_title(title: Title) {
    *TITLE.lock().unwrap_or_else(|e| e.into_inner()) = Some(title);
}

/// The running title; the default (id 0, no storage) until set.
pub fn title() -> Title {
    TITLE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Gives the process the console's millisecond timers and its full
/// execution speed. Titles pace themselves with short waits (the title's
/// audio mixer sleeps about 4 ms per 5.3 ms block) and cannot tune the timer
/// on the console; a desktop process waits in 15.6 ms ticks unless it asks
/// for finer ones, and Windows 11 drops that request while the window is
/// hidden unless the process opts out. Windows 11 likewise runs a process
/// whose window is in the background (Alt-Tab, another window over it) at
/// low clocks or on efficiency cores (EcoQoS), which made a first start's
/// pipeline compilation crawl while the player waited in a browser; the
/// process opts out of that too (VODKA aa9281b). Each opt-out is asked on
/// its own, so a Windows that knows one but not the other still takes it;
/// one it does not know (Windows 10 before 1709, Wine) refuses it and
/// nothing changes. Process-wide, for the whole run.
pub fn use_console_timers() {
    use windows_sys::Win32::Media::timeBeginPeriod;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
        SetProcessInformation,
    };
    for flag in [PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION] {
        let keep = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: flag,
            StateMask: 0,
        };
        // SAFETY: plain process settings; `keep` outlives the call.
        unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw const keep).cast(),
                size_of_val(&keep) as u32,
            );
        }
    }
    // SAFETY: the process's timer resolution, for the whole run.
    unsafe {
        timeBeginPeriod(1);
    }
}

/// The soft working-set range `(least, most)` in bytes that
/// [`prioritize_ram`] asks for on a PC with `total` bytes of RAM, `avail`
/// of them free now: at least 4 GiB of the free RAM left to Windows, the
/// desktop and the driver; the floor at most half the RAM and 12 GiB.
/// `None` with less than 5 GiB free.
fn working_set_target(total: u64, avail: u64) -> Option<(usize, usize)> {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * MIB;
    const ALIGN: u64 = 64 * MIB;
    const LEFT_TO_WINDOWS: u64 = 4 * GIB;
    const MOST_FLOOR: u64 = 12 * GIB;
    const MOST_CEILING: u64 = 24 * GIB;
    let headroom = avail.saturating_sub(LEFT_TO_WINDOWS);
    if headroom < GIB {
        return None;
    }
    let least = (headroom.min(total / 2).min(MOST_FLOOR) & !(ALIGN - 1)).max(GIB);
    let ceiling = total.saturating_sub(2 * GIB).min(MOST_CEILING);
    let most = avail
        .saturating_sub(2 * GIB)
        .max(least.saturating_add(2 * GIB))
        .min(ceiling)
        .max(least.saturating_add(ALIGN));
    let most = (most & !(ALIGN - 1)).max(least.saturating_add(ALIGN));
    Some((usize::try_from(least).ok()?, usize::try_from(most).ok()?))
}

/// `PALMLINE_RAM_PRIORITY=1` (off by default, an A/B for a measuring run):
/// asks Windows to trim the game's cold pages (textures not drawn lately,
/// shadow buffers, caches) to the page file less, on PCs that page during
/// long sessions. Only soft hints that need no rights: the process's memory
/// priority set to normal, and a soft working-set floor
/// ([`working_set_target`], `SetProcessWorkingSetSizeEx` with no flags,
/// halved until Windows takes it). Nothing is locked in RAM; a large floor
/// can still leave less to other programs, hence off by default.
pub fn prioritize_ram() {
    use windows_sys::Win32::System::Memory::{GetProcessWorkingSetSizeEx, SetProcessWorkingSetSizeEx};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, MEMORY_PRIORITY_INFORMATION, MEMORY_PRIORITY_NORMAL, ProcessMemoryPriority,
        SetProcessInformation,
    };
    if !palmline_core::switch::on("PALMLINE_RAM_PRIORITY") {
        return;
    }
    // SAFETY: the pseudo handle of this process.
    let process = unsafe { GetCurrentProcess() };
    let priority = MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY_NORMAL };
    // SAFETY: a plain process setting; `priority` outlives the call.
    let priority_set = unsafe {
        SetProcessInformation(process, ProcessMemoryPriority, (&raw const priority).cast(), size_of_val(&priority) as u32)
    } != 0;
    // SAFETY: a zeroed plain structure with its length set.
    let mut memory: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    memory.dwLength = size_of_val(&memory) as u32;
    // SAFETY: as above.
    if unsafe { GlobalMemoryStatusEx(&mut memory) } == 0 {
        tracing::info!(priority_set, "RAM priority (PALMLINE_RAM_PRIORITY): memory priority normal; RAM size not known, no floor");
        return;
    }
    let (total_mib, free_mib) = (memory.ullTotalPhys >> 20, memory.ullAvailPhys >> 20);
    let Some((least, most)) = working_set_target(memory.ullTotalPhys, memory.ullAvailPhys) else {
        tracing::info!(
            priority_set,
            total_mib,
            free_mib,
            "RAM priority (PALMLINE_RAM_PRIORITY): memory priority normal; under 5 GiB free, no floor"
        );
        return;
    };
    // Halved while Windows refuses it (a quota smaller than asked).
    const SMALLEST: usize = 256 << 20;
    let mut floor = least;
    let mut taken = false;
    while floor >= SMALLEST {
        // SAFETY: soft bounds (no flags) of this process's working set.
        if unsafe { SetProcessWorkingSetSizeEx(process, floor, most.max(floor + SMALLEST), 0) } != 0 {
            taken = true;
            break;
        }
        floor /= 2;
    }
    let (mut now_least, mut now_most, mut flags) = (0usize, 0usize, 0u32);
    // SAFETY: plain out values for this process.
    unsafe { GetProcessWorkingSetSizeEx(process, &mut now_least, &mut now_most, &mut flags) };
    tracing::info!(
        priority_set,
        floor_taken = taken,
        floor_mib = now_least >> 20,
        most_mib = now_most >> 20,
        total_mib,
        free_mib,
        "RAM priority (PALMLINE_RAM_PRIORITY): memory priority normal, soft working-set floor"
    );
}

#[cfg(test)]
mod ram_priority_tests {
    use super::working_set_target;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn the_floor_leaves_windows_its_share() {
        // 32 GB with 24 free: the floor at its 12 GiB cap, the ceiling 22 GiB.
        let (least, most) = working_set_target(32 * GIB, 24 * GIB).unwrap();
        assert_eq!((least as u64, most as u64), (12 * GIB, 22 * GIB));
        // 16 GB with 10 free: 6 GiB, 8 GiB.
        let (least, most) = working_set_target(16 * GIB, 10 * GIB).unwrap();
        assert_eq!((least as u64, most as u64), (6 * GIB, 8 * GIB));
        // Under 5 GiB free: no floor.
        assert!(working_set_target(16 * GIB, 4 * GIB).is_none());
        assert!(working_set_target(8 * GIB, 4 * GIB + 512 * 1024 * 1024).is_none());
        // Every case: the floor below the ceiling, 4 GiB of the free RAM left.
        for total in [8, 12, 16, 24, 32, 64, 128] {
            for free in 5..total {
                let (least, most) = working_set_target(total * GIB, free * GIB).unwrap();
                assert!((least as u64) < most as u64, "{total} {free}");
                assert!(least as u64 + 4 * GIB <= free * GIB, "{total} {free}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_manifest_storage_mb_sane_values_unchanged() {
        let manifest = "<Game><PersistentLocalStorage><SizeMB>2048</SizeMB></PersistentLocalStorage></Game>";
        let title = Title::from_manifest(manifest);
        assert_eq!(title.storage_bytes, 2048 * (1_u64 << 20));

        let empty = "<Game></Game>";
        assert_eq!(Title::from_manifest(empty).storage_bytes, 0);
    }

    #[test]
    fn from_manifest_storage_mb_overflow_saturates() {
        const MAX_ALIGNED: u64 = 18_446_744_073_708_503_040; // 0xfffffffffff00000

        // Highest non-overflowing value: (1 << 44) - 1.
        let at_limit =
            "<Game><PersistentLocalStorage><SizeMB>17592186044415</SizeMB></PersistentLocalStorage></Game>";
        assert_eq!(Title::from_manifest(at_limit).storage_bytes, MAX_ALIGNED);

        // First overflowing value: 1 << 44 (wrapping `<< 20` produced 0).
        let first_overflow =
            "<Game><PersistentLocalStorage><SizeMB>17592186044416</SizeMB></PersistentLocalStorage></Game>";
        assert_eq!(
            Title::from_manifest(first_overflow).storage_bytes,
            MAX_ALIGNED
        );

        // Value above the boundary: (1 << 44) + 1 (wrapping `<< 20` produced 1 MiB).
        let above_overflow =
            "<Game><PersistentLocalStorage><SizeMB>17592186044417</SizeMB></PersistentLocalStorage></Game>";
        assert_eq!(
            Title::from_manifest(above_overflow).storage_bytes,
            MAX_ALIGNED
        );

        // u64::MAX also saturates to the largest MiB-aligned value.
        let max_u64 =
            "<Game><PersistentLocalStorage><SizeMB>18446744073709551615</SizeMB></PersistentLocalStorage></Game>";
        assert_eq!(Title::from_manifest(max_u64).storage_bytes, MAX_ALIGNED);
    }
}
