//! Loading a prepared image as a real Windows module and binding it.

use std::collections::HashSet;
use std::ffi::{CString, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use anyhow::{Context, Result, bail};
use palmline_pe::{ImageInfo, ImportSymbol};
use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};

use crate::thunks::{ImportSite, ThunkBlock, UnimplementedPolicy};
use crate::{
    DLL_PROCESS_ATTACH, DLL_PROCESS_DETACH, ImportResolver, PreparedImage, Provenance, Resolution,
    prepare_owned,
};

/// A title image mapped into this process. A clone names the same mapping
/// (no reference of its own): unload one copy only.
#[derive(Debug, Clone)]
pub struct LoadedImage {
    module: HMODULE,
    path: PathBuf,
    info: ImageInfo,
}

// SAFETY: HMODULE is a process-wide handle (the base address); using it from
// any thread is fine.
unsafe impl Send for LoadedImage {}
// SAFETY: as above; `LoadedImage` has no interior mutability.
unsafe impl Sync for LoadedImage {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingImport {
    pub dll: String,
    pub symbol: String,
}

/// Outcome of [`LoadedImage::bind_imports`].
#[derive(Debug, Default, Clone)]
pub struct BindReport {
    pub hle: usize,
    pub host: usize,
    pub title: usize,
    pub missing: Vec<MissingImport>,
}

/// Writes the prepared copy into `dir` and maps it with the Windows loader.
///
/// `dir` receives derived game data, so it must be outside the repository.
pub fn load(prepared: &PreparedImage, dir: &Path) -> Result<LoadedImage> {
    palmline_core::ensure_outside_repo(dir)?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(prepared.file_name());
    write_if_changed(&path, &prepared.bytes)?;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is a NUL-terminated path. The image has no entry point
    // and no imports, so loading it runs no title code.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0) };
    if module.is_null() {
        bail!(
            "LoadLibraryExW({}) failed: {}{}",
            path.display(),
            std::io::Error::last_os_error(),
            if prepared.info.has_relocations {
                ""
            } else {
                " (image has no relocations; its preferred base may be taken)"
            }
        );
    }
    let loaded = LoadedImage {
        module,
        path,
        info: prepared.info.clone(),
    };
    // A DLL indexes its TLS properly; only an exe assumes index 0.
    if !loaded.info.is_dll() {
        // SAFETY: just mapped, and no title code has run.
        unsafe { crate::tls::redirect(loaded.base(), &loaded.info) }?;
    }
    tracing::debug!(
        base = format_args!("{:#x}", loaded.base()),
        preferred = format_args!("{:#x}", loaded.info.image_base),
        path = %loaded.path.display(),
        "image mapped"
    );
    crate::threads::mapped(&loaded);
    Ok(loaded)
}

/// Maps the DLLs the title ships in `title_dir` that `main` imports,
/// directly or through each other, in initialisation order (dependencies
/// first). Only DLL names `wanted` accepts are considered, so DLLs the host
/// or our runtime provide stay with them. Imports are not bound.
pub fn load_title_dlls(
    main: &ImageInfo,
    title_dir: &Path,
    cache_dir: &Path,
    wanted: &dyn Fn(&str) -> bool,
) -> Result<Vec<(String, LoadedImage)>> {
    let mut loaded = Vec::new();
    let title_dir = canonical_title_dir(title_dir);
    let dirs = (title_dir.as_path(), cache_dir);
    map_imports(main, dirs, wanted, &mut HashSet::new(), &mut loaded)?;
    Ok(loaded)
}

/// Maps the DLL `name` from `title_dir` like [`load_title_dlls`] does, with
/// the title DLLs it imports (dependencies first, `name` last); empty if
/// `wanted` refuses it or the folder has no such file. For DLLs a title
/// loads itself; `wanted` must refuse those already mapped.
pub fn load_title_dll(
    name: &str,
    title_dir: &Path,
    cache_dir: &Path,
    wanted: &dyn Fn(&str) -> bool,
) -> Result<Vec<(String, LoadedImage)>> {
    let mut loaded = Vec::new();
    let title_dir = canonical_title_dir(title_dir);
    let dirs = (title_dir.as_path(), cache_dir);
    map_dll(name, dirs, wanted, &mut HashSet::new(), &mut loaded)?;
    Ok(loaded)
}

fn map_imports(
    info: &ImageInfo,
    dirs: (&Path, &Path),
    wanted: &dyn Fn(&str) -> bool,
    seen: &mut HashSet<String>,
    loaded: &mut Vec<(String, LoadedImage)>,
) -> Result<()> {
    for module in info.imports.iter().chain(&info.delay_imports) {
        map_dll(&module.dll, dirs, wanted, seen, loaded)?;
    }
    Ok(())
}

/// The canonical title folder, resolved once per entry point so that
/// [`map_dll`] can check each file against it without re-resolving.
fn canonical_title_dir(title_dir: &Path) -> PathBuf {
    std::fs::canonicalize(title_dir).unwrap_or_else(|_| title_dir.to_path_buf())
}

/// The flat file name in the title folder that `name` refers to,
/// lowercased, or `None` if `name` is a path rather than a file name.
///
/// Title DLLs sit beside the executable: PE import names are bare file
/// names, and `LoadLibrary` names reach us already stripped to theirs.
/// Anything with a separator, a drive prefix, a trailing dot or space,
/// or a `.`/`..` component other than a leading `./` is not a title DLL,
/// so a crafted import
/// cannot escape the folder or defeat the `seen` guard in [`map_dll`]
/// with spellings like `./a.dll` beside `a.dll`.
fn normalize_title_dll_name(name: &str) -> Option<String> {
    let mut name = name;
    while let Some(rest) = name.strip_prefix("./").or_else(|| name.strip_prefix(".\\")) {
        name = rest;
    }
    if name.is_empty() || name == "." || name == ".." || name.ends_with(['.', ' ']) {
        return None;
    }
    if name.bytes().any(|b| matches!(b, b'/' | b'\\' | b':')) {
        return None;
    }
    Some(name.to_ascii_lowercase())
}

/// The file that `name` (from [`normalize_title_dll_name`]) names in the
/// canonical title folder `title_dir`, or `None` if there is none.
///
/// `title_dir` was canonicalized once by the entry points. A file that
/// resolves outside it (a symlink) is not a title DLL: it is skipped like
/// a missing one instead of failing the whole load, so a staged or shared
/// DLL library cannot keep the title from starting. A file deleted since
/// the `is_file` check is missing the same way.
fn title_dll_file(title_dir: &Path, name: &str) -> Result<Option<PathBuf>> {
    let path = title_dir.join(name);
    if !path.is_file() {
        return Ok(None);
    }
    let canonical = match std::fs::canonicalize(&path) {
        Ok(canonical) => canonical,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("resolving {}", path.display())),
    };
    if !canonical.starts_with(title_dir) {
        tracing::warn!(
            path = %path.display(),
            title_dir = %title_dir.display(),
            "title DLL resolves outside the title folder, skipped"
        );
        return Ok(None);
    }
    Ok(Some(path))
}

