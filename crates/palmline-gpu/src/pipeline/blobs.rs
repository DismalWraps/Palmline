//! Compiled host pipelines kept on disk, one cached blob each.
//!
//! Each host pipeline's own cache, `GetCachedBlob`, is kept in a file of
//! its own, named by a hash of all that its host description holds
//! ([`name`]: kind, root signature, the translated shaders' code, which
//! changes when a translation does, and the graphics state), and handed
//! back at creation as `D3D12_CACHED_PIPELINE_STATE`. A pipeline is
//! written once, when it is made, and nothing written is written again.
//!
//! The host's pipeline library, which this replaced, is written whole at
//! every save: 5.35 GB with the pipelines of earlier translations in it,
//! over 79 s under Proton, and a run that ended before a save did lost all
//! it had compiled (two runs compiled the same 2,500 one after
//! the other).
//!
//! - An entry's name is split into its first two hex digits and the rest.
//!   Native Windows uses a directory for the adapter, driver and PIX mode,
//!   or keeps blobs in process if that identity is unavailable.
//!   Each file has a header of ours (a tag, the blob's length and a hash
//!   of it), then the host's blob. A file that is short, of another tag or
//!   whose hash does not match is counted as damaged and taken as absent.
//! - Entries are written once, by one writer thread below normal priority
//!   fed by a channel, to a temporary name and renamed when complete: a
//!   file under an entry's name is always whole. The one lock shared with
//!   creation is the map of blobs still queued, held for a lookup, an
//!   insert or a removal and never over a disk call. What the queue holds
//!   when the process is killed is lost and compiled again by the next run.
//! - The host refuses a blob of another adapter, driver or vkd3d-proton
//!   build (`D3D12_ERROR_ADAPTER_NOT_FOUND`, `D3D12_ERROR_DRIVER_VERSION_MISMATCH`,
//!   also for a blob it finds damaged) or of another description
//!   (`E_INVALIDARG`): vkd3d-proton's `d3d12_cached_pipeline_state_validate`.
//!   The pipeline is then created without it, the code counted, and the
//!   entry replaced.
//!   Under vkd3d-proton each such host has a folder of its own
//!   ([`vkd3d_host`]), so only a blob it finds damaged is refused there.
//! - Under vkd3d-proton a pipeline made without a library has a
//!   `VkPipelineCache` of its own, and its blob holds that cache's data and
//!   the pipeline's SPIR-V, while vkd3d-proton keeps no cache of its own
//!   ([`prepare_host`]); with its own cache a blob holds no driver data.
//! - The list of the title's creations (`created`) is appended to by the
//!   writer (at most every 20 s, from the sweep), and at the end.
//! - Since the background build the entries are packed into a few large
//!   files appended to ([`pack`]); the entry files above are still read
//!   where no pack has the name, and what is read from them is packed.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_OUTOFMEMORY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
};
use windows::core::{Error, HRESULT};

/// The saturating decimal parser shared with the other numeric env
/// readers.
use palmline_core::config::parse_saturating_u128;

#[path = "blobs/backlog.rs"]
mod backlog;
#[path = "blobs/faults.rs"]
mod faults;
pub(crate) use faults::{DriverFault, key_while};
#[cfg(test)]
#[path = "blobs/hardware_test.rs"]
mod hardware_test;
#[path = "blobs/pack.rs"]
mod pack;
#[cfg(test)]
#[path = "blobs/tests.rs"]
mod tests;

/// The cache's folder for pipelines: driver blob directories under it, the
/// lists of the title's creations (`super::created`) beside them.
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keeps compiled pipelines and the lists of the title's creations in
/// `dir` from now on.
pub fn use_pipeline_cache(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// The folder they are kept in, if any.
pub(crate) fn dir() -> Option<&'static PathBuf> {
    DIR.get()
}

/// The folder this host's entries are kept in; `None` if blobs are not
/// kept on disk (no cache folder, `PALMLINE_PIPELINE_BLOBS=0`, or the
/// adapter's identity unknown). Asked once the host device is made.
pub(crate) fn entries_folder() -> Option<&'static Path> {
    store()?.entries.as_deref()
}

/// The persistent properties of the device used to create native blobs.
#[derive(Clone, Copy)]
pub(crate) struct WindowsIdentity {
    pub(crate) adapter: [u8; 32],
    pub(crate) driver: u64,
    pub(crate) pix: bool,
    /// The Direct3D 12 runtime the process loaded (`super::manifest::d3d12_runtime_key`): 0 for
    /// the Agility SDK runtime the package ships, whose entries keep the folder they had before
    /// this key. A cached blob of one runtime is refused by another (E_INVALIDARG) and its entry
    /// then written over with the other's, so two runtimes on one folder compile each other's
    /// pipelines anew at every start.
    pub(crate) runtime: u64,
}

static WINDOWS_IDENTITY: OnceLock<Option<WindowsIdentity>> = OnceLock::new();

/// Called once the native device and its capture mode have been selected; the runtime's key
/// ([`WindowsIdentity::runtime`]) is read here, when Direct3D 12 is loaded.
pub(crate) fn set_windows_identity(identity: Option<WindowsIdentity>) {
    let runtime = super::manifest::d3d12_runtime_key();
    let _ = WINDOWS_IDENTITY.set(identity.map(|identity| WindowsIdentity { runtime, ..identity }));
}

enum Scope<'a> {
    NativeWindows(Option<WindowsIdentity>),
    Wine { pix: bool, vkd3d: Option<&'a str> },
}

type Pending = Mutex<HashMap<String, Arc<[u8]>>>;

struct Store {
    entries: Option<PathBuf>,
    /// Entries awaiting the writer, or retained for this process when the
    /// native device's identity could not be established.
    pending: Arc<Pending>,
    /// The names of the pipelines being created now ([`Store::board`]), and
    /// the signal that one of them is done.
    flying: Mutex<HashSet<String>>,
    landed: Condvar,
    /// What `pending` retains for this process, with no `entries`
    /// ([`retain`]): untouched while there is a writer. Always locked after
    /// `pending`.
    retained: Mutex<Retained>,
    /// The most bytes `retained` holds ([`retain`]): [`retained_cap_now`]
    /// for the run's store, given outright by tests so that none of them
    /// depends on `PALMLINE_PIPELINE_BLOBS_MEMORY_MB` in the environment.
    retained_cap: u64,
    /// The packs in `entries` ([`pack`]), unless switched off
    /// ([`packs_on`]).
    packs: Option<pack::Packs>,
}

/// A pipeline being created under its name ([`Store::board`]): the name
/// is free again when it is dropped.
struct Flight<'a> {
    store: &'a Store,
    name: &'a str,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.store.flying.lock().unwrap_or_else(|e| e.into_inner()).remove(self.name);
        self.store.landed.notify_all();
    }
}

/// The blobs retained in process with no folder for them ([`retain`]):
/// their names oldest first with their sizes, and the sum of those.
#[derive(Default)]
struct Retained {
    order: VecDeque<(String, usize)>,
    bytes: u64,
}

/// What [`retain`] holds at most when `PALMLINE_PIPELINE_BLOBS_MEMORY_MB` is not set.
const RETAINED_MB_DEFAULT: u64 = 1024;

