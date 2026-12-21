//! Intel Arc cards: which kind the host's card is ([`Card`], by its maker and its name), and the
//! guards against the device losses Arc cards had that default by it. First rebuilt from
//! TrustNo1's Darner build "rel10-diag-1204" (`DARNER_COMMAND_MEMORY`, `DARNER_ALLOCATOR_TRIM`,
//! `DARNER_DEPTH_MESH`), whose source was not published, from what that build says of them;
//! checked against and completed from the source of his build rel14b (Intel Arc B580 fixes and
//! XeSS; `DARNER_LIST_CUT`, `DARNER_MESH_REST`). The mesh programs' exact counts are
//! `palmline_shader::emit::mesh_counts`, the translator's other Intel switches beside it.
//! GPL-3.0.
//!
//! - `PALMLINE_COMMAND_MEMORY` ([`command_memory_kept`]): the D3D12 lists the title's draws
//!   were recorded into are never released, on an Arc card.
//! - `PALMLINE_DEPTH_MESH` ([`depth_mesh_left_out`]): mesh draws with no colour target are
//!   not issued on an Arc card that is not of the B-series.
//! - `PALMLINE_LIST_CUT` ([`list_cut_units`]): a title list's recording goes on in another
//!   host list before it would run past its allocator's first 64 KiB of command memory, on an
//!   Arc card.
//! - `PALMLINE_MESH_REST` ([`mesh_rest_on`]): no mesh pipeline stays bound behind its draws,
//!   on an Intel card (`crate::mesh_rest`).
//! - `PALMLINE_EXPOSURE_BARRIER` ([`exposure_barrier_on`]): a UAV barrier before every dispatch
//!   of a listed compute program, on an Intel card (`crate::exposure_barrier`).
//! - No variable: a colour target with write mask 0 blends as a no-op on an Intel card under
//!   Windows ([`intel_windows`], `crate::pipeline::host`'s `host_blend_for`).
//! - `DARNER_ALLOCATOR_TRIM`'s rule (an Arc B-series card loses its device when command
//!   allocators are released while lists run, so none is taken anew) holds on every card
//!   here: `crate::allocators` resets its allocators and keeps them, and never releases one.
//!
//! On any other card maker's card all of them are off unless their variables are set.
//!
//! A discrete Arc card under Windows without GPU_UPLOAD heaps (Resizable BAR off, or Windows
//! before 11 24H2; [`lacks_gpu_upload`]) is warned of once and takes leaner defaults: lists
//! cut at [`LIST_CUT_ARC_NO_UPLOAD`] units and `PALMLINE_COMMAND_MEMORY` off. In testers'
//! reports 21 of 29 Arc runs without such heaps ended on a host list that did not close
//! (0x8007000E), 6 of 40 with them.
//!
//! A host list's close that fails out of memory on an Intel card with ray tracing on, with
//! GPU_UPLOAD heaps, names ray tracing as its likely cause and how to turn it off
//! ([`close_failure_cause`]) in place of "a command recorded into it was invalid". On Arc
//! A770 cards 10 of 13 testers' runs with ray tracing on ended so, every one 10 to 300 ms
//! after the first dispatch of the ray-traced light in the world (the first frame with it),
//! with GPU_UPLOAD heaps, and none of them reached a minute in the world; the B580 and B570
//! ran with it. The session is not carried on without ray tracing there: a list that did not
//! close holds the title's commands of its part of a frame, which cannot be recorded again,
//! and running the frame without them could leave the title waiting or lose the device.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;

/// Intel's PCI vendor id (DXGI `VendorId`).
pub(crate) const INTEL: u32 = 0x8086;

/// What the Arc guards know of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Card {
    /// Another maker's.
    Other,
    /// Intel's, not named Arc (UHD, Iris Xe).
    Intel,
    /// An Intel Arc card not of the B-series: the A-series (A310 to A770, A-series Pro) and the
    /// processors' Arc graphics named without a B.
    Arc,
    /// An Intel Arc B-series card (B570, B580, Pro B50, Pro B60).
    ArcB,
}

/// What the names of Arc B-series cards hold (lower case): "Intel(R) Arc(TM) B580 Graphics",
/// "Intel(R) Arc(TM) Pro B60 Graphics". Darner's build tells them apart by the same four.
const B_SERIES: [&str; 4] = ["arc(tm) b", "arc b", "arc(tm) pro b", "arc pro b"];

/// Whether `name` (lower case) holds `prefix` (one of [`B_SERIES`]) followed by a digit: "arc
/// b580", not "arc bridge". As TrustNo1's Darner build rel14b (`battlemage_name`) tells them.
fn b_series_at(name: &str, prefix: &str) -> bool {
    name.match_indices(prefix).any(|(at, _)| name[at + prefix.len()..].starts_with(|c: char| c.is_ascii_digit()))
}

/// What the names of the discrete Arc A-series cards hold (lower case): "Intel(R) Arc(TM) A770
/// Graphics", "Intel(R) Arc(TM) Pro A60 Graphics". Not the processors' Arc graphics ("Arc(TM)
/// 140V", "Arc(TM) Graphics"), which have no letter before their number.
const A_SERIES: [&str; 4] = ["arc(tm) a", "arc a", "arc(tm) pro a", "arc pro a"];

/// Whether a card named `name` (as DXGI describes it) is a discrete Arc A-series card
/// ([`A_SERIES`] followed by a digit).
fn a_series_named(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    A_SERIES.iter().any(|p| b_series_at(&name, p))
}

/// Whether the host's card is a discrete Intel Arc A-series card: Intel's by its vendor id and
/// named as [`a_series_named`]. On such cards most runs with ray tracing lost a host command list
/// at its close in the first frames with ray-traced light (tester logs of 2026-12-21: 10 of 13
/// A770 runs), so ray tracing is off there unless asked for (`crate::rt::setup`). False before
/// [`set_card`].
pub(crate) fn a_series_card() -> bool {
    CARD.get().is_some_and(|c| c.0 == Card::Arc && c.2 == INTEL && a_series_named(&c.1))
}