fn map_dll(
    name: &str,
    dirs: (&Path, &Path),
    wanted: &dyn Fn(&str) -> bool,
    seen: &mut HashSet<String>,
    loaded: &mut Vec<(String, LoadedImage)>,
) -> Result<()> {
    let Some(name) = normalize_title_dll_name(name) else {
        return Ok(());
    };
    if !seen.insert(name.clone()) || !wanted(&name) {
        return Ok(());
    }
    let Some(path) = title_dll_file(dirs.0, &name)? else {
        return Ok(());
    };
    let original = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    // The read buffer is patched in place and let go before the imports are
    // mapped (vanya890, larpcity/larp b201220).
    let prepared = prepare_owned(original).with_context(|| format!("preparing {}", path.display()))?;
    let image = load(&prepared, dirs.1).with_context(|| format!("loading {}", path.display()))?;
    drop(prepared);
    map_imports(&image.info, dirs, wanted, seen, loaded)?;
    loaded.push((name, image));
    Ok(())
}

/// Resolves through `inner`, then through the exports of the title's DLLs.
pub struct WithTitleDlls<'a> {
    pub inner: &'a dyn ImportResolver,
    pub dlls: &'a [(String, LoadedImage)],
}

impl ImportResolver for WithTitleDlls<'_> {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        let found = self.inner.resolve(dll, symbol);
        if found != Resolution::Missing {
            return found;
        }
        self.dlls
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(dll))
            .and_then(|(_, image)| image.export_symbol(symbol))
            .map_or(Resolution::Missing, |address| Resolution::Found {
                address,
                provenance: Provenance::Title,
            })
    }
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<()> {
    if holds(path, bytes) {
        return Ok(());
    }
    publish(path, bytes, PUBLISH_PATIENCE)
}