/// What the blobs retained in process may take, in bytes
/// (`PALMLINE_PIPELINE_BLOBS_MEMORY_MB`, [`RETAINED_MB_DEFAULT`] if unset or
/// not a number; 0 retains none). Unbounded, a run of 94,000 pipelines
/// kept 4.9 GB of blobs it would mostly never read again.
///
/// No upper bound is documented for an explicit value, and the
/// `saturating_mul` this already had makes an enormous one saturate to
/// `u64::MAX` bytes -- effectively unbounded, which the explicit value
/// asked for. Parsed as `u128` and capped there, so such a value past
/// `u64` megabytes saturates the same way instead of reading as the
/// default.
fn retained_cap(value: Option<&str>) -> u64 {
    let mb = value
        .and_then(parse_saturating_u128)
        .unwrap_or(u128::from(RETAINED_MB_DEFAULT));
    mb.saturating_mul(1 << 20).min(u128::from(u64::MAX)) as u64
}



fn retained_cap_now() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| retained_cap(std::env::var("PALMLINE_PIPELINE_BLOBS_MEMORY_MB").ok().as_deref()))
}

/// Retains `blob` under `name` in `map` for this process, the oldest
/// evicted first to keep at most `cap` bytes of blobs; one already under
/// `name` (a refused blob replaced) leaves first, so each name is counted
/// once. A blob larger than `cap` is not retained (and with `cap` 0 none
/// is): it is made again when asked for.
fn retain(map: &mut HashMap<String, Arc<[u8]>>, retained: &mut Retained, name: &str, blob: Arc<[u8]>, cap: u64) {
    if map.remove(name).is_some()
        && let Some(at) = retained.order.iter().position(|(n, _)| n == name)
        && let Some((_, len)) = retained.order.remove(at)
    {
        retained.bytes -= len as u64;
    }
    let len = blob.len();
    if cap == 0 || len as u64 > cap {
        return;
    }
    map.insert(name.to_owned(), blob);
    retained.order.push_back((name.to_owned(), len));
    retained.bytes += len as u64;
    while retained.bytes > cap {
        let Some((oldest, len)) = retained.order.pop_front() else { break };
        map.remove(&oldest);
        retained.bytes -= len as u64;
    }
}

impl Store {
    fn new(root: &Path, scope: Scope<'_>, retained_cap: u64) -> Self {
        let entries = match scope {
            Scope::NativeWindows(Some(identity)) => {
                let adapter = blake3::Hash::from_bytes(identity.adapter);
                let mode = if identity.pix { "pix" } else { "plain" };
                let runtime = match identity.runtime {
                    0 => String::new(),
                    key => format!("-rt{key:016x}"),
                };
                Some(root.join(format!("blobs-windows-v1-{adapter}-{:016x}-{mode}{runtime}", identity.driver)))
            }
            Scope::NativeWindows(None) => None,
            Scope::Wine { pix: true, .. } => Some(root.join("blobs-pix")),
            Scope::Wine { pix: false, vkd3d: Some(host) } => Some(root.join(format!("blobs-{host}"))),
            Scope::Wine { pix: false, vkd3d: None } => Some(root.join("blobs")),
        };
        let packs = entries.as_deref().filter(|_| packs_on()).map(pack::Packs::open);
        Self {
            entries,
            pending: Arc::default(),
            flying: Mutex::default(),
            landed: Condvar::new(),
            retained: Mutex::default(),
            retained_cap,
            packs,
        }
    }

    /// The pipeline named `name` is created by this thread from now on
    /// (until the [`Flight`] is dropped), after the thread creating one of
    /// the same name has done so, if one was; and whether one was. Pipelines
    /// of different keys can have one name, when what tells them apart
    /// becomes the same on the host (a format, a state the host ignores):
    /// the second then finds the first one's blob rather than compiling it
    /// at the same time.
    fn board<'a>(&'a self, name: &'a str) -> (Flight<'a>, bool) {
        let mut flying = self.flying.lock().unwrap_or_else(|e| e.into_inner());
        let mut waited = false;
        while flying.contains(name) {
            waited = true;
            flying = self.landed.wait(flying).unwrap_or_else(|e| e.into_inner());
        }
        flying.insert(name.to_owned());
        (Flight { store: self, name }, waited)
    }

    /// Whether a thread creates the pipeline named `name` now.
    fn in_flight(&self, name: &str) -> bool {
        self.flying.lock().unwrap_or_else(|e| e.into_inner()).contains(name)
    }

    fn on_disk(&self, name: &str) -> bool {
        if self.pending.lock().unwrap_or_else(|e| e.into_inner()).contains_key(name) {
            return true;
        }
        if self.packs.as_ref().is_some_and(|packs| packs.contains(name)) {
            return true;
        }
        self.entries.as_ref().is_some_and(|dir| {
            std::fs::metadata(path_of(dir, name)).is_ok_and(|m| m.is_file() && m.len() > HEADER as u64)
        })
    }
}

fn store() -> Option<&'static Store> {
    static STORE: OnceLock<Store> = OnceLock::new();
    let dir = DIR.get()?;
    if !blobs_on() {
        return None;
    }
    let native = if crate::host::on_wine() { None } else { Some(WINDOWS_IDENTITY.get()?) };
    Some(STORE.get_or_init(|| {
        let scope = match native {
            Some(identity) => Scope::NativeWindows(*identity),
            None => {
                let pix = crate::pix::capturing();
                let vkd3d = if pix { None } else { vkd3d_host() };
                Scope::Wine { pix, vkd3d }
            }
        };
        let store = Store::new(dir, scope, retained_cap_now());
        if let Some(entries) = &store.entries {
            tracing::debug!(folder = %entries.display(), "pipeline blobs: scoped entries");
        } else {
            tracing::warn!("pipeline blobs: the native adapter or driver identity is unavailable, blobs are kept in this process");
        }
        store
    }))
}

/// Whether compiled pipelines are kept on disk and loaded from there
/// (`PALMLINE_PIPELINE_BLOBS=0` turns that off). Off, every pipeline is made
/// without a blob and none is kept, while the lists of the title's
/// creations are still read and written. Under Wine with Mesa RADV on
/// RDNA2, pipelines made from their blobs drew corrupted geometry and hung
/// the GPU where the same pipelines made anew did not (#732).
fn blobs_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = blobs_switch(std::env::var("PALMLINE_PIPELINE_BLOBS").ok().as_deref());
        if !on {
            tracing::info!("pipeline blobs: off (PALMLINE_PIPELINE_BLOBS=0), every pipeline is made anew");
        }
        on
    })
}

/// Whether the entries are packed ([`pack`]): `PALMLINE_PIPELINE_BLOB_PACKS`
/// off (`0` or `off`) keeps them in files of their own only. Never in this
/// crate's tests, which read the entry files ([`pack`] has its own).
fn packs_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| !cfg!(test) && blobs_switch(std::env::var("PALMLINE_PIPELINE_BLOB_PACKS").ok().as_deref()))
}

/// `PALMLINE_PIPELINE_BLOBS`: `0` or `off` turns the blobs off; unset or any
/// other value keeps them.
fn blobs_switch(value: Option<&str>) -> bool {
    !value.map(str::trim).is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("off"))
}