impl Card {
    /// The kind of the card of PCI vendor `vendor` named `name` (as DXGI describes it): Intel's
    /// by its vendor id, Arc by "arc" in its name, B-series by [`B_SERIES`].
    pub(crate) fn of(vendor: u32, name: &str) -> Card {
        if vendor != INTEL {
            return Card::Other;
        }
        let name = name.to_ascii_lowercase();
        if !name.contains("arc") {
            Card::Intel
        } else if B_SERIES.iter().any(|b| b_series_at(&name, b)) {
            Card::ArcB
        } else {
            Card::Arc
        }
    }

    /// The card's kind in words, for the log.
    fn words(self) -> &'static str {
        match self {
            Card::Other => "not Intel's",
            Card::Intel => "Intel, not Arc",
            Card::Arc => "Intel Arc, not B-series",
            Card::ArcB => "Intel Arc B-series",
        }
    }
}

/// What the host device says of its card's memory, for the defaults ([`lacks_gpu_upload`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Memory {
    /// `D3D12_OPTIONS16.GPUUploadHeapSupported`: card memory the CPU maps (a large BAR on
    /// Windows 11 24H2 or later).
    pub(crate) gpu_upload: bool,
    /// The card shares the system's memory (the processors' graphics): no BAR to turn on.
    pub(crate) uma: bool,
}

/// The host's card: its kind, name and vendor id, and whether it lacks GPU_UPLOAD heaps
/// ([`set_card`]).
static CARD: OnceLock<(Card, String, u32, bool)> = OnceLock::new();

/// Takes the host's card, once, when the host device is made (`crate::host::device`), and
/// says which guards are on and why ([`log`]); a card that [`lacks_gpu_upload`] is warned of.
pub(crate) fn set_card(vendor: u32, name: &str, memory: Memory) {
    let card = Card::of(vendor, name);
    let lean = lacks_gpu_upload(card, memory, crate::host::on_wine());
    if CARD.set((card, name.to_owned(), vendor, lean)).is_ok() {
        // The translator's switches that default on for the B-series alone
        // (`PALMLINE_SIZE_UNIFORM`, `PALMLINE_INTEL_BARRIER_GROUP`).
        palmline_shader::emit::set_host_arc_b(card == Card::ArcB);
        if lean {
            tracing::warn!(
                adapter = %name,
                "{NO_GPU_UPLOAD}; leaner defaults taken: PALMLINE_LIST_CUT {LIST_CUT_ARC_NO_UPLOAD}, \
                 PALMLINE_COMMAND_MEMORY release (a value set by hand is kept)"
            );
        }
        log();
    }
}

/// The warning's words for an Arc card without GPU_UPLOAD heaps: the cause and the fix.
const NO_GPU_UPLOAD: &str = "Intel Arc card without GPU_UPLOAD heaps (Resizable BAR is off, or Windows is older \
    than 11 24H2): most such runs lose a host command list, out of memory at its close; turn Resizable BAR (ReBAR, with \
    Above 4G Decoding) on in the BIOS and update Windows";

/// Whether a card of kind `card` with `memory` takes the leaner defaults: an Arc card (A- or
/// B-series) of its own memory, under Windows' own driver, whose device offers no GPU_UPLOAD
/// heaps. Not the processors' Arc graphics (no BAR there) and not under Wine (another driver).
pub(crate) fn lacks_gpu_upload(card: Card, memory: Memory, wine: bool) -> bool {
    matches!(card, Card::Arc | Card::ArcB) && !memory.gpu_upload && !memory.uma && !wine
}

/// The likely cause and the fix that [`close_failure_cause`] names.
const RT_CLOSE: &str = "ray tracing on this Intel card: on such cards most runs with it lost a host command list at \
    its close in the first frames with ray-traced light; turn \"Ray tracing\" off under Settings in the launcher \
    (PALMLINE_BVH_BUILDER=0) and start again, the substitute light stands in for it";

/// The likely cause of a host list's close that failed with HRESULT `code`, for its failure line:
/// [`RT_CLOSE`] for E_OUTOFMEMORY on an Intel card (Arc or not) while the host's ray tracing is
/// on ([`rt_close_cause`]). `None` on another maker's card, with ray tracing off, for another
/// code, and on an Arc card without GPU_UPLOAD heaps, whose cause [`failure_hint`] names.
pub(crate) fn close_failure_cause(code: i32) -> Option<&'static str> {
    rt_close_cause(card(), lean(), crate::rt::on(), code).then_some(RT_CLOSE)
}

/// [`close_failure_cause`]'s rule for a card of kind `card`, `lean` ([`lacks_gpu_upload`]), with
/// ray tracing on or not, and the close's HRESULT `code`.
fn rt_close_cause(card: Option<Card>, lean: bool, rt_on: bool, code: i32) -> bool {
    matches!(card, Some(Card::Intel | Card::Arc | Card::ArcB)) && !lean && rt_on && code == crate::object::E_OUTOFMEMORY
}

/// The host's card's kind; `None` until [`set_card`].
fn card() -> Option<Card> {
    CARD.get().map(|c| c.0)
}

/// Whether the host's card takes the leaner defaults ([`lacks_gpu_upload`]); false before
/// [`set_card`].
fn lean() -> bool {
    CARD.get().is_some_and(|c| c.3)
}

/// What a host GPU failure's text gets on a card that [`lacks_gpu_upload`]: its likely cause
/// and fix, for the log's error line and the crash report the launcher reads; `""` on another.
pub(crate) fn failure_hint() -> String {
    if lean() { format!("; likely cause: {NO_GPU_UPLOAD}") } else { String::new() }
}

/// Whether the host's card is Intel's (Arc or not) on Windows' own D3D12, not under Wine:
/// Intel's Windows driver and compiler (`igc-default64.dll`), which the workarounds that name
/// it are for (larp #2246). False before [`set_card`]. As larpcity/larp 5c97e6e's
/// `host::is_intel` (gamingwithhomie), from the card [`set_card`] took.
pub(crate) fn intel_windows() -> bool {
    intel_windows_for(card(), crate::host::on_wine())
}

/// [`intel_windows`] of a card's kind, under Wine or not.
fn intel_windows_for(card: Option<Card>, wine: bool) -> bool {
    matches!(card, Some(Card::Intel | Card::Arc | Card::ArcB)) && !wine
}

/// Where a guard took its state from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetBy {
    /// Its variable.
    Variable,
    /// The card's kind ([`defaults`]).
    Card,
}

