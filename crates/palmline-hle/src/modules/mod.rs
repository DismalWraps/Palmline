//! Implementations, one module per area of the console API.
//!
//! Adding an API: write an `extern "system"` function named exactly like
//! the import, then list it with `hle_export!` in the module's `module()`.
//! Run `palmline census` over your titles to see what is still missing.
//!
//! Planned areas (driven by census results, not by completeness):
//! `file` (package paths), `thread` (TLS callbacks for title threads),
//! `xaudio2`, `xstore` stubs.

pub mod achievements;
pub mod apu;
pub mod audio;
pub mod bink;
pub mod d3d12x;
pub mod display;
pub mod dsp;
pub mod dstorage;
pub mod files;
pub mod gameinput;
pub mod kernel;
pub mod lifecycle;
pub mod media;
pub mod net;
pub mod placement;
pub(crate) mod silent_audio;
pub mod speech;
pub mod storage;
pub mod theme;
pub mod waits;
pub mod xasync;
pub mod xg;
pub mod xgame;
pub mod xgameruntime;
pub mod xgamesave;
pub mod xgameui;
pub mod xmem;
pub mod xnetworking;
pub mod xpackage;
pub mod xstore;
pub mod xsystem;
pub mod xuser;

use crate::HleModule;

pub(crate) fn all() -> Vec<HleModule> {
    all_with(xmem::report_title_memory())
}

/// The modules; the title's `VirtualFree` is hooked only when it is told its
/// own memory (`title_memory`, `PALMLINE_TITLE_MEMORY=title`).
pub(crate) fn all_with(title_memory: bool) -> Vec<HleModule> {
    let mut all = vec![
        kernel::module(),
        xgameruntime::module(),
        gameinput::module(),
        d3d12x::module(),
        audio::module(),
        dsp::module(),
        xg::module(),
        apu::module(),
        media::module(),
        dstorage::module(),
        files::module(),
        lifecycle::module(),
        net::module(),
        placement::module(),
        waits::module(),
        xmem::module(),
        xsystem::module(),
    ];
    if title_memory {
        // First, not last: `registry::lookup` takes the first module that
        // serves the DLL and exports the name, and `kernel` serves the memory
        // API set and exports `VirtualFree` as a pass-through. Appended, this
        // hook would never be bound, and a released reservation would be left
        // to the 250 ms walk — the same-base reuse race it exists to prevent.
        all.insert(0, xmem::release_module());
    }
    all
}
