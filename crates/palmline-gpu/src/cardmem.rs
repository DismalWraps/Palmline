//! The card's memory as one budget for the whole layer: what the system
//! allows, what the layer aims to stay under, and what each pool may be
//! asked to give up for it.
//!
//! The system accounts a budget of the card's own memory to the process and
//! does not refuse what goes past it: it moves the excess to the PC's
//! memory, the card then reads it from there, and frames take seconds until
//! the device is removed (two release runs on a card with a budget of
//! 7.1 GB, as a Series S: 11.8 and 13.6 GB in use at the removal). Nothing
//! of the title's sizes itself by the host's card (its budgets are constants
//! by console), so the bound is the layer's to keep. `crate::hostmem` is
//! the account of what each pool holds; this module is what is done with it.
//!
//! **The figures.** The system's budget and use ([`figures`]) are asked once
//! a frame and held: every reader in a frame goes by the same figures, and
//! a copy made on a title thread costs no call into the system. The launch
//! may name a lower budget (`palmline run --card-budget`, [`ask`]): for a
//! card other programs share, and for a run on a large card that is to
//! behave as a small one.
//!
//! **The target** is the budget less a margin ([`Figures::target`]): the
//! system's budget moves by hundreds of MB while a title runs, and what no
//! pool names (the runtime's and the driver's own) grows with it. The layer
//! aims to keep the use at or under the target. On a small card
//! ([`small_card_of`]) the margin is a thirty-second of the budget, not a
//! sixteenth ([`margin`]). Three switches lower or steady it:
//! `PALMLINE_SMALL_CARD_TARGET` (85% of the budget on a card of 8 GB or
//! less; on unless `0`), `PALMLINE_VRAM_TARGET_PCT` (50 to 95,
//! any card) and `PALMLINE_VRAM_BUDGET_MEAN` (the budget rises only as the
//! mean of the last looks does); [`small_card_percent`] says why.
//!
//! The target is also bounded by the system's commit ([`commit_room`]):
//! Windows charges the card's memory a process holds to the system's commit
//! as well, byte for byte (a driven run: 19.9 GB of the card's memory in
//! use, 19.5 GB of write-combined memory committed in the process, most of
//! it not resident). With the cache filling the card up to its target, a
//! card larger than the PC's spare commit (32 GB of card on a PC of 32 GB)
//! would take the system to its commit limit, where allocations fail. So
//! the card's use may grow only by what the commit has free beyond a
//! reserve; on a PC with commit to spare the bound is the card's.
//!
//! **The classes.** A pool is of one class ([`Class`]), which says what is
//! done with it when the use nears the target, in this order:
//! - a cache is dropped (the kept mip textures, `crate::mips` `Store::trim`;
//!   free space of the layer's heaps);
//! - what can be placed in the PC's memory instead is placed there
//!   ([`may_place`], asked when a copy is made);
//! - the title's own demand is left to the title, which bounds it by its
//!   stream budget: that budget stepped down while the world ran had the
//!   title retry refused loads tens of thousands of times a frame and shed
//!   slowly, so nothing here moves it; the player can ask for coarser
//!   streamed textures (the texture detail, [`ask_texture_drop`]), and on a
//!   small card the streaming pressure ([`Pressure`]) thins far textures
//!   first while the title's pool refuses or the card is past its target;
//!   the title then streams by its own level choice;
//! - the rest is required and is never refused.
//!
//! What was given up is counted in every build and said with the account's
//! line ([`line`]).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::hostmem::Pool;

/// What may be done with a pool's memory when the use nears the target
/// (module comment), in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Class {
    /// Held to save work, made again from what the title or the layer still
    /// has: dropped first.
    Cache = 0,
    /// On the card for speed, with a variant in the PC's memory.
    Placeable,
    /// What the title streams, bounded by its own stream budget.
    TitleDemand,
    /// What the title's frame cannot do without.
    Required,
}

/// Every class, in [`Class`]'s order, with its name in the line.
pub(crate) const CLASSES: [(Class, &str); 4] = [
    (Class::Cache, "cache"),
    (Class::Placeable, "placeable"),
    (Class::TitleDemand, "the title's streaming"),
    (Class::Required, "required"),
];

/// The class of `pool`'s memory on the card. The streamed textures are two
/// classes in one pool: the kept ones are a cache, counted apart by the
/// caller (`crate::mips::kept_bytes`).
pub(crate) fn class(pool: Pool) -> Class {
    match pool {
        Pool::Streamed | Pool::Geometry => Class::TitleDemand,
        Pool::Copies | Pool::Bind => Class::Placeable,
        Pool::Textures
        | Pool::FedHeap
        | Pool::RayTracing
        | Pool::FrameGen
        | Pool::Sharpen
        | Pool::Upload
        | Pool::ReadBack
        | Pool::Diagnostics
        | Pool::AliasPool => Class::Required,
    }
}

/// The budget the launch asked for, in bytes; 0: the system's.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The launch names a budget of the card's memory (`palmline run
/// --card-budget`), in bytes: it takes the place of the system's where it
/// is lower. Call before the title runs.
pub fn ask(budget: Option<u64>) {
    ASKED.store(budget.unwrap_or(0), Relaxed);
    if let Some(b) = budget {
        tracing::info!("card memory: budget {} MB (--card-budget); the lower of it and the system's holds", b >> 20);
    }
}

/// Under Wine, the budget where the launch names none: the card's memory
/// less 3 GiB, never under 2 GiB. `None` off Wine, for a card the adapter
/// does not size or one of 2 GiB or less (no room to leave). NVIDIA's Linux
/// driver does not move memory past the budget out to the PC's memory, and
/// the layer has used up to 3 GB past its budget under Proton (tupacfan04,
/// TrustNo1/Darner L8, 1a42281 and de0d9bc).
fn wine_default(on_wine: bool, card: u64) -> Option<u64> {
    const GIB: u64 = 1 << 30;
    (on_wine && card > 2 * GIB).then(|| card.saturating_sub(3 * GIB).max(2 * GIB))
}

/// [`wine_default`] for this run, once, in bytes; 0: none.
/// `PALMLINE_WINE_CARD_BUDGET=0` turns it off. A budget the launch names
/// (`--card-budget` or the settings menu's) always wins: this is not asked.
fn wine_budget(card: impl FnOnce() -> u64) -> u64 {
    static WINE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *WINE.get_or_init(|| {
        if !crate::host::on_wine() || std::env::var("PALMLINE_WINE_CARD_BUDGET").is_ok_and(|v| v.trim() == "0") {
            return 0;
        }
        let card = card();
        let budget = wine_default(true, card);
        if let Some(b) = budget {
            tracing::info!(
                "card memory: Wine budget {} MB on a card of {} MB (none named; --card-budget <MB> or the settings menu \
                 sets one, PALMLINE_WINE_CARD_BUDGET=0 turns this off)",
                b >> 20,
                card >> 20
            );
        }
        budget.unwrap_or(0)
    })
}