/// The guards' states by the card's kind alone (no variable set): `PALMLINE_COMMAND_MEMORY`
/// keeps on an Arc card (as Darner's build: not on Intel's other graphics),
/// `PALMLINE_DEPTH_MESH` leaves out on an Arc card not of the B-series, `PALMLINE_LIST_CUT`
/// cuts at 256 units on an Arc card, `PALMLINE_MESH_REST` rests on any Intel card. With
/// `lean` ([`lacks_gpu_upload`]) an Arc card keeps no command memory and cuts at
/// [`LIST_CUT_ARC_NO_UPLOAD`] units.
pub(crate) fn defaults(card: Card, lean: bool) -> Guards {
    let arc = matches!(card, Card::Arc | Card::ArcB);
    let lean = arc && lean;
    Guards {
        command_memory: arc && !lean,
        depth_mesh: card == Card::Arc,
        list_cut: match (arc, lean) {
            (true, true) => LIST_CUT_ARC_NO_UPLOAD,
            (true, false) => LIST_CUT_ARC,
            (false, _) => 0,
        },
        mesh_rest: card != Card::Other,
        exposure_barrier: card != Card::Other,
        intel_replacements: card != Card::Other,
    }
}

/// The states of the guards of this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Guards {
    pub(crate) command_memory: bool,
    pub(crate) depth_mesh: bool,
    /// Units at which a title list's recording is cut, 0 never ([`list_cut_units`]).
    pub(crate) list_cut: u64,
    pub(crate) mesh_rest: bool,
    pub(crate) exposure_barrier: bool,
    pub(crate) intel_replacements: bool,
}

/// [`list_cut_units`] on an Arc card unless asked otherwise.
const LIST_CUT_ARC: u64 = 256;

/// [`list_cut_units`] on an Arc card that [`lacks_gpu_upload`], unless asked otherwise: half
/// of [`LIST_CUT_ARC`], each list's recording well inside its allocator's first 64 KiB.
const LIST_CUT_ARC_NO_UPLOAD: u64 = 128;

/// What a value of `PALMLINE_COMMAND_MEMORY` means: `keep` (or `1`) kept, `release` (or `0`)
/// released as on other cards, any case; `None` for another.
pub(crate) fn command_memory_value(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "keep" | "1" => Some(true),
        "release" | "0" => Some(false),
        _ => None,
    }
}

/// What a value of `PALMLINE_DEPTH_MESH` means: `1` (or `skip`) not issued, `0` issued, any
/// case; `None` for another.
pub(crate) fn depth_mesh_value(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "skip" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// A guard's state: its variable's `value` read by `read` when it is one it takes, else
/// `default`.
fn state(value: Option<&str>, read: fn(&str) -> Option<bool>, default: bool) -> (bool, SetBy) {
    match value.and_then(read) {
        Some(on) => (on, SetBy::Variable),
        None => (default, SetBy::Card),
    }
}

/// A guard's state by its variable `name` and the host's card, read once the card is known
/// (off before, and not kept then).
fn guard(
    cell: &OnceLock<(bool, SetBy)>,
    name: &str,
    read: fn(&str) -> Option<bool>,
    pick: fn(Guards) -> bool,
) -> (bool, SetBy) {
    if let Some(s) = cell.get() {
        return *s;
    }
    let Some(card) = card() else {
        return (false, SetBy::Card);
    };
    *cell.get_or_init(|| state(std::env::var(name).ok().as_deref(), read, pick(defaults(card, lean()))))
}

/// `PALMLINE_COMMAND_MEMORY` (`keep` on, `release` off; unset: on for an Intel Arc card, off on
/// any other, Intel's UHD and Iris graphics too: Darner's build rel14b keeps it to Arc cards,
/// and this rebuild had it on any Intel card until it was read) and where it took that from:
/// host lists, their preludes and their lists behind
/// are never released. Where one would be (`crate::host::HostList`'s drop: the idle lists
/// beyond what `crate::list` keeps, a list whose submission did not run it, the host side of
/// a title list it destroys) the D3D12 lists are kept for the run ([`keep`]); and the idle
/// lists kept for reuse (`crate::list::recycle`) are not bounded, so lists go back to work
/// rather than pile up there. The command allocators they recorded from are never released on
/// any card (`crate::allocators`). Why: on an Intel Arc card the device was lost once command
/// memory the title's draws were recorded into was released (Darner's `DARNER_COMMAND_MEMORY`,
/// whose build says so; `=release` there as here: as on other cards). Costs the memory of the
/// lists kept; not measured here.
pub(crate) fn command_memory_from() -> (bool, SetBy) {
    static STATE: OnceLock<(bool, SetBy)> = OnceLock::new();
    guard(&STATE, "PALMLINE_COMMAND_MEMORY", command_memory_value, |g| g.command_memory)
}

/// [`command_memory_from`]'s state.
pub(crate) fn command_memory_kept() -> bool {
    command_memory_from().0
}

/// `PALMLINE_DEPTH_MESH` (`1` on, `0` off; unset: on for an Intel Arc card not of the
/// B-series, off on any other) and where it took that from: mesh draws with no colour target
/// (the title's shadow tiles), direct or indirect, are not issued (`crate::draw`'s
/// `depth_mesh_left_out`). Why: such a card loses its device in them (Darner's
/// `DARNER_DEPTH_MESH`, whose build says so). What it costs: the shadows those draws cast are
/// missing.
pub(crate) fn depth_mesh_from() -> (bool, SetBy) {
    static STATE: OnceLock<(bool, SetBy)> = OnceLock::new();
    guard(&STATE, "PALMLINE_DEPTH_MESH", depth_mesh_value, |g| g.depth_mesh)
}

/// [`depth_mesh_from`]'s state.
pub(crate) fn depth_mesh_left_out() -> bool {
    depth_mesh_from().0
}

/// What a value of `PALMLINE_LIST_CUT` means: a number of units, 0 never; `None` for another.
pub(crate) fn list_cut_value(v: &str) -> Option<u64> {
    v.trim().parse::<u64>().ok()
}

/// `PALMLINE_LIST_CUT` (`<units>`, `0` never; unset: 256 on an Intel Arc card, A- and
/// B-series and the processors' Arc graphics, never on any other) and where it took that
/// from: a title list's recording is cut into another host list before the title call that
/// would record past this many units (`crate::list`'s `cut_long`): four units a draw,
/// dispatch or indirect execution, [`list_cut_mesh_units`] a mesh dispatch, one any other
/// title call. Why (TrustNo1's Darner build rel14b, `DARNER_LIST_CUT`, whose comments say so):
/// an Arc B580 lost its device by a page fault at an address of the driver's own where a list
/// ran from one 64 KiB piece of its allocator's command memory into the next, at the same
/// command of the same list every time, and an A-series card and an Arc 140T the same way; a
/// list that stays inside its allocator's first piece never gets there (256 units: some 51
/// draws with their calls, some 33 KiB). Costs some 0.035 ms of card time per list more there.
/// Unlike there a list is cut here with or without host waits honoured list by list.
pub(crate) fn list_cut_from() -> (u64, SetBy) {
    static STATE: OnceLock<(u64, SetBy)> = OnceLock::new();
    if let Some(s) = STATE.get() {
        return *s;
    }
    let Some(card) = card() else {
        return (0, SetBy::Card);
    };
    *STATE.get_or_init(|| match std::env::var("PALMLINE_LIST_CUT").ok().as_deref().and_then(list_cut_value) {
        Some(units) => (units, SetBy::Variable),
        None => (defaults(card, lean()).list_cut, SetBy::Card),
    })
}

/// [`list_cut_from`]'s units, 0 for never.
pub(crate) fn list_cut_units() -> u64 {
    list_cut_from().0
}

/// What a value of `PALMLINE_LIST_CUT_MESH` means: its units, held to 4 to 256; unset or
/// another value, 16.
pub(crate) fn list_cut_mesh_value(v: Option<&str>) -> u64 {
    v.and_then(|v| v.trim().parse::<u64>().ok()).map_or(16, |units| units.clamp(4, 256))
}

/// `PALMLINE_LIST_CUT_MESH` (4 to 256; unset: 16): the units a mesh dispatch, direct or
/// indirect, counts toward [`list_cut_units`]. With [`mesh_rest_on`] every mesh dispatch binds
/// its pipeline, root signature and root arguments again after a rest, some 2 KB of the
/// driver's command memory where a draw takes 650 bytes, so that 33 of them filled the first
/// 64 KiB piece before 256 units on Darner's B580 (two device losses there in runs of mesh
/// dispatches); at 16, 16 of them fill half of it. From TrustNo1's Darner build rel14b
/// (`DARNER_LIST_CUT_MESH`).
pub(crate) fn list_cut_mesh_units() -> u64 {
    static UNITS: OnceLock<u64> = OnceLock::new();
    *UNITS.get_or_init(|| list_cut_mesh_value(std::env::var("PALMLINE_LIST_CUT_MESH").ok().as_deref()))
}

/// What a value of `PALMLINE_MESH_REST` means: `bind` (or `1`, `on`) on, `off` (or `0`) off,
/// any case; `None` for another.
pub(crate) fn mesh_rest_value(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "bind" | "1" | "on" => Some(true),
        "off" | "0" => Some(false),
        _ => None,
    }
}