/// A byte slice from a raw blob pointer and length: empty when `ptr` is null, `len` is 0, or
/// `len` is over `isize::MAX` (more than a slice may hold). A driver's blob that answers a null
/// pointer or a bogus size is then no blob, not a crash.
///
/// # Safety
/// When `ptr` is non-null and `0 < len <= isize::MAX as usize`, `ptr` must point to `len`
/// readable, initialized bytes valid for `'a`.
unsafe fn raw_blob_bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 || len > isize::MAX as usize {
        &[]
    } else {
        // SAFETY: the caller guarantees `ptr` is valid for `len` initialized bytes.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

/// `blob`'s bytes, for as long as `blob` is borrowed: empty when its pointer is null or its
/// size is 0 or over `isize::MAX`. Callers treat empty as no blob.
///
/// # Safety
/// The blob's pointer and size, where they pass those checks, describe bytes the blob keeps
/// readable and unmoved while it is alive (the `ID3DBlob` contract).
unsafe fn blob_bytes(blob: &windows::Win32::Graphics::Direct3D::ID3DBlob) -> &[u8] {
    // SAFETY: a live blob; null, zero and oversize answers give an empty slice.
    unsafe { raw_blob_bytes(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) }
}

/// Under vkd3d-proton, what it takes a cached blob by, as 16 hex digits:
/// a hash of the blob header's version, vendor and device, its build, its
/// shader interface key and the driver's cache UUID
/// (`struct vkd3d_pipeline_blob`, `d3d12_cached_pipeline_state_validate`:
/// a blob that differs in one of them is refused), read from the blob of
/// a pipeline of our own (`crate::indirect::own_pipeline`). `None` on
/// Windows, where a blob's layout is the driver's own, and if that
/// pipeline or its blob is not to be had.
///
/// The entries of each such host are in a folder of their own, so a run
/// of one neither is refused the other's nor writes its own over them:
/// the interface key differs by `VKD3D_CONFIG` (`fault`,
/// `descriptor_qa_checks`) and by the extensions left to vkd3d-proton
/// (`VKD3D_DISABLE_EXTENSIONS`), the UUID by driver version. In one folder,
/// 818 compute pipelines of one run were refused the blobs an earlier run
/// of another interface key had written under their names, and compiled
/// for 5 s each at the load.
fn vkd3d_host() -> Option<&'static str> {
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(|| {
        if !crate::host::on_wine() {
            return None;
        }
        let Some(pso) = crate::indirect::own_pipeline() else {
            tracing::warn!("pipeline blobs: no pipeline of ours to read the host from, the entries are in `blobs`");
            return None;
        };
        // SAFETY: a live pipeline; the header is copied out before the blob is let go.
        let header = unsafe { pso.GetCachedBlob() }.ok().and_then(|blob| {
            // SAFETY: the blob's own bytes, alive until it is released.
            let bytes = unsafe { blob_bytes(&blob) };
            // Version, vendor, device (12 bytes), a checksum of the
            // contents (4), then build, interface key and UUID (32).
            (bytes.len() >= 48).then(|| [&bytes[..12], &bytes[16..48]].concat())
        });
        let Some(header) = header else {
            tracing::warn!("pipeline blobs: no cached blob of our own pipeline to read the host from, the entries are in `blobs`");
            return None;
        };
        // FNV-1a, 64 bits.
        let hash = header.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let word = |at: usize| u64::from_le_bytes(header[at..at + 8].try_into().unwrap_or_default());
        let host = format!("{hash:016x}");
        tracing::info!(
            folder = %format!("blobs-{host}"),
            build = %format!("{:x}", word(12)),
            interface_key = %format!("{:x}", word(20)),
            cache_uuid = %header[28..44].iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "pipeline blobs: this host's entries (vkd3d-proton's build, its shader interface key and the driver's cache UUID)"
        );
        Some(host)
    })
    .as_deref()
}

/// Appends the title's creations the list on disk lacks
/// (`super::created::save`), and says so.
pub(crate) fn save_created() {
    match super::created::save() {
        Some(Ok((new, listed))) if new > 0 => {
            tracing::debug!(new, listed, "pipeline creations: listed for the next start")
        }
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline creations: the list for the next start is not saved"),
        _ => {}
    }
    match super::manifest::flush() {
        Some(Ok(entries)) => tracing::debug!(entries, "pipeline warm manifest: saved for the next start"),
        Some(Err(e)) => tracing::warn!(error = %e, "pipeline warm manifest: not saved"),
        None => {}
    }
}

/// The option of vkd3d-proton's `VKD3D_CONFIG` that has it keep compiled
/// pipelines in the application's library.
const APP_CACHE: &str = "pipeline_library_app_cache";

/// Called before the host device is made: under Wine (vkd3d-proton), with
/// pipelines kept on disk, asks vkd3d-proton to keep no cache of its own,
/// so that a pipeline's cached blob holds what it is made from.
///
/// vkd3d-proton keeps a shader cache of its own (`vkd3d-proton.cache` in
/// the working folder) and then gives the application a library of names
/// only: it enforces `global_pipeline_cache` (`device_workarounds.c`,
/// "shader_cache is used, global_pipeline_cache is enforced"), with which
/// `CreatePipelineLibrary` stores neither the SPIR-V nor the driver's
/// compiled pipeline (`d3d12_device_CreatePipelineLibrary`). Its own cache
/// on an NVIDIA card holds shader module identifiers only (2,407 entries of
/// 200 bytes in one), which answer only while the driver's cache
/// still has the pipeline; else the DXIL is converted and compiled again.
/// Measured offline under Proton on the RTX 5090 with the driver's cache
/// off, 11 compute pipelines, made by one process and loaded by the next:
/// as before, a library of 1,816 bytes and every load as slow as a compile
/// (1.7-2.6 s for the 300 KB programs); with this option, 4.2 MB and each
/// load 1-23 ms. A pipeline made without a library then has a
/// `VkPipelineCache` of its own, and its cached blob holds that cache's
/// data and the pipeline's SPIR-V (`vkd3d_serialize_pipeline_state`).
/// vkd3d-proton reads `VKD3D_CONFIG` once, when the first
/// device is made, from this process's environment.
fn vkd3d_app_cache_config(has_dir: bool, on_wine: bool, blobs_enabled: bool, existing: &str) -> Option<String> {
    if !has_dir || !on_wine || !blobs_enabled {
        return None;
    }
    if existing.split([',', ';']).any(|o| o.trim() == APP_CACHE) {
        return None;
    }
    Some(if existing.trim().is_empty() { APP_CACHE.to_owned() } else { format!("{existing},{APP_CACHE}") })
}

pub(crate) fn prepare_host() {
    if DIR.get().is_none() || !crate::host::on_wine() {
        return;
    }
    let existing = std::env::var("VKD3D_CONFIG").unwrap_or_default();
    let Some(config) = vkd3d_app_cache_config(true, true, blobs_on(), &existing) else {
        return;
    };
    // SAFETY: on Windows the standard library sets the variable under its
    // own lock with SetEnvironmentVariableW, which is safe to call while
    // other threads run; nothing holds a pointer into the environment.
    unsafe { std::env::set_var("VKD3D_CONFIG", &config) };
    tracing::info!(
        config,
        "vkd3d-proton: keeps compiled pipelines in their cached blobs, not in a cache of its own"
    );
}

/// Host pipelines made, and created from their blobs, since the start.
pub(crate) static MADE: AtomicU64 = AtomicU64::new(0);
pub(crate) static LOADED: AtomicU64 = AtomicU64::new(0);