/// Whether the file at `path` holds exactly `bytes`.
fn holds(path: &Path, bytes: &[u8]) -> bool {
    std::fs::read(path).is_ok_and(|existing| existing == bytes)
}

/// How long [`publish`] keeps trying to move a refused staging file: a virus
/// scanner holds a file just written for a moment, and Windows refuses its
/// rename until the scan ends.
const PUBLISH_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

/// `<file-name>.<pid>.tmp` next to `path`: two starts of the runtime that
/// prepare the same image (a double click, the launcher beside a script, a
/// leftover instance) each stage into a file of their own, so neither
/// truncates the other's. The pid is appended to the whole file name, so
/// `image.dll` and `image.exe` never share a staging file.
fn staging_path(path: &Path, pid: u32) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy());
    path.with_file_name(format!("{}.{pid}.tmp", name.unwrap_or_default()))
}

/// Whether a refused rename is worth trying again: access denied or a
/// sharing violation, what a scanner's hold on the staging file gives.
fn held(error: &std::io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32)) || error.kind() == std::io::ErrorKind::PermissionDenied
}

/// Stages `bytes` in [`staging_path`] and renames it over `path`. A rename
/// refused while the file is held is tried again for up to `patience`, then
/// the staged bytes are copied over `path` instead. The staging file is
/// removed on every way out. If `path` ends up holding exactly `bytes`
/// (another start published the same image first and may run from it), that
/// copy is accepted.
fn publish(path: &Path, bytes: &[u8], patience: std::time::Duration) -> Result<()> {
    let tmp = staging_path(path, std::process::id());
    let result = std::fs::write(&tmp, bytes)
        .with_context(|| format!("writing {}", tmp.display()))
        .and_then(|()| move_into_place(&tmp, path, patience));
    let _ = std::fs::remove_file(&tmp);
    match result {
        Ok(()) => Ok(()),
        Err(_) if holds(path, bytes) => Ok(()),
        Err(error) => Err(error),
    }
}

/// [`publish`]'s move of `tmp` to `path`, with its retries and the copy.
fn move_into_place(tmp: &Path, path: &Path, patience: std::time::Duration) -> Result<()> {
    let began = std::time::Instant::now();
    let mut pause = std::time::Duration::from_millis(50);
    loop {
        let error = match std::fs::rename(tmp, path) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        if !held(&error) || holds(path, &std::fs::read(tmp).unwrap_or_default()) {
            return Err(error).with_context(|| format!("renaming to {}", path.display()));
        }
        if began.elapsed() >= patience {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "preparing the title image: the rename stayed refused (a virus scanner's hold?); copying the bytes instead"
            );
            return std::fs::copy(tmp, path)
                .map(|_| ())
                .with_context(|| format!("renaming to {} was refused ({error}); copying", path.display()));
        }
        std::thread::sleep(pause.min(patience.saturating_sub(began.elapsed())));
        pause = (pause * 2).min(std::time::Duration::from_secs(1));
    }
}

impl LoadedImage {
    pub fn base(&self) -> usize {
        self.module as usize
    }

    /// Parsed from the original image (imports, entry point, TLS callbacks).
    pub fn info(&self) -> &ImageInfo {
        &self.info
    }

    /// Address of an export of the image, if it has one by that name.
    pub fn export(&self, name: &str) -> Option<usize> {
        let name = CString::new(name).ok()?;
        // SAFETY: valid module handle and NUL-terminated name.
        unsafe { GetProcAddress(self.module, name.as_ptr().cast()) }
            .map(|f| f as *const () as usize)
    }

    /// Address of an export, by name or ordinal.
    pub fn export_symbol(&self, symbol: &ImportSymbol) -> Option<usize> {
        match symbol {
            ImportSymbol::Name { name, .. } => self.export(name),
            // SAFETY: MAKEINTRESOURCE-style ordinal lookup on a valid module.
            ImportSymbol::Ordinal(o) => unsafe { GetProcAddress(self.module, *o as usize as _) }
                .map(|f| f as *const () as usize),
        }
    }