/// `PALMLINE_MESH_REST` (`bind` on, `off` off; unset: on for an Intel card, off on any other)
/// and where it took that from: a host list that bound a mesh pipeline has a plain vertex
/// pipeline and its empty root signature bound in its place (`crate::mesh_rest`) before
/// anything else is recorded into it and before it closes. Why (TrustNo1's Darner build,
/// `DARNER_MESH_REST`, public since rel10 and in rel14b; its comments say so): the Arc B580
/// hung (`DXGI_ERROR_DEVICE_HUNG`, now and then a page fault at a small address) on the first
/// big frame of the world whenever a mesh pipeline stayed bound on a list while copies,
/// clears, dispatches or barriers were recorded after it, even a trivial mesh pipeline; the
/// driver's, not the title's. Costs a pipeline and root signature bind per mesh dispatch, and
/// the next draw binds its own again. Darner's later `sig` and `MESH_RUN` for the B-series
/// (a rest pipeline per title root signature, runs of mesh draws kept bound: fewer binds) are
/// not taken here: they would want an Arc card to be tried on.
pub(crate) fn mesh_rest_from() -> (bool, SetBy) {
    static STATE: OnceLock<(bool, SetBy)> = OnceLock::new();
    guard(&STATE, "PALMLINE_MESH_REST", mesh_rest_value, |g| g.mesh_rest)
}

/// [`mesh_rest_from`]'s state.
pub(crate) fn mesh_rest_on() -> bool {
    mesh_rest_from().0
}

/// What a value of `PALMLINE_EXPOSURE_BARRIER` means: `1` (or `on`) on, `0` (or `off`) off,
/// any case; `None` for `auto` (the card decides) and any other.
pub(crate) fn exposure_barrier_value(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "on" => Some(true),
        "0" | "off" => Some(false),
        _ => None,
    }
}

/// `PALMLINE_EXPOSURE_BARRIER` (`auto`, the default: on for an Intel card, Arc or not, off on
/// any other; `1`/`on`; `0`/`off`) and where it took that from: a UAV barrier, compute UAV to
/// compute UAV with no resource, is recorded before every dispatch of a listed compute program
/// (`crate::exposure_barrier`). Why: on Intel Arc cards the title's auto exposure ran its
/// accumulation over its set-up with no barrier between them, and the whole 3D picture went
/// white (larpcity/larp issue #1156, emil-011's analysis). Costs one barrier a frame.
pub(crate) fn exposure_barrier_from() -> (bool, SetBy) {
    static STATE: OnceLock<(bool, SetBy)> = OnceLock::new();
    guard(&STATE, "PALMLINE_EXPOSURE_BARRIER", exposure_barrier_value, |g| g.exposure_barrier)
}

/// [`exposure_barrier_from`]'s state.
pub(crate) fn exposure_barrier_on() -> bool {
    exposure_barrier_from().0
}