/// The card's memory as the layer goes by it, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Figures {
    /// The budget: the system's, or the launch's where that is lower.
    pub(crate) budget: u64,
    /// The system's own budget.
    pub(crate) system: u64,
    /// The card's own memory in use, by the system's count.
    pub(crate) used: u64,
    /// What the use may grow by before the system's commit comes within its
    /// reserve of its limit ([`commit_room`]); `u64::MAX` with no figures.
    pub(crate) commit_room: u64,
    /// The card is a small one ([`small_card_of`]).
    pub(crate) small: bool,
}

impl Figures {
    /// What the layer aims to stay under: the budget less its [`margin`],
    /// or a lower share of it where one is asked for
    /// ([`Figures::card_target`]); and no more than the use plus what the
    /// system's commit leaves ([`commit_room`]).
    pub(crate) fn target(&self) -> u64 {
        self.card_target().min(self.used.saturating_add(self.commit_room))
    }

    /// The target by the card alone: lower still where a share of the
    /// budget is asked for ([`target_percent`], [`small_card_percent`]).
    fn card_target(&self) -> u64 {
        let target = self.budget.saturating_sub(margin(self.budget, self.small && small_margin()));
        match target_percent().or_else(|| small_card_percent(self.system).filter(|_| small_card_asked())) {
            Some(pct) => target.min(self.budget / 100 * pct),
            None => target,
        }
    }

    /// Whether the system's commit, not the card, sets the target.
    pub(crate) fn bound_by_commit(&self) -> bool {
        self.target() < self.card_target()
    }

    /// The free space the streamed textures' heaps are held at while the
    /// use is near the target (`crate::mips` `Store::trim`): what the
    /// textures of the next frames take with no heap made. A sixteenth of
    /// the budget, between [`RESERVE_LEAST`] and [`RESERVE_MOST`].
    pub(crate) fn reserve(&self) -> u64 {
        (self.budget / 16).clamp(RESERVE_LEAST, RESERVE_MOST)
    }
}

/// The target of a card of 8 GB or less (system budget up to
/// [`SMALL_CARD`]) as a share of the budget: 85%. Larger cards: none.
///
/// Why a small card may want a lower target than the budget less a
/// sixteenth: the budget moves by hundreds of MB while the title runs, and
/// the runtime's and the driver's own memory, which no pool names, grows
/// with it; on a card of 8 GB the sixteenth is under 512 MB. Two release
/// runs on a budget of 7.1 GB went to 11.8 and 13.6 GB in use and the device
/// was removed (the module comment). A lower target has the kept mip
/// textures dropped sooner, so more texture churn; it is on by itself
/// since 2026-12-12 (the card's memory decides, [`note_card_for_auto`]).
fn small_card_percent(system: u64) -> Option<u64> {
    (system > 0 && system <= SMALL_CARD).then_some(85)
}

/// [`small_card_percent`] holds unless `PALMLINE_SMALL_CARD_TARGET=0`:
/// testers on cards of 8 GB still lost the device with the usual target.
fn small_card_asked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_unless_off("PALMLINE_SMALL_CARD_TARGET");
        if !on {
            tracing::info!("card memory: no 85% target on a card of 8 GB or less (PALMLINE_SMALL_CARD_TARGET=0)");
        }
        on
    })
}

/// The largest system budget [`small_card_percent`] holds at.
const SMALL_CARD: u64 = 8704 << 20;

/// A lower target as a share of the budget (`PALMLINE_VRAM_TARGET_PCT`, 50
/// to 95; AMD advises staying under 80%), on any card. Unset: the usual
/// target, or [`small_card_percent`]'s where that is asked for. A lower
/// target drops the kept mip textures sooner; 95 keeps the usual target on
/// a small card.
fn target_percent() -> Option<u64> {
    static PCT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *PCT.get_or_init(|| {
        let pct = percent_of(std::env::var("PALMLINE_VRAM_TARGET_PCT").ok().as_deref());
        if let Some(pct) = pct {
            tracing::info!(pct, "card memory: target as a share of the budget (PALMLINE_VRAM_TARGET_PCT)");
        }
        pct
    })
}

/// [`target_percent`]'s value from the variable's text, held to 50 to 95.
fn percent_of(text: Option<&str>) -> Option<u64> {
    text?.trim().parse::<u64>().ok().map(|p| p.clamp(50, 95))
}

/// The most looks [`BudgetMean`] averages.
const BUDGET_MEAN_MOST: usize = 32;

/// `PALMLINE_VRAM_BUDGET_MEAN=<n>` (2 to 32): the budget the layer goes by
/// rises only as the mean of the system's last `n` budgets does, so a budget
/// that swings up and down does not have the kept textures shed and grow
/// back. A lower budget is taken at once (never above the system's current
/// one). Unset, or under 2: the system's as it comes. The idea is
/// JustNowaa/JustCity's (e4016e7d, Darner lineage, which averages 32),
/// by way of ByBogdy's victory-bogdy.
fn budget_mean_looks() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        let n = looks_of(std::env::var("PALMLINE_VRAM_BUDGET_MEAN").ok().as_deref());
        if n != 0 {
            tracing::info!(looks = n, "card memory: budget smoothed over the last looks (PALMLINE_VRAM_BUDGET_MEAN)");
        }
        n
    })
}

/// [`budget_mean_looks`]'s value from the variable's text: 0 (off) under 2.
fn looks_of(text: Option<&str>) -> usize {
    text.and_then(|v| v.trim().parse::<usize>().ok()).map_or(0, |n| if n < 2 { 0 } else { n.min(BUDGET_MEAN_MOST) })
}

/// The system's budget at the last looks, the oldest overwritten.
struct BudgetMean {
    budgets: [u64; BUDGET_MEAN_MOST],
    len: usize,
    next: usize,
}

impl BudgetMean {
    const fn new() -> BudgetMean {
        BudgetMean { budgets: [0; BUDGET_MEAN_MOST], len: 0, next: 0 }
    }