/// The pipeline creations running now: thread, what (load, make), the
/// pipeline, since when (`crate::host::now_us`), and the title pipeline key
/// it is made for (`Pending::key`, [`key_while`]; empty for one of ours).
static CALLS: Mutex<Vec<(u32, &'static str, String, u64, String)>> = Mutex::new(Vec::new());

thread_local! {
    /// The pipeline this thread is making (its shaders), for [`CALLS`].
    static LABEL: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Names the pipeline this thread makes next: its shaders.
pub(crate) fn label(text: String) {
    LABEL.with(|l| *l.borrow_mut() = text);
}

/// The pipeline this thread is making ([`label`]).
fn label_now() -> String {
    LABEL.with(|l| l.borrow().clone())
}

/// A creation of this thread, listed in [`CALLS`] until dropped.
struct Call(u32, u64, #[allow(dead_code)] palmline_tracy::Zone);

fn call(what: &'static str, name: &str) -> Call {
    let (thread, since) = (crate::host::thread_id(), crate::host::now_us());
    let label = LABEL.with(|l| l.borrow().clone());
    let zone = palmline_tracy::Zone::at(match what {
        "load" => palmline_tracy::location!("pipeline: load"),
        _ => palmline_tracy::location!("pipeline: create"),
    });
    zone.text(format_args!("{label}"));
    CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((thread, what, format!("{name} {label}"), since, faults::key_now()));
    faults::call_begins();
    Call(thread, since, zone)
}

impl Drop for Call {
    fn drop(&mut self) {
        let mut calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = calls.iter().position(|c| (c.0, c.3) == (self.0, self.1)) else { return };
        let (thread, _, name, _, key) = calls.remove(at);
        drop(calls);
        faults::call_ends(thread, key, name);
    }
}

/// The creation calls the driver faulted in ([`faults`]): those running now, and those that
/// ended within `within_us` of now. For the report of a device removal
/// (`super::make::removed_after_driver_fault`).
pub(crate) fn driver_faults(within_us: u64) -> Vec<DriverFault> {
    faults::driver_faults(within_us, |thread| {
        let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
        calls.iter().find(|c| c.0 == thread).map(|c| (c.4.clone(), c.2.clone()))
    })
}

/// For the report when the host device is removed: the pipeline creations
/// running at that moment.
pub(crate) fn removal_note() -> String {
    use std::fmt::Write;
    let now = crate::host::now_us();
    let mut text = String::from("pipelines: ");
    let calls = CALLS.lock().unwrap_or_else(|e| e.into_inner());
    if calls.is_empty() {
        text.push_str("no creation running");
    }
    for (i, (thread, what, name, since, _)) in calls.iter().enumerate() {
        let _ = write!(
            text,
            "{}{what} of {name} running for {:.1} ms on thread {thread}",
            if i == 0 { "" } else { ", " },
            now.saturating_sub(*since) as f64 / 1000.0
        );
    }
    text
}

/// A pipeline's name on disk: the hash of what its host
/// description holds. The serialized root signature `root` and its static
/// samplers' places (`super::samplers::places`) are one part.
pub(crate) fn name(
    kind: &str,
    root: &[u8],
    places: &super::samplers::Places,
    code: &[&[u8]],
    state: &str,
) -> String {
    let mut h = blake3::Hasher::new();
    let mut part = |bytes: &[&[u8]]| {
        let len: usize = bytes.iter().map(|b| b.len()).sum();
        h.update(&(len as u64).to_le_bytes());
        for b in bytes {
            h.update(b);
        }
    };
    part(&[kind.as_bytes()]);
    part(&[root, places.bytes()]);
    for c in code {
        part(&[c]);
    }
    part(&[state.as_bytes()]);
    h.finalize().to_hex()[..32].to_owned()
}

/// The entry's file for the pipeline named `name` ([`name`], 32 hex
/// digits).
fn path_of(dir: &Path, name: &str) -> PathBuf {
    let split = name.len().min(2);
    dir.join(&name[..split]).join(&name[split..])
}

/// An entry's header: [`TAG`], the blob's length (u64, little-endian) and
/// the first 16 bytes of its blake3 hash; the blob follows.
const TAG: &[u8; 8] = b"VICBLOB1";
const HEADER: usize = 8 + 8 + 16;

fn header(blob: &[u8]) -> [u8; HEADER] {
    let mut header = [0u8; HEADER];
    header[..8].copy_from_slice(TAG);
    header[8..16].copy_from_slice(&(blob.len() as u64).to_le_bytes());
    header[16..].copy_from_slice(&blake3::hash(blob).as_bytes()[..16]);
    header
}

thread_local! {
    /// This thread makes a pipeline only for its blob ([`unless_on_disk`]),
    /// and whether [`pipeline`] passed one over because it had one.
    static WARMING: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    /// The last pipeline this thread created ([`pipeline`]): from its blob
    /// or compiled without one, and the time in the driver's creation call.
    /// Read by [`in_play`].
    static LAST_CREATED: std::cell::Cell<Option<(bool, Duration)>> = const { std::cell::Cell::new(None) };
    /// The same, kept for [`take_last_driver`] (which [`in_play`] does not take).
    static LAST_DRIVER: std::cell::Cell<Option<(bool, Duration)>> = const { std::cell::Cell::new(None) };
    /// The name of the pipeline [`pipeline`] was last asked for on this
    /// thread ([`take_last_name`]).
    static LAST_NAME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// The name on disk of the pipeline [`pipeline`] was last asked for on this
/// thread, made, loaded or passed over, taken (so `None` until it is asked
/// for another): what `super::manifest` keeps against a title pipeline's key.
pub(crate) fn take_last_name() -> Option<String> {
    LAST_NAME.with(|name| name.borrow_mut().take())
}

/// The folder this run's blobs are kept in: `None` with the blobs off
/// ([`blobs_on`]), without a cache folder, or with blobs kept in process.
pub(crate) fn entries_dir() -> Option<&'static Path> {
    store()?.entries.as_deref()
}

/// Whether the blob named `name` is queued for the writer or on disk
/// ([`Store::on_disk`]): what [`unless_on_disk`] passes a pipeline over for.
pub(crate) fn on_disk(name: &str) -> bool {
    store().is_some_and(|store| store.on_disk(name))
}

/// `make`'s result and whether it was passed over: with `warming`, a
/// graphics or mesh pipeline [`pipeline`] is asked for on this thread
/// meanwhile is not created if its entry is on disk or queued for the
/// writer ([`Store::on_disk`]); `make` then sees the creation fail, and says
/// nothing of it ([`passed_over`]). For a pipeline made at the menu for
/// its blob alone (`super::make`): at a start after the first, every one.
pub(crate) fn unless_on_disk<T>(warming: bool, make: impl FnOnce() -> T) -> (T, bool) {
    WARMING.set((warming, false));
    let made = make();
    let (_, passed) = WARMING.replace((false, false));
    (made, passed)
}

/// Whether [`pipeline`] passed over the creation it was last asked for on
/// this thread ([`unless_on_disk`], [`look_up`]): not a failure, and not to
/// be tried another way.
pub(crate) fn passed_over() -> bool {
    WARMING.get().1
}

thread_local! {
    /// Set by [`look_up`]: what [`pipeline`] was asked for meanwhile on this
    /// thread, its name and whether its entry is on disk.
    static LOOKED: std::cell::RefCell<Option<Option<(String, bool)>>> = const { std::cell::RefCell::new(None) };
}

/// The name `make`'s pipeline has on disk ([`name`]) and whether its entry
/// is there ([`Store::on_disk`]), of any kind, without creating it:
/// [`pipeline`] passes over the creation as for [`unless_on_disk`]. `None`
/// if `make` asks for no creation (a shader that does not translate, a root
/// signature the host refuses). For `super::warm`, which counts what it
/// has to make before it makes it.
pub(crate) fn look_up<T>(make: impl FnOnce() -> T) -> Option<(String, bool)> {
    LOOKED.set(Some(None));
    drop(unless_on_disk(true, make));
    LOOKED.take().flatten()
}

/// Set for `super::warm --again`: every pipeline is created without its
/// blob, and its entry written anew.
static REMAKE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on, pipelines are made anew and their entries replaced ([`REMAKE`]).
pub(crate) fn remake_all() {
    REMAKE.store(true, Relaxed);
}

/// Waits until the writer has written every entry queued, at most `limit`;
/// how many are left then.
pub(crate) fn wait_written(limit: Duration) -> u64 {
    let began = Instant::now();
    while COUNTS.queue.load(Relaxed) > 0 && began.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(50));
    }
    COUNTS.queue.load(Relaxed)
}

/// Runs `f`, which makes one pipeline, and counts the creation it did (if
/// any) towards the in-play split when `waited` says, once it is made, that
/// a title thread waited for it (`super::make` `waiting_for`), whichever
/// thread made it. Asked after the creation, so a title thread that began
/// to wait while a worker was already in the driver's call counts too.
///
/// Why: only creations made by the waiting title thread itself were
/// counted, and in play most are made by a worker while a title thread
/// waits for it, so the count said none were made in play while those
/// creations caused the longest waits (one 55-minute run: 15 compiles in
/// play, all by workers, 0 counted; larpcity/larp ee38f881, #1844, Paulo
/// Santana, GPL-3.0).
pub(crate) fn in_play<R>(waited: impl FnOnce() -> bool, f: impl FnOnce() -> R) -> R {
    LAST_CREATED.set(None);
    let made = f();
    if let Some((from_blob, driver)) = LAST_CREATED.take()
        && waited()
    {
        let counts = if from_blob {
            &COUNTS.in_play_from_blob
        } else {
            &COUNTS.in_play_compiled
        };
        counts.add(driver);
    }
    made
}

/// Notes a creation for [`in_play`]: with its blob or compiled without one,
/// and the time in the driver's creation call.
fn note_created(from_blob: bool, driver: Duration) {
    LAST_CREATED.set(Some((from_blob, driver)));
    LAST_DRIVER.set(Some((from_blob, driver)));
}

/// The last creation on this thread since this was last asked: from its
/// blob or compiled, and the time in the driver's call (`make::contention`,
/// which times the title's creations against the background's).
pub(crate) fn take_last_driver() -> Option<(bool, Duration)> {
    LAST_DRIVER.take()
}

/// What [`read`] found for a pipeline.
enum Found {
    /// The host's blob.
    Blob(Arc<[u8]>),
    /// No entry.
    Absent,
    /// An entry that is short, of another tag or whose hash does not match.
    Damaged,
}

/// The entry named `name`: still in the writer's queue, in a pack, or in a
/// file of its own; one found in its file is packed ([`pack`]).
fn read(store: &Store, name: &str) -> Found {
    if let Some(blob) = store.pending.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
        return Found::Blob(blob.clone());
    }
    let Some(dir) = &store.entries else { return Found::Absent };
    let _zone = palmline_tracy::zone!("pipeline blob: read");
    let began = Instant::now();
    let packed = store.packs.as_ref().and_then(|packs| packs.read(name));
    let from_file = packed.is_none();
    let bytes = packed.unwrap_or_else(|| std::fs::read(path_of(dir, name)));
    let found = match bytes {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Found::Absent,
        Err(_) => Found::Damaged,
        Ok(bytes) => {
            let whole = bytes.len() > HEADER
                && &bytes[..8] == TAG
                && u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default()) == (bytes.len() - HEADER) as u64
                && bytes[16..HEADER] == blake3::hash(&bytes[HEADER..]).as_bytes()[..16];
            if whole { Found::Blob(Arc::from(&bytes[HEADER..])) } else { Found::Damaged }
        }
    };
    COUNTS.read.add(began.elapsed());
    super::spent::add(super::spent::Part::Reading, began.elapsed());
    // Read from its file of an earlier build: packed for the next start (the
    // file stays, for the builds that read only those).
    if from_file
        && store.packs.is_some()
        && let Found::Blob(blob) = &found
    {
        COUNTS.packed_from_files.fetch_add(1, Relaxed);
        keep(store, name, blob.clone(), false);
    }
    found
}