/// `PALMLINE_INTEL_REPLACEMENTS` (`1`/`on`, `0`/`off`; unset: on for an Intel card, Arc or
/// not, off on any other) and where it took that from: the replacements with an Intel build
/// (`apps/palmline` `build_support/intel_xe2.rs`, compiled into `intel-xe2/`) take it in place
/// of their own (`crate::shader_replace`). In it a ray query's hit-only `Committed*()` getters
/// are read behind a branch on a hit: DXR leaves them undefined after a miss, and on Intel's
/// Xe2 compiler such a read followed the hit's pointers and hung the card; and a barrierless
/// `[WaveSize(32)]` program's `groupshared` exchanges are fenced (`GroupMemoryBarrier`). From
/// YXC0915/larp-arc 1200e97 (GPL-3.0). Off while the card is not known.
pub(crate) fn intel_replacements_from() -> (bool, SetBy) {
    static STATE: OnceLock<(bool, SetBy)> = OnceLock::new();
    guard(&STATE, "PALMLINE_INTEL_REPLACEMENTS", exposure_barrier_value, |g| g.intel_replacements)
}

/// What the guards keep of a host list's recording (`crate::host::HostList::arc`).
#[derive(Default)]
pub(crate) struct OnList {
    /// Units recorded since the list was opened ([`list_cut_units`]).
    units: AtomicU64,
    /// A mesh dispatch bound a mesh pipeline on the list and no rest followed
    /// (`crate::mesh_rest`).
    mesh_bound: AtomicBool,
    /// A rest replaced the graphics pipeline and root signature since the draw state last
    /// looked (`crate::list`): its next draw binds its own again.
    rested: AtomicBool,
}

impl OnList {
    /// The list was opened for a new recording.
    pub(crate) fn began(&self) {
        self.units.store(0, Ordering::Relaxed);
        self.mesh_bound.store(false, Ordering::Relaxed);
        self.rested.store(false, Ordering::Relaxed);
    }

    /// The list was closed: what it recorded no longer counts toward a cut, so a call before its
    /// next opening never cuts it (a cut closes the list, and a closed one does not close again).
    pub(crate) fn closed(&self) {
        self.units.store(0, Ordering::Relaxed);
    }

    /// `units` more were recorded ([`list_cut_units`]).
    pub(crate) fn count(&self, units: u64) {
        self.units.fetch_add(units, Ordering::Relaxed);
    }

    /// Whether the recording has come to [`list_cut_units`] (never when that is 0).
    pub(crate) fn long(&self) -> bool {
        let limit = list_cut_units();
        limit != 0 && self.units.load(Ordering::Relaxed) >= limit
    }

    /// A mesh dispatch was recorded: its pipeline is bound.
    pub(crate) fn mesh_bound(&self) {
        self.mesh_bound.store(true, Ordering::Relaxed);
    }

    /// Whether a mesh pipeline was bound, now taken back (`crate::mesh_rest::leave`).
    pub(crate) fn take_mesh_bound(&self) -> bool {
        take(&self.mesh_bound)
    }

    /// A rest was recorded.
    pub(crate) fn rested(&self) {
        self.rested.store(true, Ordering::Relaxed);
    }

    /// Whether a rest was recorded since the last ask.
    pub(crate) fn take_rested(&self) -> bool {
        take(&self.rested)
    }
}

/// Takes a flag back: true if it was set. Asked at every command of a list, and
/// almost always clear: read first, so that a clear flag's line is not written.
fn take(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed) && flag.swap(false, Ordering::Relaxed)
}

/// A D3D12 list kept for the run ([`keep`]).
struct Kept(#[allow(dead_code)] ID3D12GraphicsCommandList);

// SAFETY: D3D12 lists are free-threaded, and a kept one is never used again.
unsafe impl Send for Kept {}

/// The lists [`keep`] keeps.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// Since the start: lists kept ([`keep`]), and mesh draws left out ([`depth_mesh_left_out`]).
static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// With [`command_memory_kept`]: `lists`, which a host list being dropped held, are kept for
/// the run (never released).
pub(crate) fn keep(lists: impl IntoIterator<Item = ID3D12GraphicsCommandList>) {
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    for list in lists {
        kept.push(Kept(list));
        COUNTS[0].fetch_add(1, Ordering::Relaxed);
    }
}

/// A mesh draw was left out ([`depth_mesh_left_out`]): counted, the first one said.
pub(crate) fn mesh_left_out() {
    if COUNTS[1].fetch_add(1, Ordering::Relaxed) == 0 {
        tracing::info!("PALMLINE_DEPTH_MESH: a mesh draw with no colour target was not issued; the next are left out the same way");
    }
}

/// Since the start: D3D12 lists kept ([`keep`]) and mesh draws left out
/// ([`depth_mesh_left_out`]), for the report.
pub(crate) fn counts() -> [u64; 2] {
    COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed))
}

/// The guard's state in words, for the log.
fn say((on, from): (bool, SetBy), why: &str) -> String {
    match (on, from) {
        (true, SetBy::Variable) => "on (its variable)".to_owned(),
        (false, SetBy::Variable) => "off (its variable)".to_owned(),
        (true, SetBy::Card) => format!("on ({why})"),
        (false, SetBy::Card) => "off (this card's default)".to_owned(),
    }
}

/// A thread priority switch's state in words ([`crate::priority_switch`]'s reading), for the log:
/// unset is off on every card, the Palmline Launcher sets `1` on Intel cards.
fn say_priority(set: Option<bool>) -> &'static str {
    match set {
        Some(true) => "on (its variable)",
        Some(false) => "off (its variable)",
        None => "off (unset; the Palmline Launcher sets 1 on Intel cards)",
    }
}