    /// Notes `system` and returns the budget to go by over the last `n`
    /// looks: the lower of `system` and their mean. `n == 0`: `system`.
    fn smoothed(&mut self, system: u64, n: usize) -> u64 {
        if n == 0 {
            return system;
        }
        let n = n.min(BUDGET_MEAN_MOST);
        self.budgets[self.next % n] = system;
        self.next = (self.next + 1) % n;
        self.len = (self.len + 1).min(n);
        let sum: u128 = self.budgets[..self.len].iter().map(|&b| u128::from(b)).sum();
        let mean = (sum / self.len as u128) as u64;
        system.min(mean)
    }
}

/// The least margin between the budget and the target.
const MARGIN_LEAST: u64 = 256 << 20;
/// The least margin on a small card ([`margin`]).
const SMALL_MARGIN_LEAST: u64 = 160 << 20;

/// The margin between a `budget` and the target: a sixteenth of it, at
/// least [`MARGIN_LEAST`]; on a `small` card a thirty-second, at least
/// [`SMALL_MARGIN_LEAST`]. A sixteenth held a 6 GB laptop card at 4.7-4.8 GB
/// of a budget of 5226 MB that never moved over five runs, with far
/// streamed textures thinned for want of room; with a thirty-second (163 MB
/// there) the card held 4967 MB, never past the target nor the budget in 17
/// summaries (larpcity/larp f5fb9e2, #5690, Szekely Daniel, GPL-3.0). Cards
/// of 10 GiB and more keep the sixteenth.
fn margin(budget: u64, small: bool) -> u64 {
    if small { (budget / 32).max(SMALL_MARGIN_LEAST) } else { (budget / 16).max(MARGIN_LEAST) }
}

/// Whether a small card's target keeps the smaller margin ([`margin`]):
/// `PALMLINE_SMALL_CARD_MARGIN=0` gives it the sixteenth of larger cards.
fn small_margin() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_unless_off("PALMLINE_SMALL_CARD_MARGIN");
        if !on {
            tracing::info!("card memory: a small card's target keeps a sixteenth of the budget (PALMLINE_SMALL_CARD_MARGIN=0)");
        }
        on
    })
}

/// A switch that is on unless set to an off word (`0`, `off`, ...).
pub(crate) fn on_unless_off(name: &str) -> bool {
    std::env::var_os(name).is_none() || palmline_core::switch::on(name)
}

/// The memory under which a card is small.
const SMALL_UNDER: u64 = 10 << 30;

/// Whether a card is small: its dedicated memory (`physical`, its size, not
/// the budget, which moves with other processes and `--card-budget`) is
/// under 10 GiB; on a UMA adapter, whose dedicated memory is only a small
/// carve-out, its process `budget` is. Unknown (0) is not small. As the
/// automatic stream budget classifies cards (`crate::pager`).
pub(crate) fn small_card_of(physical: u64, uma: bool, budget: u64) -> bool {
    let memory = if uma { budget } else { physical };
    memory != 0 && memory < SMALL_UNDER
}

/// The card's room under the target at the last look, with the count of
/// looks it is from, in one word ([`room`]): the count in the high 32 bits,
/// the room in the low 32 in [`ROOM_UNIT`]s, [`NO_FIGURES`] where the system
/// reports none. One word, so that a reader never pairs one look's count
/// with another look's room. Before a look: count 0, no figures. After
/// LinkoArts 57c944b2 (linkoovosh, GPL-3.0).
static ROOM_LOOK: AtomicU64 = AtomicU64::new(NO_FIGURES as u64);
/// The room's unit in [`ROOM_LOOK`]: the pager's (64 KiB), rounded down.
const ROOM_UNIT: u64 = 64 << 10;
const NO_FIGURES: u32 = u32::MAX;

/// A look that gave `room` (`None`: no figures), published in `word` in one
/// store with the next count of looks (wrapping at 32 bits; a count is only
/// compared with another for change).
fn publish_room(word: &AtomicU64, room: Option<u64>) {
    let units = room.map_or(NO_FIGURES, |r| (r / ROOM_UNIT).min(u64::from(NO_FIGURES - 1)) as u32);
    let _ = word.fetch_update(std::sync::atomic::Ordering::Release, Relaxed, |w| {
        Some((((w >> 32).wrapping_add(1) & 0xFFFF_FFFF) << 32) | u64::from(units))
    });
}

/// The count of looks and the room (`None`: no figures) in `word`, both of
/// one look ([`publish_room`]).
fn read_room(word: &AtomicU64) -> (u64, Option<u64>) {
    let w = word.load(std::sync::atomic::Ordering::Acquire);
    let units = w as u32;
    (w >> 32, (units != NO_FIGURES).then(|| u64::from(units) * ROOM_UNIT))
}

/// The card's room under the target as of the last look, `None` where the
/// system reports no figures, with the count of looks it is from. Takes no
/// look: for a caller under a lock of the title's (`crate::pager`), under
/// which this module's lock and the system's figures must not be taken.
pub(crate) fn room() -> (u64, Option<u64>) {
    read_room(&ROOM_LOOK)
}

/// The adapter's dedicated memory, asked once ([`small_card_of`]).
static PHYSICAL: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
/// The bounds of [`Figures::reserve`].
const RESERVE_LEAST: u64 = 256 << 20;
const RESERVE_MOST: u64 = 1 << 30;

/// The system's commit kept free of the card's growth: an eighth of the
/// commit limit, at least this.
const COMMIT_RESERVE_LEAST: u64 = 4 << 30;

/// What the card's use may grow by, from the system's commit: what is free
/// of it (`avail`) beyond the reserve, an eighth of its `limit` and at least
/// [`COMMIT_RESERVE_LEAST`], or `asked` in its place.
fn room_of(avail: u64, limit: u64, asked: Option<u64>) -> u64 {
    avail.saturating_sub(asked.unwrap_or((limit / 8).max(COMMIT_RESERVE_LEAST)))
}

/// The reserve `PALMLINE_COMMIT_RESERVE_GB` names in place of [`room_of`]'s
/// own: a larger one has a PC with commit to spare behave as one without
/// (to see the bound at work), a smaller one lets the cache take more.
fn asked_reserve() -> Option<u64> {
    static ASKED: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *ASKED.get_or_init(|| {
        let gb = std::env::var("PALMLINE_COMMIT_RESERVE_GB").ok()?.trim().parse::<u64>().ok()?;
        tracing::info!(gb, "card memory: the system's commit kept free of the card's growth (PALMLINE_COMMIT_RESERVE_GB)");
        Some(gb << 30)
    })
}

/// [`room_of`] the system's figures now; `u64::MAX` where it gives none.
fn commit_room() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 || m.ullTotalPageFile == 0 {
        return u64::MAX;
    }
    room_of(m.ullAvailPageFile, m.ullTotalPageFile, asked_reserve())
}