    /// Fills every IAT slot of the image.
    ///
    /// Each import goes to `resolver`; whatever it cannot resolve gets an
    /// unimplemented-import stub that behaves according to `policy`.
    pub fn bind_imports(
        &self,
        resolver: &dyn ImportResolver,
        policy: UnimplementedPolicy,
    ) -> Result<BindReport> {
        let mut report = BindReport::default();
        let mut slots: Vec<(u32, usize)> = Vec::with_capacity(self.info.import_count());
        let mut unresolved: Vec<(u32, &str, &ImportSymbol)> = Vec::new();

        // Delay-load slots are bound eagerly too, so the title's own
        // delay-load helper (which would ask the host) never runs.
        for module in self.info.imports.iter().chain(&self.info.delay_imports) {
            for entry in &module.entries {
                match resolver.resolve(&module.dll, &entry.symbol) {
                    Resolution::Found {
                        address,
                        provenance,
                    } => {
                        match provenance {
                            Provenance::Hle => report.hle += 1,
                            Provenance::Host => report.host += 1,
                            Provenance::Title => report.title += 1,
                        }
                        slots.push((entry.iat_slot_rva, address));
                    }
                    Resolution::Missing => {
                        unresolved.push((entry.iat_slot_rva, &module.dll, &entry.symbol));
                    }
                }
            }
        }

        if !unresolved.is_empty() {
            let mut block = ThunkBlock::new(unresolved.len())?;
            for (slot, dll, symbol) in unresolved {
                let site: &'static ImportSite = Box::leak(Box::new(ImportSite {
                    dll: dll.to_owned(),
                    symbol: symbol.to_string(),
                    policy,
                    calls: AtomicU64::new(0),
                }));
                slots.push((slot, block.emit(site)?));
                report.missing.push(MissingImport {
                    dll: site.dll.clone(),
                    symbol: site.symbol.clone(),
                });
            }
            block.seal()?;
        }

        self.write_slots(&slots)?;
        Ok(report)
    }

    /// The IAT slot (RVA) of the import of a DLL whose name holds `dll`
    /// (any case) and whose symbol name holds `symbol`, and the address it
    /// was bound to; None if the image has no such import.
    pub fn bound_import(&self, dll: &str, symbol: &str) -> Option<(u32, usize)> {
        let dll = dll.to_ascii_lowercase();
        let entry = self
            .info
            .imports
            .iter()
            .filter(|m| m.dll.to_ascii_lowercase().contains(&dll))
            .flat_map(|m| &m.entries)
            .find(|e| matches!(&e.symbol, ImportSymbol::Name { name, .. } if name.contains(symbol)))?;
        let slot = (self.base() + entry.iat_slot_rva as usize) as *const u64;
        // SAFETY: the parser only yields slots inside the image, which are
        // readable once mapped.
        Some((entry.iat_slot_rva, unsafe { slot.read_volatile() } as usize))
    }

    /// Puts `hook` in the IAT slot [`Self::bound_import`] finds, once
    /// imports are bound; returns what the slot held (the function to call
    /// on). None if the image has no such import. The title must not run
    /// yet.
    pub fn hook_import(&self, dll: &str, symbol: &str, hook: usize) -> Result<Option<usize>> {
        let Some((rva, original)) = self.bound_import(dll, symbol) else {
            return Ok(None);
        };
        self.write_slots(&[(rva, hook)])?;
        Ok(Some(original))
    }

    fn in_code(&self, rva: u32, len: u32) -> Option<bool> {
        const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
        let end = rva.checked_add(len)?;
        self.info
            .sections
            .iter()
            .find(|section| {
                let section_end = section.rva.checked_add(section.virtual_size);
                rva >= section.rva && section_end.is_some_and(|section_end| end <= section_end)
            })
            .map(|section| section.characteristics & SCN_MEM_EXECUTE != 0)
    }

    /// Whether the `len` bytes at the address `at` lie in one of the image's
    /// code sections.
    pub(crate) fn holds_code(&self, at: usize, len: u32) -> bool {
        at.checked_sub(self.base())
            .and_then(|rva| u32::try_from(rva).ok())
            .is_some_and(|rva| self.in_code(rva, len) == Some(true))
    }

    fn pointer_slot(&self, rva: u32) -> Result<*mut usize, SlotError> {
        if !rva
            .checked_add(8)
            .is_some_and(|end| end <= self.info.size_of_image)
        {
            return Err(SlotError::OutsideImage { rva });
        }
        if !rva.is_multiple_of(8) {
            return Err(SlotError::Misaligned { rva });
        }
        if self.in_code(rva, 8) != Some(false) {
            return Err(SlotError::NotData { rva });
        }
        Ok((self.base() + rva as usize) as *mut usize)
    }

    /// The address of the code at `rva`, in a code section.
    pub fn code_address(&self, rva: u32) -> Result<usize, SlotError> {
        if rva >= self.info.size_of_image {
            return Err(SlotError::OutsideImage { rva });
        }
        if self.in_code(rva, 1) != Some(true) {
            return Err(SlotError::NotCode { rva });
        }
        Ok(self.base() + rva as usize)
    }

    /// The pointer in the slot at `rva`, read before a hook is placed there.
    ///
    /// # Safety
    /// No title thread runs yet, and the slot's page is readable.
    pub unsafe fn read_pointer(&self, rva: u32) -> Result<usize, SlotError> {
        let slot = self.pointer_slot(rva)?;
        Ok(unsafe { slot.read_volatile() })
    }

    /// Puts `pointer` in the slot at `rva`, for a hook placed before the
    /// title runs.
    ///
    /// # Safety
    /// No title thread runs yet.
    pub unsafe fn write_pointer(&self, rva: u32, pointer: usize) -> Result<(), SlotError> {
        let slot = self.pointer_slot(rva)?;
        unsafe { write_slot(slot, rva, pointer) }
    }

    /// Protects and restores each slot on its own: import tables can sit in
    /// sections with different protections (delay-load tables in `.didat`).
    fn write_slots(&self, slots: &[(u32, usize)]) -> Result<()> {
        for &(rva, address) in slots {
            let slot = (self.base() + rva as usize) as *mut u64;
            let mut old = 0;
            // SAFETY: the parser only yields slots inside the image.
            if unsafe { VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &mut old) } == 0 {
                bail!(
                    "VirtualProtect(IAT slot {rva:#x}) failed: {}",
                    std::io::Error::last_os_error()
                );
            }
            // SAFETY: inside the image, now writable, 8-byte aligned by the PE format.
            unsafe { slot.write_volatile(address as u64) };
            let mut ignored = 0;
            // SAFETY: restoring the protection we just changed.
            unsafe { VirtualProtect(slot as *const c_void, 8, old, &mut ignored) };
        }
        Ok(())
    }

    /// Calls the image's TLS callbacks with `reason` (e.g. `DLL_PROCESS_ATTACH`).
    ///
    /// # Safety
    /// Runs title code. Imports must be bound first.
    pub unsafe fn run_tls_callbacks(&self, reason: u32) {
        // SAFETY: forwarded from the caller.
        unsafe { self.tls_callbacks(reason, std::ptr::null_mut()) }
    }

    /// # Safety
    /// See [`Self::run_tls_callbacks`].
    unsafe fn tls_callbacks(&self, reason: u32, reserved: *mut c_void) {
        let Some(tls) = &self.info.tls else { return };
        for &rva in &tls.callback_rvas {
            type TlsCallback = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);
            // SAFETY: the RVA came from the image's own TLS directory.
            let callback: TlsCallback = unsafe { std::mem::transmute(self.base() + rva as usize) };
            // SAFETY: the caller guarantees imports are bound.
            unsafe { callback(self.module, reason, reserved) };
        }
    }

    /// Initialises a DLL as the Windows loader would: its TLS callbacks,
    /// then `DllMain(DLL_PROCESS_ATTACH)`. From then on it hears of every
    /// thread start and end (see `threads`).
    ///
    /// # Safety
    /// Runs title code. Imports must be bound first, and the DLLs this one
    /// depends on attached.
    pub unsafe fn attach(&self) -> Result<()> {
        // SAFETY: forwarded from the caller.
        if unsafe { self.notify(DLL_PROCESS_ATTACH, true, std::ptr::null_mut()) } == Some(0) {
            bail!("DllMain returned FALSE");
        }
        crate::threads::attached(self.base());
        Ok(())
    }

    /// `DLL_PROCESS_DETACH` as `FreeLibrary` sends it (TLS callbacks, then
    /// `DllMain`); the image hears of no more threads.
    ///
    /// # Safety
    /// Runs title code. The image must have been attached (or its attach
    /// failed), and no other thread may be using it.
    pub unsafe fn detach(&self) {
        crate::threads::detached(self.base());
        // SAFETY: forwarded from the caller.
        unsafe { self.notify(DLL_PROCESS_DETACH, true, std::ptr::null_mut()) };
    }

    /// Runs the image's TLS callbacks with `reason`, then, if `dll_main` and
    /// the image is a DLL with an entry point, its `DllMain`, whose result
    /// is returned. `reserved` is the entry points' third argument.
    ///
    /// # Safety
    /// Runs title code. Imports must be bound first.
    pub(crate) unsafe fn notify(
        &self,
        reason: u32,
        dll_main: bool,
        reserved: *mut c_void,
    ) -> Option<i32> {
        // SAFETY: forwarded from the caller.
        unsafe { self.tls_callbacks(reason, reserved) };
        if !dll_main || !self.info.is_dll() || self.info.entry_rva == 0 {
            return None;
        }
        type DllMain = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> i32;
        // SAFETY: the entry RVA came from the original image header.
        let main: DllMain =
            unsafe { std::mem::transmute(self.base() + self.info.entry_rva as usize) };
        // SAFETY: forwarded from the caller.
        Some(unsafe { main(self.module, reason, reserved) })
    }

    /// Starts the title: on a new thread with the stack size from the image
    /// header, attaches `dlls` in order (see [`Self::attach`]), runs the
    /// image's TLS callbacks (`DLL_PROCESS_ATTACH`), then its original entry
    /// point. `on_start` runs first on that thread, before any title code.
    /// Returns the thread so the caller can join it.
    ///
    /// # Safety
    /// Runs title code. Imports of the image and of `dlls` must be bound.
    pub unsafe fn spawn_main(
        self: Arc<Self>,
        dlls: Vec<(String, LoadedImage)>,
        on_start: fn(),
    ) -> Result<std::thread::JoinHandle<Result<u32>>> {
        if self.info.entry_rva == 0 {
            bail!("image has no entry point");
        }
        let stack = usize::try_from(self.info.stack_reserve)
            .unwrap_or(usize::MAX)
            .max(1 << 20);
        std::thread::Builder::new()
            .name("title-main".into())
            .stack_size(stack)
            .spawn(move || {
                on_start();
                #[cfg(feature = "diagnostics")]
                crate::tls_watch::arm_this_thread();
                for (name, dll) in &dlls {
                    // SAFETY: forwarded from the caller of `spawn_main`.
                    unsafe { dll.attach() }.with_context(|| format!("attaching {name}"))?;
                }
                // SAFETY: forwarded from the caller of `spawn_main`.
                unsafe { self.run_tls_callbacks(DLL_PROCESS_ATTACH) };
                crate::threads::attached(self.base());
                type Entry = unsafe extern "system" fn(*mut c_void) -> u32;
                // SAFETY: the entry RVA came from the original image header.
                let entry: Entry =
                    unsafe { std::mem::transmute(self.base() + self.info.entry_rva as usize) };
                // SAFETY: forwarded from the caller of `spawn_main`.
                Ok(unsafe { entry(std::ptr::null_mut()) })
            })
            .context("spawning title main thread")
    }

    /// Unmaps the image.
    ///
    /// # Safety
    /// No title code may be running or run later, and no pointer into the
    /// image may be used afterwards.
    pub unsafe fn unload(self) {
        crate::threads::unmapped(self.base());
        // SAFETY: guaranteed by the caller.
        unsafe { FreeLibrary(self.module) };
    }
}