/// One line at the start: the host's card and its kind, and which Arc guards are on and why.
fn log() {
    let Some((card, name, vendor, lean)) = CARD.get() else { return };
    let by = |s: (bool, palmline_shader::emit::SwitchFrom)| match s {
        (on, palmline_shader::emit::SwitchFrom::Variable) => (on, SetBy::Variable),
        (on, palmline_shader::emit::SwitchFrom::Vendor) => (on, SetBy::Card),
    };
    tracing::info!(
        adapter = %name,
        vendor = format_args!("{vendor:#06x}"),
        "Arc guards for this card ({}): PALMLINE_COMMAND_MEMORY {}, PALMLINE_DEPTH_MESH {}, PALMLINE_LIST_CUT {} \
         (a mesh dispatch {} units), PALMLINE_MESH_REST {}, PALMLINE_EXPOSURE_BARRIER {}, PALMLINE_MESH_COUNTS {}, PALMLINE_INTEL_LEGACY_MUL {}, \
         PALMLINE_INTEL_PAIRS {}, PALMLINE_HBO_PAIRED {}, PALMLINE_CLUSTER_LIGHTS {}, PALMLINE_LDS_WAVE_FENCE {}, \
         PALMLINE_SIZE_UNIFORM {}, PALMLINE_INTEL_BARRIER_GROUP {}, PALMLINE_PERM_UBFE {}, PALMLINE_RT_HIT_GUARD {}, PALMLINE_INTEL_REPLACEMENTS {}, PALMLINE_INTEL_WAVE32 {}, PALMLINE_LDS_WAVE_FENCE=coalesced {}, PALMLINE_TYPED_TABLE_ATOMICS {}, PALMLINE_HELPER_PRIORITY {}, \
         PALMLINE_TITLE_PRIORITIES {}; masked colour targets blend as a no-op: {}; command allocators are never \
         released or taken anew, on every card",
        if *lean { format!("{}, no GPU_UPLOAD heaps", card.words()) } else { card.words().to_owned() },
        say(command_memory_from(), "an Arc card"),
        say(depth_mesh_from(), "an Arc card not of the B-series"),
        say_units(list_cut_from()),
        list_cut_mesh_units(),
        say(mesh_rest_from(), "an Intel card"),
        say(exposure_barrier_from(), "an Intel card"),
        say(by(palmline_shader::emit::mesh_counts_from()), "an Intel card"),
        say(by(palmline_shader::emit::intel_legacy_mul_from()), "an Intel card"),
        say(by(palmline_shader::emit::intel_pairs_from()), "an Intel card"),
        say(by(palmline_shader::emit::hbo_paired_from()), "an Intel card"),
        say(by(palmline_shader::emit::cluster_lights_from()), "an Intel card"),
        palmline_shader::emit::lds_wave_fence_key().map_or("off", |k| if k == "all" { "on, every program" } else { "on, its listed programs (an Intel card)" }),
        say(by(palmline_shader::emit::size_uniform_from()), "an Arc B-series card"),
        say(by(palmline_shader::emit::intel_barrier_group_from()), "an Arc B-series card"),
        say(by(palmline_shader::emit::perm_ubfe_from()), "an Intel card"),
        say(by(palmline_shader::emit::rt_hit_guard_from()), "an Intel or AMD card"),
        say(intel_replacements_from(), "an Intel card"),
        say(by(palmline_shader::emit::intel_wave32_from()), "an Intel card"),
        if palmline_shader::emit::lds_wave_fence_coalesced() { "on (its variable)" } else { "off (unset)" },
        say(by(palmline_shader::emit::typed_table_atomics_from()), "an Intel card"),
        say_priority(crate::priority_switch("PALMLINE_HELPER_PRIORITY")),
        say_priority(crate::priority_switch("PALMLINE_TITLE_PRIORITIES")),
        if intel_windows() { "on (an Intel card under Windows)" } else { "off (this card's default)" },
    );
}