/// How long figures are held when no frame begins (a load).
const HELD: Duration = Duration::from_millis(50);

/// The last look at the system: the frame and the time of it, what it
/// gave, and the bytes of the streamed textures' heaps then.
struct Look {
    frame: u64,
    at: Option<Instant>,
    figures: Option<Figures>,
    heaps: u64,
    /// The system's budget at the last looks ([`budget_mean_looks`]).
    budgets: BudgetMean,
    /// The bytes [`may_place`] allowed against exactly these figures: kept
    /// with them under the one lock, so a reservation can neither be made
    /// against one look's use and counted against the next's, nor be lost
    /// to a look made between its reading and its taking.
    placed: u64,
}

static LOOK: Mutex<Look> =
    Mutex::new(Look { frame: 0, at: None, figures: None, heaps: 0, budgets: BudgetMean::new(), placed: 0 });

impl Look {
    /// Takes `bytes` for a placement against these figures (four fifths of
    /// the budget less the use); with no figures, it may.
    fn reserve(&mut self, bytes: u64) -> bool {
        let Some(f) = self.figures else { return true };
        match reserve_placement(self.placed, f.used, f.budget / 10 * 8, bytes) {
            Some(placed) => {
                self.placed = placed;
                true
            }
            None => false,
        }
    }
}

/// The figures of this frame and the streamed textures' heaps' bytes at the
/// look that gave them; the system is asked at the first call of a frame
/// (and after [`HELD`] where none begins). `None`: the system reports none,
/// or no host is made yet (the frame line's telemetry asks too, and must
/// not make one).
fn look() -> (Option<Figures>, u64) {
    locked_look().map_or((None, 0), |l| (l.figures, l.heaps))
}

/// [`look`], its lock held: what it gave and what was placed against it.
/// `None` before a host is made.
fn locked_look() -> Option<std::sync::MutexGuard<'static, Look>> {
    // Before the look is kept: a later caller with a host gets its own.
    let host = crate::host::host_if_initialized()?;
    let frame = crate::frame::current();
    let mut guard = LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.at.is_some_and(|at| guard.frame == frame && at.elapsed() < HELD) {
        return Some(guard);
    }
    let l = &mut *guard;
    let asked = match ASKED.load(Relaxed) {
        0 => wine_budget(|| host.adapter_memory()),
        a => a,
    };
    let commit_room = commit_room();
    let physical = *PHYSICAL.get_or_init(|| host.adapter_memory());
    let uma = host.is_uma();
    let budgets = &mut l.budgets;
    l.figures = host.video_memory().map(|[system, used, ..]| {
        let smoothed = budgets.smoothed(system, budget_mean_looks());
        let small = small_card_of(physical, uma, system);
        note_card_for_auto(physical, uma, system);
        Figures { budget: if asked == 0 { smoothed } else { smoothed.min(asked) }, system, used, commit_room, small }
    });
    publish_room(&ROOM_LOOK, l.figures.map(|f| f.target().saturating_sub(f.used)));
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    l.placed = 0;
    (l.frame, l.at) = (frame, Some(Instant::now()));
    add(LOOKS, 1);
    if l.figures.is_some_and(|f| f.used > f.target()) {
        add(LOOKS_OVER, 1);
    }
    Some(guard)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// Last available sample for logging. Calling look here could refresh the
/// budget and reset the allocation counters just to produce a report.
pub(crate) fn last_figures() -> Option<Figures> {
    LOOK.try_lock().ok()?.figures
}

/// The texture detail the player asked for (`palmline_game` `settings.rs`
/// `Target::TextureDetail`): how many levels below the title's choice every
/// streamed texture is asked for, 0 to 2. The title's own band choice is
/// replaced whole by one that takes this many bands off its answer
/// (`apps/palmline` `hooks.rs` `stream_band`); the title then drops the
/// levels through its own jobs and sets its own views. Textures loaded
/// whole with their resource have no bands and keep every level.
static TEXTURE_DROP: AtomicU64 = AtomicU64::new(0);

/// Whether the title's band choice is the layer's (`stream_band` placed).
static TEXTURE_DROP_PLACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The player's texture detail: `levels` below the title's choice, or
/// [`TEXTURE_DROP_AUTO`]: as many as the card's memory calls for
/// ([`auto_texture_drop`]).
pub fn ask_texture_drop(levels: u32) {
    let levels = if levels == TEXTURE_DROP_AUTO { levels } else { levels.min(MOST_TEXTURE_DROP) };
    if TEXTURE_DROP.swap(u64::from(levels), Relaxed) != u64::from(levels) {
        if levels == TEXTURE_DROP_AUTO {
            tracing::info!("card memory: streamed textures by the card's memory (texture detail auto)");
        } else {
            tracing::info!("card memory: streamed textures {levels} levels below the title's choice");
        }
    }
}

/// The texture detail's value for "auto" (`palmline_game` `settings.rs`).
pub const TEXTURE_DROP_AUTO: u32 = 3;

/// The levels "auto" takes, set at the first look at the card
/// ([`note_card_for_auto`]); 0 until then.
static AUTO_DROP: AtomicU64 = AtomicU64::new(0);

/// The levels "auto" takes on a card of `memory` bytes (the dedicated
/// memory; on a card that shares the PC's memory, the system's budget).
/// The title's streaming is sized for a Series X (10 GiB of its memory on
/// the card's side): a card of 12 GB holds it, a card of 8 or 10 GB keeps
/// it only one level down, a card of 6 GB or less two. 0: no figure, full.
pub(crate) fn auto_texture_drop(memory: u64) -> u32 {
    const GIB: u64 = 1 << 30;
    match memory {
        0 => 0,
        m if m < 7 * GIB + GIB / 2 => 2,
        m if m < 11 * GIB + GIB / 2 => 1,
        _ => 0,
    }
}

/// Sets "auto"'s levels from the card, once.
fn note_card_for_auto(physical: u64, uma: bool, system: u64) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let memory = if uma { system } else { physical };
        let levels = auto_texture_drop(memory);
        AUTO_DROP.store(u64::from(levels), Relaxed);
        tracing::info!(
            "card memory: {} MB on the card{}; texture detail auto is {levels} levels down, the small-card target is {}",
            memory >> 20,
            if uma { " (shared with the PC, its budget)" } else { "" },
            if small_card_percent(system).is_some() && small_card_asked() { "on (85%)" } else { "off" },
        );
    });
}