/// A time measured many times: how many, the total and the longest, in
/// microseconds.
struct Timed([AtomicU64; 3]);

impl Timed {
    const fn new() -> Timed {
        Timed([const { AtomicU64::new(0) }; 3])
    }

    fn add(&self, took: Duration) {
        let us = took.as_micros() as u64;
        self.0[0].fetch_add(1, Relaxed);
        self.0[1].fetch_add(us, Relaxed);
        self.0[2].fetch_max(us, Relaxed);
    }

    fn n(&self) -> u64 {
        self.0[0].load(Relaxed)
    }

    /// "<n> in <total> ms, longest <longest> ms".
    fn text(&self) -> String {
        let ms = |i: usize| self.0[i].load(Relaxed) as f64 / 1e3;
        format!("{} in {:.1} ms, longest {:.1} ms", self.n(), ms(1), ms(2))
    }
}

/// The kinds of pipeline [`pipeline`] is given.
const KINDS: [&str; 3] = ["compute", "graphics", "mesh"];

struct Counts {
    /// Pipelines whose entry was not on disk, was damaged, or was refused
    /// by the host (and created without it).
    absent: AtomicU64,
    damaged: AtomicU64,
    /// Entries written, and their bytes (header included); writes that
    /// failed; `GetCachedBlob` calls that failed.
    written: AtomicU64,
    written_bytes: AtomicU64,
    write_failed: AtomicU64,
    blob_failed: AtomicU64,
    /// Entries not written as the writers' backlog was at its cap, or as
    /// the blob alone was larger than it ([`backlog::Backlog::admit`]).
    write_skipped_full: AtomicU64,
    write_skipped_oversized: AtomicU64,
    /// The pipeline workers' waits for the writers ([`note_pace_wait`]).
    backpressure_waits: Timed,
    /// Entries read from their own file and queued for a pack
    /// ([`read`]); appends to a pack that failed.
    packed_from_files: AtomicU64,
    pack_failed: AtomicU64,
    /// Entries in the writer's queue now, and the most at once.
    queue: AtomicU64,
    queue_peak: AtomicU64,
    write: Timed,
    get_blob: Timed,
    read: Timed,
    /// Creation by kind ([`KINDS`]): with a blob (accepted), and without.
    with_blob: [Timed; 3],
    without: [Timed; 3],
    /// Creation of a pipeline a title thread waited for, by that thread or
    /// a worker ([`in_play`]): with its
    /// blob, and compiled without one.
    in_play_from_blob: Timed,
    in_play_compiled: Timed,
    /// The bytes of the blobs pipelines were created with, by kind: what a
    /// pipeline kept alive holds on the host's side is about its blob.
    blob_bytes: [AtomicU64; 3],
}