/// Why an address in an image could not be used for a hook.
#[derive(Debug, thiserror::Error)]
pub enum SlotError {
    #[error("{rva:#x} is outside the image")]
    OutsideImage { rva: u32 },
    #[error("the pointer slot at {rva:#x} is not 8-byte aligned")]
    Misaligned { rva: u32 },
    #[error("the pointer slot at {rva:#x} is not in a data section")]
    NotData { rva: u32 },
    #[error("{rva:#x} is not in a code section")]
    NotCode { rva: u32 },
    #[error("the page of the slot at {rva:#x} could not be made writable: {error}")]
    Unwritable { rva: u32, error: std::io::Error },
}

unsafe fn write_slot(slot: *mut usize, rva: u32, value: usize) -> Result<(), SlotError> {
    let mut old = 0;
    if unsafe { VirtualProtect(slot as *const c_void, 8, PAGE_READWRITE, &mut old) } == 0 {
        return Err(SlotError::Unwritable {
            rva,
            error: std::io::Error::last_os_error(),
        });
    }
    unsafe { slot.write_volatile(value) };
    let mut ignored = 0;
    unsafe { VirtualProtect(slot as *const c_void, 8, old, &mut ignored) };
    Ok(())
}

#[cfg(test)]
mod publish_tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{publish, staging_path, write_if_changed};

    fn tmp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "palmline-loader-publish-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pattern(seed: u8, len: usize) -> Vec<u8> {
        (0..len).map(|i| seed.wrapping_add(i as u8)).collect()
    }

    fn staging_files(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn a_written_image_holds_its_bytes_and_leaves_no_staging_file() {
        let dir = tmp_dir("bytes");
        let path = dir.join("image.dll");
        let bytes = pattern(7, 4096);
        write_if_changed(&path, &bytes).unwrap();
        write_if_changed(&path, &bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let changed = pattern(9, 4096);
        write_if_changed(&path, &changed).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), changed);
        assert!(staging_files(&dir).is_empty(), "{:?}", staging_files(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_staging_name_is_the_whole_file_name_and_the_process() {
        let dll = staging_path(Path::new("image.dll"), 42);
        assert_eq!(dll, PathBuf::from("image.dll.42.tmp"));
        assert_ne!(dll, staging_path(Path::new("image.exe"), 42));
        assert_ne!(dll, staging_path(Path::new("image.dll"), 43));
    }

    /// The old staging name was `image.tmp` for every start: another start's
    /// staging file must be left alone.
    #[test]
    fn another_starts_staging_file_is_left_alone() {
        let dir = tmp_dir("neighbour");
        let neighbour = dir.join("image.tmp");
        std::fs::write(&neighbour, b"other start, mid-write").unwrap();
        let path = dir.join("image.dll");
        let bytes = pattern(3, 4096);
        write_if_changed(&path, &bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read(&neighbour).unwrap(), b"other start, mid-write");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failed_publish_removes_its_staging_file() {
        let dir = tmp_dir("fails");
        let path = dir.join("image.dll");
        // A folder at the destination: the rename and the copy both fail.
        std::fs::create_dir(&path).unwrap();
        publish(&path, &pattern(1, 4096), Duration::from_millis(200)).unwrap_err();
        assert!(staging_files(&dir).is_empty(), "{:?}", staging_files(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A destination another start has open (as a mapped image is) cannot be
    /// replaced: with the same bytes that is the image wanted, with others an
    /// error.
    #[test]
    fn a_destination_in_use_is_taken_only_with_the_same_bytes() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tmp_dir("in-use");
        let path = dir.join("image.dll");
        let bytes = pattern(5, 4096);
        std::fs::write(&path, &bytes).unwrap();
        // Shared for reading only: no rename, no write while it is open.
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        publish(&path, &bytes, Duration::from_millis(200)).unwrap();
        publish(&path, &pattern(6, 4096), Duration::from_millis(200)).unwrap_err();
        drop(open);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(staging_files(&dir).is_empty(), "{:?}", staging_files(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A staging file held for a moment (as by a virus scanner) is moved once
    /// the hold ends.
    #[test]
    fn a_rename_refused_for_a_moment_is_tried_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tmp_dir("held");
        let path = dir.join("image.dll");
        let bytes = pattern(8, 4096);
        std::fs::write(&path, pattern(2, 4096)).unwrap();
        // The destination held without delete sharing for 300 ms.
        let hold = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(hold);
        });
        publish(&path, &bytes, Duration::from_secs(5)).unwrap();
        release.join().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(staging_files(&dir).is_empty(), "{:?}", staging_files(&dir));
        std::fs::remove_dir_all(&dir).ok();
    }
}