/// The most levels [`ask_texture_drop`] takes: the bands are four, and the
/// coarsest stays.
const MOST_TEXTURE_DROP: u32 = 2;

/// The levels below the title's choice; read at every band the title
/// chooses.
pub fn texture_drop() -> u32 {
    match TEXTURE_DROP.load(Relaxed) as u32 {
        TEXTURE_DROP_AUTO => AUTO_DROP.load(Relaxed) as u32,
        levels => levels,
    }
}

/// The levels below the title's choice for a texture the title put in
/// `band` (0 the coarsest, 3 the finest and nearest): the player's texture
/// detail, or the streaming pressure's where that asks for more
/// ([`Pressure`]). Called at every band the title chooses; the pressure is
/// stepped by the frame ([`pressure_tick`]), not here: the title chooses
/// bands only when it looks at a texture again, which may be seldom.
pub fn band_drop(band: u32) -> u32 {
    texture_drop().max(adaptive_drop(PRESSURE_LEVEL.load(Relaxed) as u32, band))
}

/// The levels the streaming pressure `level` takes off a texture in `band`:
/// the farthest bands first, the nearest last, so what is in front of the
/// camera keeps its detail longest.
///
/// | level | bands 0-1 (far) | band 2 | band 3 (near) |
/// |-------|-----------------|--------|---------------|
/// | 0     | 0               | 0      | 0             |
/// | 1     | 1               | 0      | 0             |
/// | 2     | 1               | 1      | 0             |
/// | 3     | 2               | 1      | 1             |
/// | 4     | 2               | 2      | 2             |
fn adaptive_drop(level: u32, band: u32) -> u32 {
    let far = band <= 1;
    match level {
        0 => 0,
        1 => u32::from(far),
        2 => u32::from(band <= 2),
        3 => 1 + u32::from(far),
        _ => MOST_TEXTURE_DROP,
    }
}

/// The streaming pressure, on a small card ([`small_card_of`]): how far the
/// streamed textures are thinned below the title's choice, by distance
/// ([`adaptive_drop`]), so that the title's streamed pool and the card hold
/// what is near and needed now (larpcity/larp f5fb9e2, #5690, Szekely
/// Daniel, GPL-3.0; there, on an RTX 3060 Laptop 6 GB, the refusals went
/// from 3.6 million a minute to about none outside scene loads, roads and
/// faces loaded after scene changes, fps unchanged within noise).
///
/// The title's streaming is sized for a console's memory. On a small card
/// its pool fills, and the title then retries the loads refused at the
/// pool's budget without end: millions of refusals a minute, each under its
/// pager's lock, and the refused models (roads, faces) left out. Thinning far
/// textures gives that room back to what is near, which the title then
/// streams by its own jobs; its own priorities stay its own.
///
/// Stepped once a frame: up one level after [`RAISE_FRAMES`] frames in a row
/// with refused hand-outs or the card's use past its target; down one after
/// a calm of [`LOWER_FRAMES`] frames (no refusals, the pool under nine
/// tenths of its budget, the card under its target), the calm asked for
/// doubling each time a lowering is undone soon after ([`BOUNCE_FRAMES`]),
/// up to [`MOST_BOUNCES`] doublings. The card past its target alone raises
/// to [`CARD_OVER_MOST`] at most. A card with room stays at level 0; cards
/// of 10 GiB and more are never stepped. `PALMLINE_STREAM_PRESSURE=0` turns
/// it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pressure {
    level: u32,
    /// Frames in a row under pressure, and calm.
    hot: u32,
    calm: u32,
    /// Lowerings undone soon after, which lengthen the calm asked for.
    bounces: u32,
    /// Frames since the last lowering (saturating).
    since_lower: u32,
}

/// One frame's figures for [`Pressure::step`].
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// Hand-outs refused since the last step.
    refused: u64,
    /// The pool's use in thousandths of its budget.
    pool_milli: u64,
    /// The card's use is past the layer's target.
    card_over: bool,
}

const MOST_PRESSURE: u32 = 4;
/// The most the card past its target raises the pressure to (far and middle
/// bands thinned, the nearest whole): much of the card's use is no streamed
/// texture's, and thinning the near ones for it would blur them for good.
const CARD_OVER_MOST: u32 = 2;
const RAISE_FRAMES: u32 = 8;
const LOWER_FRAMES: u32 = 450;
const BOUNCE_FRAMES: u32 = 300;
const MOST_BOUNCES: u32 = 3;

impl Pressure {
    /// At level 0, with no lowering behind it.
    const NEW: Pressure = Pressure { level: 0, hot: 0, calm: 0, bounces: 0, since_lower: u32::MAX };

    /// Steps by one frame's figures; the new level if it changed.
    fn step(&mut self, s: Sample) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        let card_pressed = s.card_over && self.level < CARD_OVER_MOST;
        if s.refused > 0 || card_pressed {
            self.calm = 0;
            self.hot += 1;
            if self.hot >= RAISE_FRAMES && self.level < MOST_PRESSURE {
                self.hot = 0;
                if self.since_lower <= BOUNCE_FRAMES {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                }
                self.level += 1;
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        if s.pool_milli >= 900 || (s.card_over && self.level <= CARD_OVER_MOST) {
            // Full but taking what it asks for: hold.
            self.calm = 0;
            return None;
        }
        self.calm += 1;
        if self.level > 0 && self.calm >= LOWER_FRAMES << self.bounces {
            self.calm = 0;
            self.level -= 1;
            self.since_lower = 0;
            if self.level == 0 {
                self.bounces = self.bounces.saturating_sub(1);
            }
            return Some(self.level);
        }
        None
    }
}

/// [`Pressure::level`], read at every band.
static PRESSURE_LEVEL: AtomicU64 = AtomicU64::new(0);
/// The frame the pressure was last stepped in.
static PRESSURE_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
/// The pressure and the refusal count at its last step.
static PRESSURE: Mutex<(Pressure, u64)> = Mutex::new((Pressure::NEW, 0));

/// Whether the streaming pressure runs (on small cards):
/// `PALMLINE_STREAM_PRESSURE=0` turns it off.
fn pressure_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_unless_off("PALMLINE_STREAM_PRESSURE");
        if !on {
            tracing::info!("card memory: no streaming pressure on small cards (PALMLINE_STREAM_PRESSURE=0)");
        }
        on
    })
}