static COUNTS: Counts = Counts {
    absent: AtomicU64::new(0),
    damaged: AtomicU64::new(0),
    written: AtomicU64::new(0),
    written_bytes: AtomicU64::new(0),
    write_failed: AtomicU64::new(0),
    blob_failed: AtomicU64::new(0),
    write_skipped_full: AtomicU64::new(0),
    write_skipped_oversized: AtomicU64::new(0),
    backpressure_waits: Timed::new(),
    packed_from_files: AtomicU64::new(0),
    pack_failed: AtomicU64::new(0),
    queue: AtomicU64::new(0),
    queue_peak: AtomicU64::new(0),
    write: Timed::new(),
    get_blob: Timed::new(),
    read: Timed::new(),
    with_blob: [const { Timed::new() }; 3],
    without: [const { Timed::new() }; 3],
    in_play_from_blob: Timed::new(),
    in_play_compiled: Timed::new(),
    blob_bytes: [const { AtomicU64::new(0) }; 3],
};

/// In-play creations of one kind (with a blob or compiled without one), with
/// the time in the driver's creation call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InPlay {
    pub(crate) n: u64,
    pub(crate) total_ms: f64,
    pub(crate) longest_ms: f64,
}

/// In-play creations from their blob and compiled without one ([`in_play`]).
pub(crate) fn in_play_counts() -> (InPlay, InPlay) {
    let one = |timed: &Timed| InPlay {
        n: timed.n(),
        total_ms: timed.0[1].load(Relaxed) as f64 / 1e3,
        longest_ms: timed.0[2].load(Relaxed) as f64 / 1e3,
    };
    (one(&COUNTS.in_play_from_blob), one(&COUNTS.in_play_compiled))
}

/// Creations by kind since the start, for the hold's lines: "compute 2571
/// made in 7694 s, 119 from their blob in 1 s; graphics ...".
pub(crate) fn kinds_line() -> String {
    let s = |t: &Timed| t.0[1].load(Relaxed) as f64 / 1e6;
    KINDS
        .iter()
        .zip(COUNTS.without.iter().zip(&COUNTS.with_blob))
        .map(|(kind, (made, loaded))| {
            format!("{kind} {} made in {:.0} s, {} from their blob in {:.0} s", made.n(), s(made), loaded.n(), s(loaded))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Blobs the host refused at creation, by result code.
static REFUSED: Mutex<BTreeMap<i32, u64>> = Mutex::new(BTreeMap::new());

/// Pipelines not created because their entry was there ([`unless_on_disk`])
/// and nothing asked for them: counted by `super::make` once released, so one
/// a draw asked for meanwhile, and that is made after all, is not counted.
pub(crate) static PASSED_OVER: AtomicU64 = AtomicU64::new(0);

/// Creations that waited for another thread's of the same name
/// ([`Store::board`]) and then had its blob.
pub(crate) static TWINS: AtomicU64 = AtomicU64::new(0);

/// The pipeline named `name`, of `kind`: by `create` with its cached blob
/// if there is one, else (or if the host refuses it) by `create(None)`,
/// its blob then queued for the writer. Returned at once in every case.
pub(crate) fn pipeline(
    device: &ID3D12Device,
    name: &str,
    kind: &str,
    create: impl Fn(Option<&[u8]>) -> windows::core::Result<ID3D12PipelineState>,
) -> windows::core::Result<ID3D12PipelineState> {
    pipeline_in(
        store(),
        name,
        kind,
        |blob| {
            // SAFETY: a plain query of the device that just refused the creation.
            create(blob).map_err(|error| creation_failure(error, || unsafe { device.GetDeviceRemovedReason() }))
        },
        cached_blob,
    )
}

/// Errors after which no creation on the same device can succeed: trying
/// again (without the blob, or without the geometry stage) only adds
/// failed compiles behind the first error and hides it in the log.
pub(crate) fn device_lost(code: HRESULT) -> bool {
    matches!(
        code,
        DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// The error of a failed creation, as [`device_lost`] can read it: D3D12
/// can answer a creation with a generic error after it has removed its
/// device, so the removal reason (`removed_reason`) is asked then. A device
/// that reports a reason it does not name as a loss is reported removed.
/// (Also `crate::host::creation_lost`'s rule, for the layer's other creations.)
pub(crate) fn creation_failure(error: Error, removed_reason: impl FnOnce() -> windows::core::Result<()>) -> Error {
    if device_lost(error.code()) {
        return error;
    }
    match removed_reason() {
        Ok(()) => error,
        Err(reason) if device_lost(reason.code()) => reason,
        Err(reason) => {
            tracing::debug!(
                creation_error = %error,
                removal_reason = %reason,
                "pipeline creation: reporting device removal as DXGI_ERROR_DEVICE_REMOVED"
            );
            DXGI_ERROR_DEVICE_REMOVED.into()
        }
    }
}

fn pipeline_in<T>(
    store: Option<&Store>,
    name: &str,
    kind: &str,
    create: impl Fn(Option<&[u8]>) -> windows::core::Result<T>,
    cached_blob: impl FnOnce(&T) -> windows::core::Result<Arc<[u8]>>,
) -> windows::core::Result<T> {
    LAST_NAME.with(|last| *last.borrow_mut() = Some(name.to_owned()));
    if LOOKED.with_borrow(Option::is_some) {
        LOOKED.set(Some(Some((name.to_owned(), store.is_some_and(|store| store.on_disk(name))))));
        WARMING.set((true, true));
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT));
    }
    // (One of the same name being created now leaves its blob too.)
    if WARMING.get().0 && kind != "compute" && store.is_some_and(|store| store.on_disk(name) || store.in_flight(name)) {
        WARMING.set((true, true));
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_ABORT));
    }
    let kind = KINDS.iter().position(|&k| k == kind).unwrap_or(KINDS.len() - 1);
    // Not at the same time as another thread making one of this name: after
    // it, from the blob it left ([`Store::board`]).
    let boarded = Instant::now();
    let (_flight, waited) = store.map(|store| store.board(name)).unzip();
    let waited = waited.unwrap_or(false);
    if waited {
        TWINS.fetch_add(1, Relaxed);
        super::spent::add(super::spent::Part::Sharing, boarded.elapsed());
    }
    let began = Instant::now();
    let remake = REMAKE.load(Relaxed);
    // (Made anew: but not a twin's blob made anew just now.)
    let read_it = !remake || waited;
    let (found, replace) = match store.filter(|_| read_it).map_or(Found::Absent, |store| read(store, name)) {
        Found::Blob(blob) => {
            let created = Instant::now();
            let made = {
                let _call = call("load", name);
                create(Some(&blob))
            };
            super::spent::add(super::spent::Part::Loading, created.elapsed());
            match made {
                Ok(pso) => {
                    let driver = created.elapsed();
                    COUNTS.with_blob[kind].add(driver);
                    note_created(true, driver);
                    COUNTS.blob_bytes[kind].fetch_add(blob.len() as u64, Relaxed);
                    LOADED.fetch_add(1, Relaxed);
                    crate::host::trail(|| {
                        format!(
                            "pipeline blobs: created {} from its blob in {:.1} ms",
                            label_now(),
                            began.elapsed().as_secs_f64() * 1e3
                        )
                    });
                    return Ok(pso);
                }
                // The device is lost: the blob is not to blame, and making the
                // pipeline without it cannot succeed either. The entry stays.
                Err(e) if device_lost(e.code()) => return Err(e),
                // Out of memory on a working device: the pipeline is made
                // without the blob (that needs less at once), but the blob is
                // not counted refused and its entry is not replaced.
                Err(e) if e.code() == E_OUTOFMEMORY => (format!("out of memory with its blob: {e}"), false),
                Err(e) => {
                    let first = {
                        let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
                        let first = refused.is_empty();
                        *refused.entry(e.code().0).or_default() += 1;
                        first
                    };
                    if first {
                        tracing::debug!(
                            error = %e,
                            "pipeline blobs: the host refused a cached blob (another driver, adapter or vkd3d-proton \
                             build, or a damaged blob), the pipeline is made without it and its entry replaced; the \
                             counts line has them by code"
                        );
                    }
                    (format!("its blob refused: {e}"), true)
                }
            }
        }
        Found::Absent => {
            COUNTS.absent.fetch_add(1, Relaxed);
            ("no blob".to_owned(), remake)
        }
        Found::Damaged => {
            COUNTS.damaged.fetch_add(1, Relaxed);
            ("its blob damaged".to_owned(), true)
        }
    };
    let created = Instant::now();
    let pso = {
        let _call = call("make", name);
        create(None)
    };
    super::spent::add(super::spent::Part::Making, created.elapsed());
    let pso = pso?;
    let driver = created.elapsed();
    COUNTS.without[kind].add(driver);
    note_created(false, driver);
    MADE.fetch_add(1, Relaxed);
    crate::host::trail(|| {
        format!(
            "pipeline blobs: made {} in {:.1} ms ({found})",
            label_now(),
            began.elapsed().as_secs_f64() * 1e3
        )
    });
    let Some(store) = store else { return Ok(pso) };
    let asked = Instant::now();
    let getting = palmline_tracy::zone!("pipeline blob: get from the host");
    let blob = cached_blob(&pso);
    drop(getting);
    COUNTS.get_blob.add(asked.elapsed());
    super::spent::add(super::spent::Part::Blob, asked.elapsed());
    match blob {
        Ok(blob) if !blob.is_empty() => keep(store, name, blob, replace),
        Ok(_) => {
            COUNTS.blob_failed.fetch_add(1, Relaxed);
        }
        Err(e) => {
            if COUNTS.blob_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, "pipeline blobs: the host gave none for a pipeline, it is compiled again by the next run");
            }
        }
    }
    Ok(pso)
}