/// [`list_cut_from`] in words, for the log.
fn say_units((units, from): (u64, SetBy)) -> String {
    match (units, from) {
        (0, SetBy::Variable) => "off (its variable)".to_owned(),
        (0, SetBy::Card) => "off (this card's default)".to_owned(),
        (units, SetBy::Variable) => format!("{units} units (its variable)"),
        (units, SetBy::Card) if lean() => format!("{units} units (an Arc card without GPU_UPLOAD heaps)"),
        (units, SetBy::Card) => format!("{units} units (an Arc card)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flag of a list's recording is taken once, and again only after it
    /// is set again; a new recording clears it.
    #[test]
    fn a_lists_flags_are_taken_once() {
        let on = OnList::default();
        assert!(!on.take_rested() && !on.take_mesh_bound());
        on.rested();
        on.mesh_bound();
        assert!(on.take_rested() && on.take_mesh_bound());
        assert!(!on.take_rested() && !on.take_mesh_bound());
        on.rested();
        assert!(!on.take_mesh_bound());
        assert!(on.take_rested());
        on.mesh_bound();
        on.began();
        assert!(!on.take_mesh_bound());
    }

    /// A closed list counts nothing toward a cut: the title's reset, which comes while the
    /// host list is closed, never finds it long (a cut there closed it a second time).
    #[test]
    fn a_closed_list_counts_nothing_toward_a_cut() {
        let on = OnList::default();
        on.count(300);
        assert_eq!(on.units.load(Ordering::Relaxed), 300);
        on.closed();
        assert_eq!(on.units.load(Ordering::Relaxed), 0);
        on.count(4);
        assert_eq!(on.units.load(Ordering::Relaxed), 4);
    }

    /// Cards by their maker and the names DXGI gives them.
    #[test]
    fn cards_are_told_apart_by_maker_and_name() {
        for (vendor, name, card) in [
            (0x8086, "Intel(R) Arc(TM) B580 Graphics", Card::ArcB),
            (0x8086, "Intel(R) Arc(TM) B570 Graphics", Card::ArcB),
            (0x8086, "Intel(R) Arc(TM) Pro B60 Graphics", Card::ArcB),
            (0x8086, "Intel Arc B580", Card::ArcB),
            (0x8086, "Intel Arc Pro B50", Card::ArcB),
            (0x8086, "Intel(R) Arc(TM) A770 Graphics", Card::Arc),
            (0x8086, "Intel(R) Arc(TM) A380 Graphics", Card::Arc),
            (0x8086, "Intel(R) Arc(TM) Pro A60 Graphics", Card::Arc),
            (0x8086, "Intel(R) Arc(TM) Graphics", Card::Arc),
            (0x8086, "Intel(R) UHD Graphics 770", Card::Intel),
            (0x8086, "Intel(R) Iris(R) Xe Graphics", Card::Intel),
            (0x10de, "NVIDIA GeForce RTX 5090", Card::Other),
            (0x1002, "AMD Radeon RX 7900 XTX", Card::Other),
            // (the name alone does not make a card Intel's)
            (0x10de, "Intel(R) Arc(TM) B580 Graphics", Card::Other),
            (0, "", Card::Other),
        ] {
            assert_eq!(Card::of(vendor, name), card, "{name:?} of {vendor:#06x}");
        }
    }

    /// Unset, the guards follow the card: all off on another maker's card; on Intel's graphics
    /// that are not Arc only the mesh rest.
    #[test]
    fn the_defaults_follow_the_card() {
        let all = |command_memory, depth_mesh, list_cut, mesh_rest| Guards {
            command_memory,
            depth_mesh,
            list_cut,
            mesh_rest,
            exposure_barrier: mesh_rest,
            intel_replacements: mesh_rest,
        };
        assert_eq!(defaults(Card::Other, false), all(false, false, 0, false));
        assert_eq!(defaults(Card::Intel, false), all(false, false, 0, true));
        assert_eq!(defaults(Card::Arc, false), all(true, true, 256, true));
        assert_eq!(defaults(Card::ArcB, false), all(true, false, 256, true));
        assert_eq!(defaults(Card::of(0x10de, "NVIDIA GeForce RTX 5090"), false), all(false, false, 0, false));
        // Without GPU_UPLOAD heaps: an Arc card cuts at 128 and keeps no command memory;
        // another card is as it was.
        assert_eq!(defaults(Card::ArcB, true), all(false, false, 128, true));
        assert_eq!(defaults(Card::Arc, true), all(false, true, 128, true));
        assert_eq!(defaults(Card::Intel, true), all(false, false, 0, true));
        assert_eq!(defaults(Card::Other, true), all(false, false, 0, false));
    }

    /// The leaner defaults are for a discrete Arc card under Windows without GPU_UPLOAD
    /// heaps alone.
    #[test]
    fn an_arc_card_without_gpu_upload_takes_the_leaner_defaults() {
        let no = Memory { gpu_upload: false, uma: false };
        let yes = Memory { gpu_upload: true, uma: false };
        let shared = Memory { gpu_upload: false, uma: true };
        for card in [Card::Arc, Card::ArcB] {
            assert!(lacks_gpu_upload(card, no, false), "{card:?}");
            assert!(!lacks_gpu_upload(card, yes, false), "{card:?} with GPU_UPLOAD");
            assert!(!lacks_gpu_upload(card, shared, false), "{card:?} sharing the system's memory");
            assert!(!lacks_gpu_upload(card, no, true), "{card:?} under Wine");
        }
        for card in [Card::Intel, Card::Other] {
            assert!(!lacks_gpu_upload(card, no, false), "{card:?}");
        }
        assert!(lacks_gpu_upload(Card::of(0x8086, "Intel(R) Arc(TM) B580 Graphics"), no, false));
        assert!(!lacks_gpu_upload(Card::of(0x10de, "NVIDIA GeForce RTX 3060"), no, false));
    }

    /// A value set by hand wins over the leaner defaults.
    #[test]
    fn a_variable_wins_over_the_leaner_defaults() {
        let lean = defaults(Card::ArcB, true);
        assert_eq!(state(Some("keep"), command_memory_value, lean.command_memory), (true, SetBy::Variable));
        assert_eq!(state(None, command_memory_value, lean.command_memory), (false, SetBy::Card));
        assert_eq!(list_cut_value("256").map_or((lean.list_cut, SetBy::Card), |u| (u, SetBy::Variable)), (256, SetBy::Variable));
    }

    /// The warning names the cause and the fix.
    #[test]
    fn the_warning_names_resizable_bar_and_windows() {
        for words in ["GPU_UPLOAD", "Resizable BAR", "ReBAR", "BIOS", "update Windows", "host command list"] {
            assert!(NO_GPU_UPLOAD.contains(words), "{words}: {NO_GPU_UPLOAD}");
        }
        assert!(!NO_GPU_UPLOAD.contains("  "), "{NO_GPU_UPLOAD}");
        // No error code in it: the line is written at every start, and a launcher reads a code in a
        // session's lines as its cause (E_OUTOFMEMORY for any end).
        assert!(!NO_GPU_UPLOAD.contains("0x"), "{NO_GPU_UPLOAD}");
    }

    /// A close out of memory names ray tracing on an Intel card with it on, and nowhere else:
    /// not on NVIDIA's or AMD's cards, not with it off, not for another code, not on an Arc card
    /// without GPU_UPLOAD heaps (that hint stays), not before the card is known.
    #[test]
    fn a_close_out_of_memory_names_ray_tracing_on_an_intel_card_alone() {
        const OOM: i32 = crate::object::E_OUTOFMEMORY;
        const INVALID: i32 = 0x8007_0057_u32 as i32;
        for card in [Card::Arc, Card::ArcB, Card::Intel] {
            assert!(rt_close_cause(Some(card), false, true, OOM), "{card:?}");
            assert!(!rt_close_cause(Some(card), false, false, OOM), "{card:?} with ray tracing off");
            assert!(!rt_close_cause(Some(card), false, true, INVALID), "{card:?}, another code");
        }
        assert!(!rt_close_cause(Some(Card::Arc), true, true, OOM), "an Arc card without GPU_UPLOAD heaps");
        for (vendor, name) in [(0x10de, "NVIDIA GeForce RTX 5090"), (0x1002, "AMD Radeon RX 7900 XT")] {
            assert!(!rt_close_cause(Some(Card::of(vendor, name)), false, true, OOM), "{name}");
        }
        assert!(!rt_close_cause(None, false, true, OOM));
        assert!(rt_close_cause(Some(Card::of(0x8086, "Intel(R) Arc(TM) A770 Graphics")), false, true, OOM));
    }

    /// The cause names ray tracing and how to turn it off, in words a launcher can find, and
    /// no error code of its own (the failure line names the close's).
    #[test]
    fn the_ray_tracing_cause_names_the_switch() {
        assert!(RT_CLOSE.starts_with("ray tracing on this Intel card"), "{RT_CLOSE}");
        for words in ["\"Ray tracing\" off", "Settings", "launcher", "PALMLINE_BVH_BUILDER=0", "substitute light"] {
            assert!(RT_CLOSE.contains(words), "{words}: {RT_CLOSE}");
        }
        assert!(!RT_CLOSE.contains("  ") && !RT_CLOSE.contains("0x"), "{RT_CLOSE}");
        assert!(!RT_CLOSE.contains("GPU_UPLOAD"), "another cause than the hint's: {RT_CLOSE}");
    }

    /// A B-series name has a digit right after its "b"; another word there is not one.
    #[test]
    fn a_b_series_name_has_a_number() {
        assert_eq!(Card::of(0x8086, "Intel(R) Arc(TM) Bridge Graphics"), Card::Arc);
        assert_eq!(Card::of(0x8086, "Intel(R) Arc(TM) B"), Card::Arc);
        assert_eq!(Card::of(0x8086, "Intel(R) Arc(TM) 140T GPU"), Card::Arc);
        assert_eq!(Card::of(0x8086, "intel arc b570"), Card::ArcB);
    }

    /// The discrete A-series by its name: a digit right after the "a"; not the processors' Arc
    /// graphics, not the B-series.
    #[test]
    fn an_a_series_name_has_a_number() {
        for a in ["Intel(R) Arc(TM) A770 Graphics", "Intel(R) Arc(TM) A380 Graphics", "Intel(R) Arc(TM) Pro A60 Graphics", "intel arc a750"] {
            assert!(a_series_named(a), "{a}");
            assert_eq!(Card::of(0x8086, a), Card::Arc, "{a}");
        }
        for not in ["Intel(R) Arc(TM) 140V GPU (16GB)", "Intel(R) Arc(TM) 140T GPU", "Intel(R) Arc(TM) Graphics", "Intel(R) Arc(TM) B580 Graphics", "Intel(R) Arc(TM) Arrow Graphics"] {
            assert!(!a_series_named(not), "{not}");
        }
    }

    /// larpcity/larp 5c97e6e: Intel's card on Windows' own driver only, never under Wine (ANV),
    /// never another maker's, never before the card is known.
    #[test]
    fn intel_windows_is_an_intel_card_not_under_wine() {
        for card in [Card::Intel, Card::Arc, Card::ArcB] {
            assert!(intel_windows_for(Some(card), false), "{card:?}");
            assert!(!intel_windows_for(Some(card), true), "{card:?} under Wine");
        }
        for wine in [false, true] {
            assert!(!intel_windows_for(Some(Card::Other), wine));
            assert!(!intel_windows_for(None, wine));
        }
    }

    /// The list cut's units as asked; a mesh dispatch's held to 4 to 256, 16 unset.
    #[test]
    fn list_cut_units_as_asked() {
        assert_eq!(list_cut_value(" 128 "), Some(128));
        assert_eq!(list_cut_value("0"), Some(0));
        assert_eq!(list_cut_value("many"), None);
        assert_eq!(list_cut_mesh_value(None), 16);
        assert_eq!(list_cut_mesh_value(Some("8")), 8);
        assert_eq!(list_cut_mesh_value(Some("1")), 4);
        assert_eq!(list_cut_mesh_value(Some("4096")), 256);
        assert_eq!(list_cut_mesh_value(Some("x")), 16);
        assert_eq!(state(Some("Off"), mesh_rest_value, true), (false, SetBy::Variable));
        assert_eq!(state(Some("bind"), mesh_rest_value, false), (true, SetBy::Variable));
        assert_eq!(state(Some("sig"), mesh_rest_value, true), (true, SetBy::Card));
    }

    /// A variable set to a value it takes decides; unset, empty or another value, the card.
    #[test]
    fn a_variable_overrides_the_card() {
        assert_eq!(state(None, command_memory_value, false), (false, SetBy::Card));
        assert_eq!(state(Some("keep"), command_memory_value, false), (true, SetBy::Variable));
        assert_eq!(state(Some("Release"), command_memory_value, true), (false, SetBy::Variable));
        assert_eq!(state(Some("0"), command_memory_value, true), (false, SetBy::Variable));
        assert_eq!(state(Some(""), command_memory_value, true), (true, SetBy::Card));
        assert_eq!(state(Some("maybe"), command_memory_value, false), (false, SetBy::Card));
        assert_eq!(state(Some("0"), depth_mesh_value, true), (false, SetBy::Variable));
        assert_eq!(state(Some("1"), depth_mesh_value, false), (true, SetBy::Variable));
        assert_eq!(state(Some("skip"), depth_mesh_value, false), (true, SetBy::Variable));
        assert_eq!(state(Some("2"), depth_mesh_value, true), (true, SetBy::Card));
    }

    /// `PALMLINE_EXPOSURE_BARRIER`: `1`/`on` and `0`/`off` in any case decide; `auto`, unset,
    /// empty or another value leave it to the card.
    #[test]
    fn the_exposure_barrier_switch() {
        for (v, read) in [
            ("1", Some(true)),
            ("on", Some(true)),
            (" ON ", Some(true)),
            ("0", Some(false)),
            ("off", Some(false)),
            ("Off", Some(false)),
            ("auto", None),
            ("AUTO", None),
            ("", None),
            ("yes", None),
            ("2", None),
        ] {
            assert_eq!(exposure_barrier_value(v), read, "{v:?}");
        }
        assert_eq!(state(Some("auto"), exposure_barrier_value, true), (true, SetBy::Card));
        assert_eq!(state(Some("auto"), exposure_barrier_value, false), (false, SetBy::Card));
        assert_eq!(state(None, exposure_barrier_value, false), (false, SetBy::Card));
        assert_eq!(state(Some("off"), exposure_barrier_value, true), (false, SetBy::Variable));
        assert_eq!(state(Some("on"), exposure_barrier_value, false), (true, SetBy::Variable));
    }

    /// `auto`: on for every Intel card (Arc A- and B-series, the processors' Arc graphics, UHD
    /// and Iris), off on NVIDIA's and AMD's.
    #[test]
    fn the_exposure_barrier_follows_the_card_maker() {
        for (vendor, name, on) in [
            (0x8086, "Intel(R) Arc(TM) B580 Graphics", true),
            (0x8086, "Intel(R) Arc(TM) A750 Graphics", true),
            (0x8086, "Intel(R) Arc(TM) 140T GPU", true),
            (0x8086, "Intel(R) UHD Graphics 770", true),
            (0x10de, "NVIDIA GeForce RTX 5090", false),
            (0x1002, "AMD Radeon RX 7900 XTX", false),
            (0x10de, "Intel(R) Arc(TM) B580 Graphics", false),
            (0, "", false),
        ] {
            assert_eq!(defaults(Card::of(vendor, name), false).exposure_barrier, on, "{name:?} of {vendor:#06x}");
        }
    }
}