/// Steps the pressure once for the title's frame `frame`; called as the
/// frame begins (`crate::frame`). A second call for the same frame does
/// nothing; nor does a call on a card that is not small or with no figures.
pub(crate) fn pressure_tick(frame: u64) {
    if !pressure_on() {
        return;
    }
    let last = PRESSURE_FRAME.load(Relaxed);
    if last == frame || PRESSURE_FRAME.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let Some((refused_total, used, budget)) = crate::pager::pressure_sample() else { return };
    let Some(f) = figures().filter(|f| f.small) else { return };
    let Ok(mut g) = PRESSURE.try_lock() else { return };
    let (p, seen) = &mut *g;
    let refused = refused_total.saturating_sub(*seen);
    *seen = refused_total;
    let card_over = f.used > f.target();
    let pool_milli = if budget == 0 { 0 } else { (u128::from(used) * 1000 / u128::from(budget)) as u64 };
    if let Some(level) = p.step(Sample { refused, pool_milli, card_over }) {
        PRESSURE_LEVEL.store(u64::from(level), Relaxed);
        tracing::info!(
            level,
            pool_mb = used >> 20,
            budget_mb = budget >> 20,
            refused,
            card_over,
            "streaming pressure: far streamed textures thinned to level {level} of {MOST_PRESSURE} (0: as the title \
             chooses); the nearest keep their detail longest (PALMLINE_STREAM_PRESSURE=0 turns this off)"
        );
    }
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect.
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        String::new()
    } else {
        palmline_core::i18n::text("status.texture_drop_inactive").to_owned()
    }
}

/// Whether the streamed textures' heaps may grow by `bytes`: the use, with
/// what those heaps grew by since the frame's look, stays at or under the
/// target. With no figures, they may.
pub(crate) fn may_grow(bytes: u64) -> bool {
    let (Some(f), at_look) = look() else { return true };
    let grown = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps.saturating_sub(at_look));
    f.used.saturating_add(grown).saturating_add(bytes) <= f.target()
}

/// Whether a copy of title memory of `bytes` may be made in the card's
/// memory instead of the PC's (`crate::shadow`): with it the use stays
/// under four fifths of the budget. Copies are made as the world loads,
/// before its textures and targets are on the card: the fifth is theirs.
/// With no figures, it may. What was allowed since the frame's look is
/// counted with the use: a load makes many copies between two looks.
pub(crate) fn may_place(bytes: u64) -> bool {
    locked_look().is_none_or(|mut look| look.reserve(bytes))
}

/// What is `placed` after taking `bytes` of `limit` less `used`; `None` if
/// they do not fit (or the sums overflow). Taken under [`LOOK`]'s lock, so
/// two racing callers cannot both take the last bytes (TibixDev, larp-amd
/// pull request 727, iceboerg00/larp-amd b53f699), nor take them against
/// figures a look has replaced meanwhile (bashhie/argenlarp d58d51c).
fn reserve_placement(placed: u64, used: u64, limit: u64, bytes: u64) -> Option<u64> {
    let next = placed.checked_add(bytes)?;
    (next <= limit.checked_sub(used)?).then_some(next)
}

/// Whether the host copies of the title's alias pool share memory as the
/// title's resources share pages (`crate::poolheap`): on a card whose
/// budget is under [`SHARE_UNDER`]. Sharing saves memory and nothing else,
/// so a card with room keeps a host copy of its own for each resource.
/// `PALMLINE_ALIAS_SHARE=1` or `0` says it for the run, whatever the card.
pub(crate) fn share_pool() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| match std::env::var("PALMLINE_ALIAS_SHARE").as_deref() {
            Ok("1") => Some(true),
            Ok("0") => Some(false),
            _ => None,
        });
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static BY_BUDGET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_BUDGET.get() {
        Some(&share) => share,
        None => {
            if crate::host::is_uma_if_ready() {
                *BY_BUDGET.get_or_init(|| true)
            } else {
                figures().is_some_and(|f| *BY_BUDGET.get_or_init(|| f.budget < SHARE_UNDER))
            }
        }
    })
}