fn cached_blob(pso: &ID3D12PipelineState) -> windows::core::Result<Arc<[u8]>> {
    // SAFETY: a live pipeline; the blob is copied out before it is released.
    let blob = unsafe { pso.GetCachedBlob()? };
    // SAFETY: the blob's own bytes, alive until it is released.
    Ok(Arc::from(unsafe { blob_bytes(&blob) }))
}

/// What the writer is given.
enum Job {
    /// An entry: written unless one is there already, or over it
    /// (`replace`: the one there was refused or damaged).
    Entry { dir: PathBuf, pending: Arc<Pending>, name: String, blob: Arc<[u8]>, replace: bool },
    /// The list of the title's creations, and the counts' line after it.
    Created,
}

/// Publishes the blob for this process and, when scoped, for later runs;
/// with no folder for them, retained in process within a cap ([`retain`]).
/// Never blocks: past the writers' cap ([`backlog::Backlog::admit`]) the blob
/// is not written (counted), an entry of its name still queued stays, and
/// the pipeline is usable all the same.
fn keep(store: &Store, name: &str, blob: Arc<[u8]>, replace: bool) {
    let mut pending = store.pending.lock().unwrap_or_else(|e| e.into_inner());
    let Some(dir) = &store.entries else {
        let mut retained = store.retained.lock().unwrap_or_else(|e| e.into_inner());
        retain(&mut pending, &mut retained, name, blob, store.retained_cap);
        return;
    };
    let len = blob.len() as u64;
    // Under `pending`: a writer forgets an entry only once it is recorded.
    match BACKLOG.admit(len, backlog::PENDING_WRITE_BYTES_CAP) {
        backlog::Admitted::Queued => {}
        backlog::Admitted::Full => {
            COUNTS.write_skipped_full.fetch_add(1, Relaxed);
            return;
        }
        backlog::Admitted::Oversized => {
            COUNTS.write_skipped_oversized.fetch_add(1, Relaxed);
            return;
        }
    }
    pending.insert(name.to_owned(), blob.clone());
    COUNTS.queue_peak.fetch_max(COUNTS.queue.fetch_add(1, Relaxed) + 1, Relaxed);
    let sent = send(Job::Entry {
        dir: dir.clone(),
        pending: store.pending.clone(),
        name: name.to_owned(),
        blob,
        replace,
    });
    if !sent {
        pending.remove(name);
        COUNTS.queue.fetch_sub(1, Relaxed);
        drop(pending);
        BACKLOG.finish_with(len, super::make::wake_workers);
    }
}

/// The bytes of the blobs given to the writers and not written yet
/// ([`backlog`]).
static BACKLOG: backlog::Backlog = backlog::Backlog::new();

pub(crate) use backlog::WriterPace;

/// What queued pipelines may do for the writers now (`super::make`'s
/// workers, with their queue's lock held): never logs, and takes no lock
/// under the pacing mark.
pub(crate) fn writer_pace() -> WriterPace {
    BACKLOG.pace()
}

/// Says the writers' once-only warnings recorded since (a full queue, a
/// blob over the cap, a stall): from the progress thread and the end only,
/// never from a compile or the host's submission.
pub(crate) fn report_writer_warnings() {
    BACKLOG.emit_pending_warnings();
}

/// A pipeline worker waited `waited` for the writers (`super::make`).
pub(crate) fn note_pace_wait(waited: Duration) {
    COUNTS.backpressure_waits.add(waited);
}

/// Entries not written as the writers' backlog was at its cap or the blob
/// larger than it.
pub(crate) fn skipped_full() -> u64 {
    COUNTS.write_skipped_full.load(Relaxed) + COUNTS.write_skipped_oversized.load(Relaxed)
}

/// The entries given to the writer and not written yet.
pub(crate) fn queued_writes() -> u64 {
    COUNTS.queue.load(Relaxed)
}

/// The most entries given to the writer and not written yet at once, since
/// the start.
pub(crate) fn queue_peak() -> u64 {
    COUNTS.queue_peak.load(Relaxed)
}

/// Removes a completed job's blob if a later job has not replaced it.
fn forget(pending: &Pending, name: &str, blob: &Arc<[u8]>) {
    let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
    if pending.get(name).is_some_and(|entry| Arc::ptr_eq(entry, blob)) {
        pending.remove(name);
    }
    COUNTS.queue.fetch_sub(1, Relaxed);
}

/// The writer's threads ([`send`]). One wrote about 800 entries a second
/// (a file made, written and renamed each, `palmline warm` with the
/// driver's own cache warm: 20,000 pipelines made in 3 s, then 25 s of
/// waiting for their entries).
const WRITERS: usize = 4;

/// Sends `job` to the writer, started on first use; whether it went.
fn send(job: Job) -> bool {
    static WRITER: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        let jobs = Arc::new(Mutex::new(jobs));
        let mut started = 0;
        for i in 0..WRITERS {
            let jobs = jobs.clone();
            let spawned = std::thread::Builder::new().name(format!("palmline-pipeline-blobs-{i}")).spawn(move || {
                // Below the title's threads and ours that it waits for.
                // SAFETY: a plain call on our own thread.
                unsafe {
                    use windows::Win32::System::Threading::*;
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                // This writer's pack ([`pack::Packs::append`]).
                let mut out = None;
                loop {
                    let job = jobs.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok(job) = job else { return };
                    match job {
                        Job::Entry { dir, pending, name, blob, replace } => {
                            // A write that panics is counted done all the same:
                            // its bytes and its queued entry are let go.
                            let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                write(&dir, &name, &blob, replace, i, &mut out);
                            }));
                            forget(&pending, &name, &blob);
                            BACKLOG.finish_with(blob.len() as u64, super::make::wake_workers);
                            if written.is_err() {
                                static SAID: std::sync::atomic::AtomicBool =
                                    std::sync::atomic::AtomicBool::new(false);
                                if !SAID.swap(true, Relaxed) {
                                    tracing::error!("pipeline blobs: a write panicked, the writers go on (said once)");
                                }
                                // Its pack may be half written: the next entry opens another.
                                out = None;
                            }
                        }
                        Job::Created => {
                            save_created();
                            say("a save of the list");
                        }
                    }
                }
            });
            match spawned {
                Ok(_) => started += 1,
                Err(e) => tracing::warn!(error = %e, "pipeline blobs: a thread to write them not started"),
            }
        }
        if started == 0 {
            tracing::warn!("pipeline blobs: no thread to write them, pipelines are not kept");
            return None;
        }
        Some(Mutex::new(sender))
    });
    writer
        .as_ref()
        .is_some_and(|sender| sender.lock().unwrap_or_else(|e| e.into_inner()).send(job).is_ok())
}

/// Writes the entry named `name` (writer thread `writer`): appended to the
/// writer's pack (`out`, [`pack`]) where the entries are packed; else, or if
/// that fails, to a temporary name beside its file, renamed over it when
/// whole.
fn write(dir: &Path, name: &str, blob: &[u8], replace: bool, writer: usize, out: &mut Option<pack::Out>) {
    let _zone = palmline_tracy::zone!("pipeline blob: write");
    if let Some(packs) = store().and_then(|store| store.packs.as_ref()) {
        if !replace && packs.contains(name) {
            return;
        }
        let began = Instant::now();
        let packed = packs.append(out, name, blob);
        COUNTS.write.add(began.elapsed());
        match packed {
            Ok(()) => {
                COUNTS.written.fetch_add(1, Relaxed);
                COUNTS.written_bytes.fetch_add((HEADER + blob.len()) as u64, Relaxed);
                return;
            }
            Err(e) => {
                if COUNTS.pack_failed.fetch_add(1, Relaxed) == 0 {
                    tracing::warn!(error = %e, "pipeline blobs: an entry was not packed, it is written to a file of its own");
                }
            }
        }
    }
    let path = path_of(dir, name);
    if !replace && path.is_file() {
        return;
    }
    let began = Instant::now();
    // (Each writer its own: two can write entries of one name.)
    let tmp = path.with_extension(format!("{}-{writer}.tmp", std::process::id()));
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&header(blob))?;
            file.write_all(blob)
        })
        .and_then(|()| std::fs::rename(&tmp, &path));
    COUNTS.write.add(began.elapsed());
    match written {
        Ok(()) => {
            COUNTS.written.fetch_add(1, Relaxed);
            COUNTS.written_bytes.fetch_add((HEADER + blob.len()) as u64, Relaxed);
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if COUNTS.write_failed.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(error = %e, path = %path.display(), "pipeline blobs: an entry was not written");
            }
        }
    }
}

/// Called once a second by the host's sweep: at most
/// every 20 s, when the title created pipelines the list lacks or
/// entries were written since the last time, the writer appends to the
/// list and says the counts.
pub(crate) fn save_soon() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    if now < LAST.load(Relaxed) + 20_000 {
        return;
    }
    let written = COUNTS.written.load(Relaxed);
    if !super::created::waiting() && WRITTEN.load(Relaxed) == written {
        return;
    }
    LAST.store(now, Relaxed);
    WRITTEN.store(written, Relaxed);
    send(Job::Created);
}

/// At the end (`end_title`): no pipeline worker waits for the writers any
/// more ([`backlog::Backlog::release_with`]); waits up to 2 s for the
/// writer's queue to be written, says the writers' warnings, then the counts.
pub(crate) fn end() {
    BACKLOG.release_with(super::make::wake_workers);
    let began = Instant::now();
    while COUNTS.queue.load(Relaxed) > 0 && began.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    report_writer_warnings();
    say("the end");
}

/// The counts' line, said `at` a save of the list, the end, or the
/// diagnostics report.
fn say(at: &str) {
    let refused = {
        let refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
        let n: u64 = refused.values().sum();
        let codes: Vec<String> = refused.iter().map(|(code, n)| format!("{n} with {:#x}", *code as u32)).collect();
        if codes.is_empty() { "0".to_owned() } else { format!("{n} ({})", codes.join(", ")) }
    };
    let by_kind = |timed: &[Timed; 3]| {
        KINDS.iter().zip(timed).map(|(kind, t)| format!("{kind} {}", t.text())).collect::<Vec<_>>().join("; ")
    };
    let blob_mb = KINDS
        .iter()
        .zip(&COUNTS.blob_bytes)
        .map(|(kind, b)| format!("{kind} {:.0}", b.load(Relaxed) as f64 / 1e6))
        .collect::<Vec<_>>()
        .join("; ");
    let loaded: u64 = COUNTS.with_blob.iter().map(Timed::n).sum();
    let made: u64 = COUNTS.without.iter().map(Timed::n).sum();
    let (backlog_now, backlog_peak, pacing) = BACKLOG.now();
    let mb = |bytes: u64| format!("{:.1}", bytes as f64 / 1e6);
    tracing::debug!(
        at,
        loaded_with_blob = loaded,
        made_without = made,
        no_entry = COUNTS.absent.load(Relaxed),
        damaged = COUNTS.damaged.load(Relaxed),
        refused = %refused,
        written = COUNTS.written.load(Relaxed),
        written_mb = format_args!("{:.1}", COUNTS.written_bytes.load(Relaxed) as f64 / 1e6),
        packed_from_files = COUNTS.packed_from_files.load(Relaxed),
        pack_failed = COUNTS.pack_failed.load(Relaxed),
        write_failed = COUNTS.write_failed.load(Relaxed),
        write_skipped_full = COUNTS.write_skipped_full.load(Relaxed),
        write_skipped_oversized = COUNTS.write_skipped_oversized.load(Relaxed),
        no_blob_from_host = COUNTS.blob_failed.load(Relaxed),
        queue_now = COUNTS.queue.load(Relaxed),
        queue_peak = COUNTS.queue_peak.load(Relaxed),
        queue_mb_now = %mb(backlog_now),
        queue_mb_peak = %mb(backlog_peak),
        writers_pacing_now = pacing,
        worker_waits = %COUNTS.backpressure_waits.text(),
        writes = %COUNTS.write.text(),
        get_cached_blob = %COUNTS.get_blob.text(),
        reads = %COUNTS.read.text(),
        create_with_blob = %by_kind(&COUNTS.with_blob),
        create_without = %by_kind(&COUNTS.without),
        blob_mb = %blob_mb,
        "pipeline blobs since the start: pipelines created with their blob and made without one (no entry \
         on disk, a damaged entry, or a blob the host refused, by result code), entries written by the writer \
         threads and their MB, entries not written as their queue was full, their queue now and at most (entries \
         and MB), whether pipeline workers wait for room now and their waits, and the times: writes, \
         GetCachedBlob, reads, creation with a blob and without by kind, and the MB of the blobs created with by \
         kind"
    );
}

/// The diagnostics report's line (`copystat`).
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    say("the diagnostics report");
}