/// The budget under which the alias pool's host copies share memory
/// ([`share_pool`]): as a Series S, with a host copy each, the layer held
/// 9.4 to 9.7 GB on the card. (The system's budget is under the card's
/// size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes.
pub(crate) const KEPT_DROPPED: usize = 2;
pub(crate) const KEPT_DROPPED_BYTES: usize = 3;
/// Textures placed in a heap made past the target (no room in the heaps
/// there were), and textures larger than a heap, given one of their own.
pub(crate) const PAST_TARGET: usize = 4;
pub(crate) const OWN_HEAP: usize = 5;
/// Streamed textures placed; those of them placed on 4 KiB, and the bytes
/// that took less than the default alignment would have
/// (`crate::texheap`).
pub(crate) const PLACED: usize = 6;
pub(crate) const PLACED_SMALL: usize = 7;
pub(crate) const PLACED_SMALL_SAVED: usize = 8;
const COUNTS: usize = 9;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// The budget's part of the account's line (`crate::hostmem` `line`), with
/// `kept` bytes of kept textures and the account `a`; the counts are since
/// the last call.
pub(crate) fn line(a: &crate::hostmem::Account, kept: u64) -> String {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].swap(0, Relaxed));
    let mb = |b: u64| b >> 20;
    let Some(f) = figures() else {
        return "; the card's budget: the system reports no figures, so nothing is bounded".to_owned();
    };
    let mut by = [0u64; CLASSES.len()];
    for (pool, bytes) in a.largest(crate::hostmem::Place::Card) {
        by[class(pool) as usize] += bytes;
    }
    // The kept textures are the streamed pool's cache; the heaps' free
    // space is nobody's.
    let kept = kept.min(by[Class::TitleDemand as usize]);
    by[Class::TitleDemand as usize] -= kept;
    by[Class::Cache as usize] += kept + a.free[crate::hostmem::Place::Card as usize];
    let named: u64 = by.iter().sum();
    by[Class::Required as usize] += f.used.saturating_sub(named);
    let classes = CLASSES.iter().map(|&(class, name)| format!("{name} {}", mb(by[class as usize]))).collect::<Vec<_>>().join(", ");
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        format!(
            "; the streamed textures' heaps: {blocks} of {} MB, {} MB in heaps of one texture",
            mb(crate::texheap::block()),
            mb(all.saturating_sub(pooled))
        )
    });
    format!(
        "; the card's budget: target {} of a budget of {}{}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; since the last line: {} of {} looks over the target, {} kept textures dropped for \
         it ({} MB), {} textures placed in a heap made past it, {} given a heap of their own; of {} streamed textures \
         placed {} on 4 KiB, {} MB less than at 64 KiB",
        mb(f.target()),
        mb(f.budget),
        if f.budget >= f.system {
            ""
        } else if budget_mean_looks() != 0 {
            " (PALMLINE_VRAM_BUDGET_MEAN, or one named)"
        } else if ASKED.load(Relaxed) == 0 {
            " (Wine default)"
        } else {
            " (--card-budget)"
        },
        if f.bound_by_commit() {
            format!(" (bound by the system's commit: {} MB of room)", mb(f.commit_room))
        } else {
            String::new()
        },
        if f.used > f.target() { "over" } else { "under" },
        mb(f.used.abs_diff(f.target())),
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    // tupacfan04, TrustNo1/Darner L8 (1a42281)
    #[test]
    fn wine_default_leaves_three_gib_of_the_card() {
        assert_eq!(wine_default(false, 16 * GB), None);
        assert_eq!(wine_default(true, 0), None);
        assert_eq!(wine_default(true, 16 * GB), Some(13 * GB));
        assert_eq!(wine_default(true, 8 * GB), Some(5 * GB));
        assert_eq!(wine_default(true, 4 * GB), Some(2 * GB));
        assert_eq!(wine_default(true, 2 * GB), None);
    }

    fn a_look(budget: u64, used: u64) -> Look {
        Look {
            frame: 0,
            at: None,
            figures: Some(Figures { budget, system: budget, used, commit_room: u64::MAX, small: false }),
            heaps: 0,
            budgets: BudgetMean::new(),
            placed: 0,
        }
    }

    #[test]
    fn only_one_racing_request_can_take_the_last_bytes() {
        // Four fifths of 30 is 24; 16 in use: one of the eight takes 8.
        let look = Mutex::new(a_look(30, 16));
        let barrier = std::sync::Barrier::new(8);
        let winners = std::thread::scope(|s| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| {
                        barrier.wait();
                        look.lock().unwrap().reserve(8)
                    })
                })
                .collect();
            workers.into_iter().map(|w| usize::from(w.join().unwrap())).sum::<usize>()
        });
        assert_eq!(winners, 1);
        assert_eq!(look.lock().unwrap().placed, 8);
        assert_eq!(reserve_placement(0, 25, 24, 0), None);
        assert_eq!(reserve_placement(8, 0, u64::MAX, u64::MAX), None);
        assert_eq!(reserve_placement(8, 16, 24, 0), Some(8));
    }

    /// Reservations against one look's figures: refused or overflowing ones
    /// change nothing; with no figures every one may.
    #[test]
    fn reservations_are_kept_with_their_figures() {
        let mut look = a_look(100, 40);
        assert!(look.reserve(40));
        assert!(!look.reserve(1));
        assert!(!look.reserve(u64::MAX));
        assert_eq!(look.placed, 40);
        look.figures = Some(Figures { budget: u64::MAX, system: u64::MAX, used: u64::MAX, commit_room: u64::MAX, small: false });
        look.placed = 0;
        assert!(!look.reserve(1));
        assert_eq!(look.placed, 0);
        look.figures = None;
        assert!(look.reserve(7));
        assert_eq!(look.placed, 0);
    }

    #[test]
    fn the_commit_bounds_the_target_only_where_it_is_short() {
        // This PC: 96 GB of commit and more, 60 GB free: the card's target holds.
        let roomy =
            Figures { budget: 31 * GB, system: 31 * GB, used: 12 * GB, commit_room: room_of(60 * GB, 110 * GB, None), small: false };
        assert!(!roomy.bound_by_commit());
        assert_eq!(roomy.target(), roomy.card_target());
        // A PC of 32 GB with a commit limit of 42 GB, 9 GB of it free: the
        // reserve is 5.25 GB (an eighth), so the card may grow by 3.75 GB.
        let short =
            Figures { budget: 31 * GB, system: 31 * GB, used: 12 * GB, commit_room: room_of(9 * GB, 42 * GB, None), small: false };
        assert!(short.bound_by_commit());
        assert_eq!(short.target(), 12 * GB + 9 * GB - 42 * GB / 8);
        // Past the reserve already: the target is the use, so the cache gives way.
        let past = Figures { commit_room: room_of(2 * GB, 42 * GB, None), ..short };
        assert_eq!(past.target(), past.used);
        // No figures from the system: no bound.
        let unknown = Figures { commit_room: u64::MAX, ..short };
        assert_eq!(unknown.target(), unknown.card_target());
    }

    #[test]
    fn the_target_switches_read_their_values_and_only_small_cards_are_small() {
        assert_eq!(percent_of(None), None);
        assert_eq!(percent_of(Some(" 80 ")), Some(80));
        assert_eq!(percent_of(Some("20")), Some(50));
        assert_eq!(percent_of(Some("100")), Some(95));
        assert_eq!(percent_of(Some("most")), None);
        assert_eq!(looks_of(None), 0);
        assert_eq!(looks_of(Some("1")), 0);
        assert_eq!(looks_of(Some("8")), 8);
        assert_eq!(looks_of(Some("64")), BUDGET_MEAN_MOST);
        assert_eq!(small_card_percent(0), None);
        assert_eq!(small_card_percent(7 * GB), Some(85));
        assert_eq!(small_card_percent(SMALL_CARD), Some(85));
        assert_eq!(small_card_percent(SMALL_CARD + 1), None);
    }

    #[test]
    fn auto_texture_detail_follows_the_card() {
        let gb = |g: u64| g << 30;
        assert_eq!(auto_texture_drop(0), 0, "no figure: full");
        assert_eq!(auto_texture_drop(gb(4)), 2);
        assert_eq!(auto_texture_drop(gb(6)), 2);
        assert_eq!(auto_texture_drop(gb(8)), 1);
        assert_eq!(auto_texture_drop(gb(10)), 1);
        assert_eq!(auto_texture_drop(gb(12)), 0);
        assert_eq!(auto_texture_drop(gb(32)), 0);
        assert!(TEXTURE_DROP_AUTO > MOST_TEXTURE_DROP, "auto is no level count");
    }

    #[test]
    fn the_budget_mean_rises_slowly_and_falls_at_once() {
        let mut m = BudgetMean::new();
        assert_eq!(m.smoothed(100, 0), 100);
        assert_eq!(m.smoothed(50, 0), 50);
        let mut m = BudgetMean::new();
        assert_eq!(m.smoothed(100, 4), 100);
        assert_eq!(m.smoothed(200, 4), 150);
        assert_eq!(m.smoothed(200, 4), 166);
        assert_eq!(m.smoothed(200, 4), 175);
        assert_eq!(m.smoothed(200, 4), 200);
        assert_eq!(m.smoothed(80, 4), 80);
    }

    #[test]
    fn a_small_cards_margin_is_a_thirty_second_and_large_cards_keep_a_sixteenth() {
        const MIB: u64 = 1 << 20;
        // A 6 GB laptop's budget: 5226 MB, the margin 163 MB.
        assert_eq!(margin(5226 * MIB, true), 5226 * MIB / 32);
        // A small budget keeps the least margin.
        assert_eq!(margin(4096 * MIB, true), 160 * MIB);
        // An 8 GB card's budget of 7.2 GB: 230 MB instead of 460.
        assert_eq!(margin(7372 * MIB, true), 7372 * MIB / 32);
        assert_eq!(margin(7372 * MIB, false), 7372 * MIB / 16);
        // A large card is unchanged.
        assert_eq!(margin(16 * GB, false), GB);
        assert_eq!(margin(3 * GB, false), 256 * MIB);
    }

    #[test]
    fn cards_under_ten_gib_are_small_by_their_size_and_uma_by_its_budget() {
        assert!(small_card_of(8 * GB, false, 7 * GB));
        assert!(small_card_of(6 * GB, false, 30 * GB));
        assert!(!small_card_of(10 * GB, false, 9 * GB));
        assert!(!small_card_of(16 * GB, false, 4 * GB));
        assert!(!small_card_of(0, false, 4 * GB));
        // UMA: the carve-out says nothing; the budget does.
        assert!(small_card_of(512 << 20, true, 8 * GB));
        assert!(!small_card_of(512 << 20, true, 16 * GB));
        assert!(!small_card_of(512 << 20, true, 0));
    }

    #[test]
    fn a_rooms_count_and_figures_come_from_one_look() {
        let word = AtomicU64::new(NO_FIGURES as u64);
        assert_eq!(read_room(&word), (0, None));
        publish_room(&word, Some(1600 << 20));
        assert_eq!(read_room(&word), (1, Some(1600 << 20)));
        // Rounded down to the unit, never up.
        publish_room(&word, Some((64 << 10) * 3 + 5));
        assert_eq!(read_room(&word), (2, Some((64 << 10) * 3)));
        publish_room(&word, None);
        assert_eq!(read_room(&word), (3, None));
        publish_room(&word, Some(0));
        assert_eq!(read_room(&word), (4, Some(0)));
    }

    const PRESSED: Sample = Sample { refused: 1000, pool_milli: 1000, card_over: false };
    const CALM: Sample = Sample { refused: 0, pool_milli: 700, card_over: false };

    fn run(p: &mut Pressure, s: Sample, frames: u32) -> Vec<u32> {
        (0..frames).filter_map(|_| p.step(s)).collect()
    }

    #[test]
    fn far_bands_are_thinned_first_and_the_nearest_last() {
        for level in 0..=MOST_PRESSURE {
            for band in 0..3 {
                assert!(adaptive_drop(level, band) >= adaptive_drop(level, band + 1), "level {level} band {band}");
            }
            if level < MOST_PRESSURE {
                for band in 0..=3 {
                    assert!(adaptive_drop(level, band) <= adaptive_drop(level + 1, band));
                }
            }
        }
        assert_eq!((0..=3).map(|b| adaptive_drop(0, b)).collect::<Vec<_>>(), [0, 0, 0, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(1, b)).collect::<Vec<_>>(), [1, 1, 0, 0]);
        assert_eq!((0..=3).map(|b| adaptive_drop(MOST_PRESSURE, b)).collect::<Vec<_>>(), [2, 2, 2, 2]);
    }

    #[test]
    fn a_card_with_room_is_never_thinned() {
        let mut p = Pressure::NEW;
        assert!(run(&mut p, CALM, 10_000).is_empty());
        assert!(run(&mut p, Sample { refused: 0, pool_milli: 950, card_over: false }, 10_000).is_empty());
        assert_eq!(p.level, 0);
    }

    #[test]
    fn refusals_raise_fast_and_calm_lowers_slowly() {
        let mut p = Pressure::NEW;
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
        assert!(run(&mut p, PRESSED, 1000).is_empty());
        // A full pool that takes what it asks for holds the level.
        assert!(run(&mut p, Sample { refused: 0, pool_milli: 990, card_over: false }, 10_000).is_empty());
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES - 1), Vec::<u32>::new());
        assert_eq!(run(&mut p, CALM, 1), [3]);
        let mut q = Pressure::NEW;
        assert_eq!(run(&mut q, Sample { refused: 0, pool_milli: 500, card_over: true }, RAISE_FRAMES), [1]);
    }

    #[test]
    fn the_card_past_its_target_thins_far_bands_only_and_holds() {
        const OVER: Sample = Sample { refused: 0, pool_milli: 500, card_over: true };
        let mut p = Pressure::NEW;
        assert_eq!(run(&mut p, OVER, 100_000), (1..=CARD_OVER_MOST).collect::<Vec<_>>());
        let hot = Sample { refused: 5, pool_milli: 1000, card_over: true };
        assert_eq!(run(&mut p, hot, RAISE_FRAMES * 2), [3, 4]);
        let levels = run(&mut p, OVER, 1_000_000);
        assert_eq!(levels.last(), Some(&CARD_OVER_MOST));
        assert!(levels.iter().all(|&l| l >= CARD_OVER_MOST));
    }

    #[test]
    fn a_lowering_undone_soon_after_asks_for_a_longer_calm() {
        let mut p = Pressure::NEW;
        run(&mut p, PRESSED, RAISE_FRAMES * 2);
        assert_eq!(p.level, 2);
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES), [1]);
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [2]);
        assert_eq!(p.bounces, 1);
        assert!(run(&mut p, CALM, LOWER_FRAMES * 2 - 1).is_empty());
        assert_eq!(run(&mut p, CALM, 1), [1]);
        for _ in 0..10 {
            run(&mut p, PRESSED, RAISE_FRAMES);
            run(&mut p, CALM, LOWER_FRAMES << MOST_BOUNCES);
        }
        assert!(p.bounces <= MOST_BOUNCES);
    }

    #[test]
    fn the_reserve_is_an_eighth_of_the_limit_and_at_least_four_gb() {
        assert_eq!(room_of(10 * GB, 16 * GB, None), 6 * GB);
        assert_eq!(room_of(40 * GB, 160 * GB, None), 20 * GB);
        assert_eq!(room_of(3 * GB, 16 * GB, None), 0);
        assert_eq!(room_of(60 * GB, 110 * GB, Some(55 * GB)), 5 * GB);
    }
}
