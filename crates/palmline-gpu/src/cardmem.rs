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
//! Past the budget itself, on every card, the card guard (`crate::cardguard`)
//! frees the title textures' let-go copies early and holds the streaming
//! pressure at a floor; it steps by time as well as by frames.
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
        | Pool::RayReconstruction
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
    /// The PC's memory shared with the card, of the same look.
    pub(crate) shared: Shared,
}

/// The PC's memory shared with the card (DXGI's non-local segment), as the
/// system accounts it to this process: where it moves what does not fit on
/// the card, and where uploads live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shared {
    /// Its budget in bytes; 0 where the system names none.
    pub(crate) budget: u64,
    /// Its use in bytes.
    pub(crate) used: u64,
    /// Within the last twentieth of its budget, on a card known to be
    /// discrete ([`Shared::of`]).
    pub(crate) tight: bool,
}

impl Shared {
    /// No figures of the shared memory: never tight (tests).
    #[cfg(test)]
    pub(crate) const NONE: Shared = Shared { budget: 0, used: 0, tight: false };

    /// The shared memory of a look: `budget` and `used`, on a card that is
    /// discrete (`Some(false)`), UMA (`Some(true)`) or not known (`None`).
    /// On a UMA card both segments may name the same memory, so only a card
    /// known to be discrete gives a second signal of pressure.
    pub(crate) fn of(budget: u64, used: u64, uma: Option<bool>) -> Shared {
        let tight = uma == Some(false) && budget != 0 && used >= budget - budget / SHARED_MARGIN_DIVISOR;
        Shared { budget, used, tight }
    }
}

/// The last twentieth of the shared memory's budget is left to the uploads
/// that need it ([`Shared::of`]).
const SHARED_MARGIN_DIVISOR: u64 = 20;

impl Figures {
    /// With the shared memory tight ([`Shared::tight`]) and `used` at three
    /// quarters of the budget or more: three quarters of the budget. Past
    /// that the card's memory is near full and what it moves out lands in a
    /// shared memory that is full as well, so the layer's optional uses of
    /// the card stop there.
    fn spill_cap(&self, used: u64) -> Option<u64> {
        let threshold = self.budget - self.budget / 4;
        (self.shared.tight && self.budget != 0 && used >= threshold).then_some(threshold)
    }

    /// Both the card's and the shared memory are tight ([`Figures::spill_cap`]).
    pub(crate) fn spill_pressure(&self) -> bool {
        self.spill_cap(self.used).is_some()
    }

    /// The card is under pressure: its use past the target
    /// ([`Figures::over_target`]), or both memories tight
    /// ([`Figures::spill_pressure`]).
    pub(crate) fn under_pressure(&self) -> bool {
        self.over_target() || self.spill_pressure()
    }

    /// The use is past the target. A budget of zero (a driver or a
    /// translation layer that reports none) says nothing about pressure: its
    /// target is zero and every byte in use would read as over it, thinning
    /// the textures for nothing. Placement keeps its own caps
    /// ([`Figures::placement_cap`]) and refusals still press ([`Pressure`]).
    pub(crate) fn over_target(&self) -> bool {
        self.budget != 0 && self.used > self.target()
    }

    /// The most the use may reach with a copy of title memory placed on the
    /// card ([`may_place`]), with `used_before` in use before it (the use
    /// and what was placed since the look): four fifths of the budget, or
    /// three quarters where both memories are tight from `used_before` on.
    /// A copy refused here goes to the shared memory, so one that starts
    /// under three quarters may still cross them, up to four fifths.
    fn placement_cap(&self, used_before: u64) -> u64 {
        self.spill_cap(used_before).unwrap_or(self.budget / 10 * 8)
    }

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

/// The adapter's dedicated memory, asked once ([`small_card_of`]).
static PHYSICAL: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

/// Whether the last look found a small card ([`small_card_of`]), for a
/// caller that must not take a look ([`small_card_seen`]).
static SMALL_LOOK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the card was a small one ([`small_card_of`]) at the last look;
/// false before one. Takes no look: for a caller under a lock of the
/// title's, as [`room`].
pub(crate) fn small_card_seen() -> bool {
    SMALL_LOOK.load(Relaxed)
}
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
    /// The count [`publish_room`] gave this look's room ([`figures_with_room_look`]).
    room_look: u64,
}

static LOOK: Mutex<Look> =
    Mutex::new(Look {
        frame: 0,
        at: None,
        figures: None,
        heaps: 0,
        budgets: BudgetMean::new(),
        placed: 0,
        room_look: 0,
    });

impl Look {
    /// Takes `bytes` for a placement against these figures (four fifths of
    /// the budget less the use, [`Figures::placement_cap`]); with no
    /// figures, it may.
    fn reserve(&mut self, bytes: u64) -> bool {
        let Some(f) = self.figures else { return true };
        let cap = f.placement_cap(f.used.saturating_add(self.placed));
        match reserve_placement(self.placed, f.used, cap, bytes) {
            Some(placed) => {
                self.placed = placed;
                true
            }
            None => false,
        }
    }
}

/// The card's room under the target at the last look, with the count of
/// looks it is from, in one word ([`room`]): the count in the high 32 bits,
/// the room in the low 32 in [`ROOM_UNIT`]s, [`NO_FIGURES`] where the system
/// reports none. One word, so a reader never pairs one look's count with
/// another look's room: two words, however ordered, let a reader take the
/// count of one look and the room of the next. Before a look: count 0, no
/// figures.
static ROOM_LOOK: AtomicU64 = AtomicU64::new(NO_FIGURES as u64);
/// The room's unit in [`ROOM_LOOK`]: the pager's own (it counts its use in
/// 64 KiB). A room is rounded down to it, never up past what the look gave.
const ROOM_UNIT: u64 = 64 << 10;
const NO_FIGURES: u32 = u32::MAX;

/// A look that gave `room` (`None`: no figures), published in `word` in one
/// store with the next count of looks (wrapping at 32 bits; a count is only
/// compared with another for change). Returns the count just published.
fn publish_room(word: &AtomicU64, room: Option<u64>) -> u64 {
    let units = room.map_or(NO_FIGURES, |r| (r / ROOM_UNIT).min(u64::from(NO_FIGURES - 1)) as u32);
    let mut count = 0;
    // Release pairs with read_room's Acquire load of the count and room.
    let _ = word.fetch_update(std::sync::atomic::Ordering::Release, Relaxed, |w| {
        count = (w >> 32).wrapping_add(1) & 0xFFFF_FFFF;
        Some(count << 32 | u64::from(units))
    });
    count
}

/// The count of looks and the room (`None`: no figures) in `word`, both of
/// one look ([`publish_room`]).
fn read_room(word: &AtomicU64) -> (u64, Option<u64>) {
    let w = word.load(std::sync::atomic::Ordering::Acquire);
    let units = w as u32;
    (w >> 32, (units != NO_FIGURES).then(|| u64::from(units) * ROOM_UNIT))
}

/// The card's room under the target as of the last look ([`ROOM_LOOK`]),
/// `None` where the system reports no figures, with the count of looks it
/// is from: without a look, for a caller under a lock of the title's, which
/// a look (this module's lock, the system's figures, the heaps' count)
/// must not be taken under (`crate::pager`'s loan). The room is the card's
/// free memory under the target past everything on it now, whoever's.
pub(crate) fn room() -> (u64, Option<u64>) {
    read_room(&ROOM_LOOK)
}

/// A look at the card that gave `room` (`None`: no figures), for tests.
#[cfg(test)]
pub(crate) fn set_room(room: Option<u64>) {
    publish_room(&ROOM_LOOK, room);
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
    let architecture = host.uma_classification();
    let budgets = &mut l.budgets;
    l.figures = host.video_memory().map(|[system, used, shared_budget, shared_used]| {
        let smoothed = budgets.smoothed(system, budget_mean_looks());
        let small = small_card_of(physical, uma, system);
        SMALL_LOOK.store(small, Relaxed);
        note_card_for_auto(physical, uma, system);
        let budget = if asked == 0 { smoothed } else { smoothed.min(asked) };
        // What the card really holds, where less than the system says
        // (`crate::cardroom`, `PALMLINE_CARD_ROOM=1`).
        crate::cardroom::start();
        let budget = crate::cardroom::room().map_or(budget, |room| budget.min(room));
        let shared = Shared::of(shared_budget, shared_used, architecture);
        Figures { budget, system, used, commit_room, small, shared }
    });
    l.room_look = publish_room(&ROOM_LOOK, l.figures.map(|f| f.target().saturating_sub(f.used)));
    l.heaps = crate::texheap::bytes().map_or(0, |[heaps, _]| heaps);
    l.placed = 0;
    (l.frame, l.at) = (frame, Some(Instant::now()));
    add(LOOKS, 1);
    if l.figures.is_some_and(|f| f.over_target()) {
        add(LOOKS_OVER, 1);
    }
    // The empty heaps kept, told after this lock: the allocator's lock is
    // not taken under it.
    let figures = l.figures;
    drop(guard);
    crate::texheap::keep_empty(spare_bytes(figures, crate::texheap::empty_bytes()));
    reserve_look(host, figures);
    crate::cardguard::see(figures);
    Some(LOOK.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// `PALMLINE_VRAM_RESERVE` ([`reserve_for`]: on for a card under 10 GiB, `0` off, `1` on for any
/// card with memory of its own): the process asks the system to keep the card's memory it uses,
/// up to the layer's budget, as its own (`IDXGIAdapter3::SetVideoMemoryReservation`,
/// `Host::reserve_video_memory`). Memory under the reservation is the last the system moves to
/// the PC's memory when others want the card. On an 8 GB card a spike past the budget left the
/// frames 30-50% slower until the title was started again, with the use back under the budget:
/// the system had moved memory of the process to the PC's and did not bring it back.
///
/// Looked at, at most once every [`RESERVE_EVERY`], after the frame's look ([`locked_look`]),
/// never waiting for another thread; set again when the target moved by [`RESERVE_STEP`] or
/// the system holds less ([`reserve_due`]). Nothing of the picture or the pipelines changes.
fn reserve_on(host: &crate::host::Host) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let memory = card_memory_of(*PHYSICAL.get_or_init(|| host.adapter_memory()), ASKED.load(Relaxed));
        let set = std::env::var("PALMLINE_VRAM_RESERVE").ok();
        let uma = host.uma_classification();
        let on = reserve_for(set.as_deref(), uma, memory);
        tracing::info!(
            on,
            card_mb = memory >> 20,
            integrated = ?uma,
            "card memory: the card's memory reserved for this process on cards under {} MB of their own or of \
             --card-budget (PALMLINE_VRAM_RESERVE={})",
            SMALL_UNDER >> 20,
            set.as_deref().map_or("unset", str::trim)
        );
        on
    })
}

/// Whether the reservation is made ([`reserve_on`]) with `PALMLINE_VRAM_RESERVE` `asked`, on a
/// card whose memory is the PC's (`uma`: `Some(true)`, never; `None`, not known, only when
/// asked) and with `memory` bytes of its own (or the launch's lower budget, [`card_memory_of`];
/// 0: not known). An off word off, an on word on; else (unset, `auto`) on a card under
/// [`SMALL_UNDER`]: 4, 6 and 8 GB cards and a `--card-budget` under 10 GiB.
fn reserve_for(asked: Option<&str>, uma: Option<bool>, memory: u64) -> bool {
    let asked = asked.map(|v| v.trim().to_ascii_lowercase());
    match asked.as_deref() {
        _ if uma == Some(true) => false,
        Some("0" | "off" | "false" | "no") => false,
        Some("1" | "on" | "true" | "yes") => true,
        _ => uma == Some(false) && memory != 0 && memory < SMALL_UNDER,
    }
}

/// The card's memory a small card is told by: its own (`adapter`), or the launch's budget
/// (`named`, 0 for none) where that is lower or the card's is not known (0).
fn card_memory_of(adapter: u64, named: u64) -> u64 {
    if named != 0 && (adapter == 0 || named < adapter) { named } else { adapter }
}

/// How often the reservation is looked at ([`reserve_look`]).
const RESERVE_EVERY: Duration = Duration::from_secs(1);
/// The change that sets the reservation again ([`reserve_due`]).
const RESERVE_STEP: u64 = 32 << 20;
/// A change of the reservation said at info; smaller ones at debug.
const RESERVE_SAID: u64 = 256 << 20;
/// Refusals in a row after which the reservation is not asked again.
const RESERVE_TRIES: u32 = 5;

/// What to reserve: the layer's `budget` (the system's, or the launch's where lower), at most
/// what the system says it can reserve (`available`). What it holds for the process already
/// (`current`) counts as can be reserved, should the system count its room net of it.
fn reserve_target(available: u64, current: u64, budget: u64) -> u64 {
    available.max(current).min(budget)
}

/// Whether the reservation is set again for `target`: none set yet (`set`), the target moved by
/// [`RESERVE_STEP`] since, or the system holds less than the target by that much (`current`).
/// A target of 0 leaves what is held.
fn reserve_due(target: u64, set: Option<u64>, current: u64) -> bool {
    target != 0
        && set.is_none_or(|s| s.abs_diff(target) >= RESERVE_STEP || current.saturating_add(RESERVE_STEP) < target)
}

/// The line of a reservation of `target` bytes set: what the system then holds (`now`), what it
/// could reserve, the layer's and the system's budgets, and what was held before.
fn reserve_line(target: u64, now: u64, available: u64, budget: u64, system: u64, before: u64) -> String {
    format!(
        "card memory: {} MB of the card's own reserved for this process (PALMLINE_VRAM_RESERVE): asked {} MB, the \
         system could reserve {} MB, budget {} MB (the system's {} MB), held before {} MB",
        now >> 20,
        target >> 20,
        available >> 20,
        budget >> 20,
        system >> 20,
        before >> 20
    )
}

/// The reservation's state ([`reserve_look`]): the last look, what was last set, refusals in a row.
struct Reservation {
    at: Option<Instant>,
    set: Option<u64>,
    refused: u32,
}

static RESERVATION: Mutex<Reservation> = Mutex::new(Reservation { at: None, set: None, refused: 0 });

/// The reservation's look ([`reserve_on`]) after a look with `figures`, outside its lock; a
/// caller that finds another in it goes on.
fn reserve_look(host: &crate::host::Host, figures: Option<Figures>) {
    let Some(f) = figures else { return };
    if !reserve_on(host) {
        return;
    }
    let mut r = match RESERVATION.try_lock() {
        Ok(r) => r,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if r.refused >= RESERVE_TRIES || r.at.is_some_and(|at| at.elapsed() < RESERVE_EVERY) {
        return;
    }
    r.at = Some(Instant::now());
    let Some([[_, _, available, current], _]) = host.video_memory_groups() else { return };
    let target = reserve_target(available, current, f.budget);
    if !reserve_due(target, r.set, current) {
        return;
    }
    match host.reserve_video_memory(target) {
        Ok(()) => {
            let now = host.video_memory_groups().map_or(target, |[own, _]| own[3]);
            let line = reserve_line(target, now, available, f.budget, f.system, current);
            if r.set.is_none_or(|s| s.abs_diff(target) >= RESERVE_SAID) {
                tracing::info!("{line}");
            } else {
                tracing::debug!("{line}");
            }
            (r.set, r.refused) = (Some(target), 0);
        }
        Err(e) => {
            r.refused += 1;
            if r.refused == 1 || r.refused == RESERVE_TRIES {
                tracing::warn!(
                    "card memory: the system refused to reserve {} MB of the card's own ({e}; it could reserve {} MB, \
                     {} MB held){}",
                    target >> 20,
                    available >> 20,
                    current >> 20,
                    if r.refused == RESERVE_TRIES { "; not asked again" } else { "" }
                );
            }
        }
    }
}

/// The most bytes of empty heaps the streamed textures' pools keep
/// together, however much room the card has.
pub(crate) const SPARE_MOST: u64 = 1 << 30;
/// The bytes of empty heaps the pools keep together however tight the card
/// is: the two heaps emptied last.
pub(crate) const SPARE_LEAST: u64 = 2 * crate::texheap::BLOCK;

/// How many bytes of empty heaps the streamed textures' pools keep
/// together, by the card's room: half of what the use other than the
/// `kept` empty heaps leaves under the target, between [`SPARE_LEAST`] and
/// [`SPARE_MOST`]; with no figures, [`SPARE_LEAST`]. The kept heaps are
/// left out of the use so that keeping them does not shrink their own
/// allowance, and held to half the room they leave the other half to the
/// textures to come. Said to the allocator at each look (`crate::texheap`
/// `keep_empty`), the one place the layer reads the use against the target
/// once a frame. With both the card's and the shared memory tight
/// ([`Figures::spill_pressure`], the kept heaps counted in the use) it is
/// [`SPARE_LEAST`].
pub(crate) fn spare_bytes(figures: Option<Figures>, kept: u64) -> u64 {
    let room = figures.map_or(0, |f| {
        if f.spill_pressure() {
            return 0;
        }
        f.target().saturating_sub(f.used.saturating_sub(kept))
    });
    (room / 2).clamp(SPARE_LEAST, SPARE_MOST)
}

/// The card's memory as the layer goes by it this frame; `None`: the
/// system reports no figures.
pub(crate) fn figures() -> Option<Figures> {
    look().0
}

/// The card's free memory under the target this frame, in bytes: what an
/// optional feature may still take. `None` where that is not known (the
/// system reports no figures, or a budget of 0): no sign of a full card,
/// which is `Some(0)`. Takes the frame's look, so not under a lock of the
/// title's, where [`room`] is the one to read.
pub(crate) fn headroom() -> Option<u64> {
    headroom_of(figures())
}

fn headroom_of(figures: Option<Figures>) -> Option<u64> {
    figures.filter(|f| f.budget != 0).map(|f| f.target().saturating_sub(f.used))
}

/// The figures and the count published by the same look in [`room`], even
/// when the system stopped reporting a budget.
pub(crate) fn figures_with_room_look() -> (Option<Figures>, u64) {
    locked_look().map_or((None, 0), |l| (l.figures, l.room_look))
}

/// Last available sample for logging. Calling look here could refresh the
/// budget and reset the allocation counters just to produce a report.
pub(crate) fn last_figures() -> Option<Figures> {
    LOOK.try_lock().ok()?.figures
}

/// The process's working set and commit, and the system's free memory and free commit, in MB, for
/// the line of a fatal GPU error; `None` for what the system does not give.
pub(crate) fn host_memory_mb() -> [Option<u64>; 4] {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mb = |b: u64| b >> 20;
    // SAFETY: plain data the calls fill in, of the sizes they are told.
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: our own process, and a structure of the size `cb` says.
    let process = (unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0)
        .then(|| (mb(c.WorkingSetSize as u64), mb(c.PagefileUsage as u64)));
    // SAFETY: as above.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    let system = (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then(|| (mb(m.ullAvailPhys), mb(m.ullAvailPageFile)));
    [process.map(|p| p.0), process.map(|p| p.1), system.map(|s| s.0), system.map(|s| s.1)]
}

/// The memory as it stood at a fatal GPU error, for the log: most of them are reported without a
/// word on it, and the frame lines before are seconds old.
struct FailureNote {
    card: Option<Figures>,
    pressure: u32,
    /// [`crate::pager::refusal_totals`].
    refused: (u64, u64, u64, u64),
    /// [`host_memory_mb`].
    host: [Option<u64>; 4],
    /// [`crate::rt::failure_totals`].
    structures: (u64, u64),
}

impl std::fmt::Display for FailureNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.card {
            Some(c) => write!(
                f,
                "card memory {} of {} MB at the last look (the system's budget {} MB)",
                c.used >> 20,
                c.budget >> 20,
                c.system >> 20
            )?,
            None => write!(f, "card memory not known")?,
        }
        let mb = |v: Option<u64>| v.map_or_else(|| "unknown".to_owned(), |v| format!("{v} MB"));
        write!(
            f,
            ", streaming pressure level {}, streamed hand-outs refused since the start: {} for the title's budget, \
             {} for room, {} at the commit limit, {} maps; process working set {}, commit {}; free RAM {}, commit {}; \
             ray-tracing structures refused since the start: {} as larger than their place, {} short of scratch",
            self.pressure,
            self.refused.0,
            self.refused.1,
            self.refused.2,
            self.refused.3,
            mb(self.host[0]),
            mb(self.host[1]),
            mb(self.host[2]),
            mb(self.host[3]),
            self.structures.0,
            self.structures.1,
        )
    }
}

/// The memory now, in a line for the log of a fatal GPU error. Waits for no lock (another thread may
/// hold it for good by now): what cannot be read is said as not known.
pub(crate) fn failure_note() -> String {
    FailureNote {
        card: last_figures(),
        pressure: pressure_level(),
        refused: crate::pager::refusal_totals(),
        host: host_memory_mb(),
        structures: crate::rt::failure_totals(),
    }
    .to_string()
}

#[cfg(test)]
mod failure_note_tests {
    use super::{FailureNote, Figures, LOOK, Shared, failure_note};

    #[test]
    fn the_note_says_each_figure_and_what_is_not_known() {
        let note = FailureNote {
            card: Some(Figures {
                budget: 7000 << 20,
                system: 7200 << 20,
                used: 7100 << 20,
                commit_room: u64::MAX,
                small: false,
                shared: Shared::NONE,
            }),
            pressure: 2,
            refused: (12, 3, 1, 4),
            host: [Some(9012), Some(14523), Some(2210), Some(5120)],
            structures: (1, 4),
        };
        assert_eq!(
            note.to_string(),
            "card memory 7100 of 7000 MB at the last look (the system's budget 7200 MB), streaming pressure level 2, \
             streamed hand-outs refused since the start: 12 for the title's budget, 3 for room, 1 at the commit limit, \
             4 maps; process working set 9012 MB, commit 14523 MB; free RAM 2210 MB, commit 5120 MB; ray-tracing \
             structures refused since the start: 1 as larger than their place, 4 short of scratch"
        );
        let unknown = FailureNote { card: None, host: [None; 4], ..note }.to_string();
        assert!(unknown.starts_with("card memory not known, ") && unknown.contains("free RAM unknown, commit unknown;"));
        assert!(!unknown.contains('\n'));
    }

    /// A thread that died or hangs with the figures in hand does not keep the note from the log.
    #[test]
    fn the_note_does_not_wait_for_the_figures() {
        let held = LOOK.lock().unwrap_or_else(|e| e.into_inner());
        let note = std::thread::spawn(failure_note);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !note.is_finished() {
            assert!(std::time::Instant::now() < deadline, "the note waits for the lock");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        drop(held);
        assert!(note.join().unwrap().starts_with("card memory not known, "));
    }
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
/// bands only when it looks at a texture again, which may be seldom. Past the
/// card's budget the card guard holds the level at its floor on every card
/// (`crate::cardguard::pressure_floor`).
pub fn band_drop(band: u32) -> u32 {
    texture_drop().max(adaptive_drop(pressure_level(), band))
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
/// a calm of [`LOWER_FRAMES`] frames (no refusals, the card under its
/// target; the title keeps its pool full as a cache, so a full pool that
/// takes what it asks for is calm), the calm asked for doubling each time a
/// lowering is undone soon after ([`BOUNCE_FRAMES`]),
/// up to [`MOST_BOUNCES`] doublings. The card past its target alone raises
/// to [`CARD_OVER_MOST`] at most. A card with room stays at level 0; cards
/// of 10 GiB and more are never stepped. `PALMLINE_STREAM_PRESSURE=0` turns
/// it off; `PALMLINE_CARD_SETTLE=1` steps it more gently ([`SETTLE_PACE`]);
/// `PALMLINE_PRESSURE_UNWIND=1` halves the calm asked for again each time a
/// lowering holds ([`unwind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pressure {
    level: u32,
    /// Frames in a row under pressure, and calm.
    hot: u32,
    calm: u32,
    /// Lowerings undone soon after, which lengthen the calm asked for.
    bounces: u32,
    /// Frames since the last lowering (saturating); with [`Pace::unwind`],
    /// `u32::MAX` once that lowering was undone.
    since_lower: u32,
}

/// One frame's figures for [`Pressure::step`].
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// Hand-outs refused since the last step.
    refused: u64,
    /// The card's use is past the layer's target.
    card_over: bool,
}

pub(crate) const MOST_PRESSURE: u32 = 4;
/// The most the card past its target raises the pressure to (far and middle
/// bands thinned, the nearest whole): much of the card's use is no streamed
/// texture's, and thinning the near ones for it would blur them for good.
const CARD_OVER_MOST: u32 = 2;
const RAISE_FRAMES: u32 = 8;
const LOWER_FRAMES: u32 = 450;

/// How [`Pressure::step`] raises: the most the card past its target alone
/// raises to, and the frames in a row under pressure before a level is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pace {
    over_most: u32,
    raise: u32,
    /// A lowering that holds for [`Pace::bounce`] frames halves the calm
    /// asked for again ([`unwind`]).
    unwind: bool,
    /// How soon a raise after a lowering counts as undoing it, and how long a
    /// lowering must last to count as held, in frames ([`bounce_frames`]).
    bounce: u32,
}

/// The usual pace: [`CARD_OVER_MOST`], [`RAISE_FRAMES`].
const PACE: Pace = Pace { over_most: CARD_OVER_MOST, raise: RAISE_FRAMES, unwind: false, bounce: BOUNCE_FRAMES };

/// The pace with `PALMLINE_CARD_SETTLE=1` ([`settle`]): the card past its
/// target alone thins only the farthest bands, by one level, and a level is
/// taken after about a second at 30 fps, one at a time, so the cache and the
/// heaps settle between two instead of every band thinning at once. Said to
/// end a stutter late in long sessions on 12 GB cards; not measured here.
const SETTLE_PACE: Pace = Pace { over_most: 1, raise: 30, unwind: false, bounce: BOUNCE_FRAMES };

/// Whether `PALMLINE_CARD_SETTLE=1` asks for [`SETTLE_PACE`] and
/// [`SETTLE_SHARE_UNDER`]. Off unless set.
fn settle() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::on("PALMLINE_CARD_SETTLE");
        if on {
            tracing::info!(
                "card memory: the streaming pressure takes a level a second and the card past its target thins only the \
                 farthest bands; the alias pool shares under a 12 GB budget (PALMLINE_CARD_SETTLE=1)"
            );
        }
        on
    })
}

/// Whether `PALMLINE_PRESSURE_UNWIND=1` asks for [`Pace::unwind`]: each
/// lowering that holds for [`Pace::bounce`] frames halves the calm the next one
/// asks for, where before only reaching level 0 did. After a few lowerings
/// undone soon after (the card past its budget for a frame now and then) an
/// 8 GB card otherwise waited [`LOWER_FRAMES`] eight times over for every
/// level, about two minutes a level at 30 fps, with the textures thinned and
/// the card back under its target: the levels now come down in about half
/// the time. Changes the picture on cards under 10 GiB: off unless set.
fn unwind() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = palmline_core::switch::on("PALMLINE_PRESSURE_UNWIND");
        if on {
            tracing::info!(
                "card memory: each lowering of the streaming pressure that holds halves the calm the next one asks for \
                 (PALMLINE_PRESSURE_UNWIND=1)"
            );
        }
        on
    })
}

/// The pace [`Pressure::step`] goes by.
fn pace() -> Pace {
    let pace = if settle() { SETTLE_PACE } else { PACE };
    Pace { unwind: unwind(), bounce: bounce_frames(), ..pace }
}

/// [`Pace::bounce`] unless `PALMLINE_PRESSURE_BOUNCE_FRAMES` says otherwise.
/// On an 8 GB card near its target the title's refill after a lowering took
/// 10 to 60 s to push the card past it again: with a window of 300 frames
/// (10 s at 30 fps) only a third of such raises counted as undoing the
/// lowering, the calm asked for did not grow, and the level changed hundreds
/// of times in a session of a few hours (each change thins or brings back
/// textures). 1200 frames (40 s) count them.
const BOUNCE_FRAMES: u32 = 1200;
const MOST_BOUNCES: u32 = 3;

/// `PALMLINE_PRESSURE_BOUNCE_FRAMES`: a number of frames above 0 (`300` was
/// the window before); unset or anything else, [`BOUNCE_FRAMES`].
fn bounce_frames() -> u32 {
    static FRAMES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *FRAMES.get_or_init(|| {
        let set = std::env::var("PALMLINE_PRESSURE_BOUNCE_FRAMES").ok();
        let frames = bounce_frames_of(set.as_deref());
        if set.is_some() {
            tracing::info!(frames, "card memory: a raise this soon after a lowering undoes it (PALMLINE_PRESSURE_BOUNCE_FRAMES)");
        }
        frames
    })
}

/// [`bounce_frames`] of the variable's value `set`.
fn bounce_frames_of(set: Option<&str>) -> u32 {
    set.and_then(|v| v.trim().parse().ok()).filter(|&n: &u32| n > 0).unwrap_or(BOUNCE_FRAMES)
}

impl Default for Pressure {
    fn default() -> Self {
        Self::NEW
    }
}

impl Pressure {
    /// At level 0, with no lowering behind it.
    const NEW: Pressure = Pressure { level: 0, hot: 0, calm: 0, bounces: 0, since_lower: u32::MAX };

    /// Steps by one frame's figures; the new level if it changed.
    fn step(&mut self, s: Sample) -> Option<u32> {
        self.step_by(s, pace())
    }

    /// [`Pressure::step`] at the pace `pace`.
    fn step_by(&mut self, s: Sample, pace: Pace) -> Option<u32> {
        self.since_lower = self.since_lower.saturating_add(1);
        // A lowering that held: the calm asked for halves again (otherwise
        // only reaching level 0 halves it).
        if pace.unwind && self.since_lower == pace.bounce.saturating_add(1) {
            self.bounces = self.bounces.saturating_sub(1);
        }
        let card_pressed = s.card_over && self.level < pace.over_most;
        if s.refused > 0 || card_pressed {
            self.calm = 0;
            self.hot += 1;
            if self.hot >= pace.raise && self.level < MOST_PRESSURE {
                self.hot = 0;
                if self.since_lower <= pace.bounce {
                    self.bounces = (self.bounces + 1).min(MOST_BOUNCES);
                    if pace.unwind {
                        // Undone: it did not hold.
                        self.since_lower = u32::MAX;
                    }
                }
                self.level += 1;
                return Some(self.level);
            }
            return None;
        }
        self.hot = 0;
        if s.card_over && self.level <= pace.over_most {
            // The card past its target holds what it raised to.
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
    crate::pager::fit_tick(frame);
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
    let card_over = f.under_pressure();
    if let Some(level) = p.step(Sample { refused, card_over }) {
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

/// The streaming pressure's level now, for the menu and the panel: its own,
/// or the card guard's floor where that is higher.
pub fn pressure_level() -> u32 {
    (PRESSURE_LEVEL.load(Relaxed) as u32).max(crate::cardguard::pressure_floor(crate::cardguard::level()))
}

/// The title's band choice is the layer's: [`ask_texture_drop`] reaches it.
pub fn texture_drop_placed() {
    TEXTURE_DROP_PLACED.store(true, Relaxed);
}

/// The texture detail's line for the menu: empty when it takes effect and
/// the card is within its budget; past it, the card guard's line
/// (`crate::cardguard::status`).
pub fn texture_drop_status() -> String {
    if TEXTURE_DROP_PLACED.load(Relaxed) {
        crate::cardguard::status()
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
/// under four fifths of the budget; with the shared memory nearly full on a
/// discrete card, none once the use and what was placed reach three
/// quarters ([`Figures::placement_cap`]). Copies are made as the world
/// loads, before its textures and targets are on the card: the fifth is
/// theirs. With no figures, it may. What was allowed since the frame's look is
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
/// title's resources share pages (`crate::poolheap`), as far as is known
/// now: on a UMA host (its card memory is the system's), on a card whose
/// budget is under [`share_under`], and from the first placement of the pool
/// whose members need it ([`share_pool_of`]). Sharing saves memory and
/// nothing else, so a card with room keeps a host copy of its own for each
/// resource. `PALMLINE_ALIAS_SHARE=1` or `0` (also `true`/`on`/`yes` or
/// `false`/`off`/`no`) says it for the run, whatever the card.
pub(crate) fn share_pool() -> bool {
    share_pool_why().is_some()
}

/// As [`share_pool`], with the reason.
pub(crate) fn share_pool_why() -> Option<&'static str> {
    by_card().or_else(|| BY_NEED.get().copied())
}

/// Why the pool shares by the card alone ([`share_decision`]), if it does.
fn by_card() -> Option<&'static str> {
    // By the first figures there are, and then for the run: the budget
    // moves while the title runs, and a pool laid out is not taken apart.
    static DECIDED: std::sync::OnceLock<Option<&str>> = std::sync::OnceLock::new();
    if let Some(&why) = DECIDED.get() {
        return why;
    }
    let asked = share_asked();
    // The look at the system is taken only when nothing above it decides.
    let uma = asked.is_none() && crate::host::is_uma_if_ready();
    let budget = if asked.is_none() && !uma { figures().map(|f| f.budget) } else { None };
    let decision = share_decision(asked, uma, budget, crate::host::on_wine())?;
    *DECIDED.get_or_init(|| {
        match decision.source {
            ShareSource::Override => tracing::info!(
                "alias pool: host memory sharing {} (PALMLINE_ALIAS_SHARE set)",
                if decision.share { "on" } else { "off" }
            ),
            ShareSource::Uma => {
                tracing::info!("alias pool: host memory sharing on (UMA host); PALMLINE_ALIAS_SHARE=0 turns it off");
            }
            ShareSource::Budget { budget, threshold } => tracing::info!(
                "alias pool: host memory sharing {} (card budget {} MB, threshold {} MB, wine {}){}; \
                 PALMLINE_ALIAS_SHARE=1 or 0 sets it",
                if decision.share { "on" } else { "off" },
                budget >> 20,
                threshold >> 20,
                crate::host::on_wine(),
                // Whether a pool of any size would share here by its need:
                // the line of its layout then says the opposite of "off".
                if !decision.share && shares_by_need(may_share_by_need(), budget, u64::MAX).is_some() {
                    format!("; a pool whose members would take over {SHARE_OVER}% of that budget still shares")
                } else {
                    String::new()
                }
            ),
        }
        decision.share.then(|| decision.source.why())
    })
}

/// What `PALMLINE_ALIAS_SHARE` says, if anything.
fn share_asked() -> Option<bool> {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| parse_alias_share_override(std::env::var_os("PALMLINE_ALIAS_SHARE").as_deref()));
    *ASKED
}

/// Whether [`share_pool`] may still become true by what a placement of the
/// pool needs ([`share_pool_of`]): only there is a placement's need worked
/// out before its members get memory of their own. A discrete NVIDIA card's
/// on Windows' own driver: no other was measured sharing above
/// [`share_under`]. Not before there are figures to go by.
pub(crate) fn may_share_by_need() -> bool {
    // Asked for every member placed while the pool does not share; the
    // card is the same one for the run.
    static NVIDIA: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    share_asked().is_none()
        && figures().is_some()
        && !crate::host::on_wine()
        && crate::host::host().is_some_and(|h| *NVIDIA.get_or_init(|| h.is_discrete_nvidia()))
}

/// Whether the members of a placement of the pool share memory, whose host
/// copies come to `own` bytes with memory of their own each: the reason, if
/// they do. Asked once for a placement, before any host copy of it is made.
/// Once one shares, every later one does. `budget`: the card's
/// ([`figures`]), as the caller read it for the line it logs, so the line
/// and the decision go by one figure.
pub(crate) fn share_pool_of(own: u64, budget: Option<u64>) -> Option<&'static str> {
    share_pool_why().or_else(|| {
        let why = shares_by_need(may_share_by_need(), budget?, own)?;
        Some(*BY_NEED.get_or_init(|| why))
    })
}

/// Set by the first placement of the pool that shares by its need
/// ([`share_pool_of`]).
static BY_NEED: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// [`share_pool_of`]'s rule past the card's own ([`share_decision`]): why a
/// pool shares whose members come to `own` bytes with memory of their own
/// each, on a card with `budget`. `by_need`: the card is one whose pool
/// shares by what it needs ([`may_share_by_need`]). Only under
/// [`SHARE_BY_NEED_UNDER`]: a card above it has room for the pool.
fn shares_by_need(by_need: bool, budget: u64, own: u64) -> Option<&'static str> {
    (by_need && budget < SHARE_BY_NEED_UNDER && own > budget / 100 * SHARE_OVER)
        .then_some("memory of their own each would take too much of the card's budget")
}

/// What decided [`share_pool`], for the log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShareSource {
    /// `PALMLINE_ALIAS_SHARE`.
    Override,
    /// The host is UMA.
    Uma,
    /// The card's budget against the threshold, both in bytes.
    Budget { budget: u64, threshold: u64 },
}

impl ShareSource {
    /// The reason in words, for the line of the pool's layout
    /// (`crate::poolheap`).
    fn why(self) -> &'static str {
        match self {
            ShareSource::Override => "PALMLINE_ALIAS_SHARE",
            ShareSource::Uma => "the card's memory is the system's",
            ShareSource::Budget { threshold: SHARE_UNDER_WINE, .. } => "the card's budget is under 16 GB",
            ShareSource::Budget { threshold: SETTLE_SHARE_UNDER, .. } => "the card's budget is under 12 GB",
            ShareSource::Budget { .. } => "the card's budget is under 10 GB",
        }
    }
}

/// [`share_pool`]'s answer and what decided it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShareDecision {
    share: bool,
    source: ShareSource,
}

/// [`share_pool`]'s rule, in the order it applies: the override, then a UMA
/// host, then the card's `budget` against [`share_under`]. `None` when only
/// the budget could decide and there are no figures yet.
fn share_decision(asked: Option<bool>, uma: bool, budget: Option<u64>, wine: bool) -> Option<ShareDecision> {
    if let Some(share) = asked {
        return Some(ShareDecision { share, source: ShareSource::Override });
    }
    if uma {
        return Some(ShareDecision { share: true, source: ShareSource::Uma });
    }
    let budget = budget?;
    let threshold = share_under(wine);
    Some(ShareDecision { share: budget < threshold, source: ShareSource::Budget { budget, threshold } })
}

/// Whether the small host copies are packed into heaps they share
/// (`crate::copyheaps`): on an AMD card whose budget is under
/// [`SHARE_UNDER`], on Windows ([`packs_on`]), where a committed buffer of
/// 64 KiB takes 256 KiB. Packing saves memory and nothing else, so other
/// cards make each copy committed. `PALMLINE_PACK_COPIES=1` or `0` says it for
/// the run, whatever the card.
pub(crate) fn pack_copies() -> bool {
    static ASKED: std::sync::LazyLock<Option<bool>> =
        std::sync::LazyLock::new(|| pack_copies_asked(std::env::var("PALMLINE_PACK_COPIES").ok().as_deref()));
    // By the first figures there are, and then for the run, as
    // [`share_pool`].
    static BY_CARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    ASKED.unwrap_or_else(|| match BY_CARD.get() {
        Some(&pack) => pack,
        None => figures().is_some_and(|f| {
            *BY_CARD.get_or_init(|| {
                packs_on(crate::host::host().is_some_and(|h| h.is_amd()), crate::host::on_wine(), f.budget)
            })
        }),
    })
}

/// What `PALMLINE_PACK_COPIES`'s value `value` asks for: `1` packs, `0` does
/// not, and anything else (unset or not text included) leaves it to the
/// card. The spaces around the word are gone first: cmd keeps the one after
/// `set PALMLINE_PACK_COPIES=1 && ...`, which would otherwise read as the card's
/// rule. No other word is taken, as before (`on` included).
fn pack_copies_asked(value: Option<&str>) -> Option<bool> {
    match value.map(str::trim) {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    }
}

/// [`pack_copies`]' rule by the card: an AMD card's, with a budget under
/// [`SHARE_UNDER`] ([`SETTLE_SHARE_UNDER`] with `PALMLINE_CARD_SETTLE=1`),
/// on Windows' own driver. Under Wine the calls go to
/// vkd3d-proton, whose small committed buffers were not measured, so there
/// each copy stays committed (`PALMLINE_PACK_COPIES=1` still packs them).
fn packs_on(amd: bool, wine: bool, budget: u64) -> bool {
    amd && !wine && budget < share_under(false)
}

/// Parses `PALMLINE_ALIAS_SHARE` using the shared switch words (case-insensitive,
/// surrounding whitespace ignored). Blank or unrecognised values return `None`
/// so the automatic budget rule applies ([`share_under`]).
fn parse_alias_share_override(value: Option<&std::ffi::OsStr>) -> Option<bool> {
    match palmline_core::switch::word_in("PALMLINE_ALIAS_SHARE", value, &["1", "true", "on", "yes", "0", "false", "off", "no"]) {
        Some("1" | "true" | "on" | "yes") => Some(true),
        Some("0" | "false" | "off" | "no") => Some(false),
        _ => None,
    }
}

/// The budget under which the AMD card's small host copies are packed
/// ([`pack_copies`]) and, on native Windows, the alias pool's host copies
/// share memory ([`share_pool`]): as a Series S, with a host copy each, the
/// layer held 9.4 to 9.7 GB on the card. (The system's budget is under the
/// card's size: a card of 10 GB has about 9.)
const SHARE_UNDER: u64 = 10 << 30;

/// [`SHARE_UNDER`] with `PALMLINE_CARD_SETTLE=1` ([`settle`]): a 12 GB card,
/// whose budget is about 10.5 to 11 GiB, shares too.
const SETTLE_SHARE_UNDER: u64 = 12 << 30;

/// The budget under which the alias pool's host copies share memory under
/// Wine ([`share_pool`]). Native Windows keeps [`SHARE_UNDER`]. A budget is
/// under its card's size, so a card of 16 GB is under this line and shares.
const SHARE_UNDER_WINE: u64 = 16 << 30;

/// The percentage of the budget past which the members of the alias pool
/// share memory on a larger card ([`shares_by_need`]). What they come to
/// follows the sizes the title renders at: as a Series X about half of a
/// 12 GB card's budget at native 4K and three tenths of it at 1440p, where a
/// session without sharing went over the budget; an estimated 1.8 GB as a
/// Series S at 1080p. The line of the pool's layout (`crate::poolheap`)
/// says the figure for a run.
const SHARE_OVER: u64 = 25;

/// The budget from which the alias pool no longer shares by what it needs
/// ([`shares_by_need`]). A budget is under its card's size, so a card of
/// 16 GB is under this line and one of 20 GB or more is not. Sharing by need
/// was measured at budgets of 11 to 12 GB. On a card of 24 GB the pool at
/// native 4K as a Series X comes to a quarter of the budget, give or take
/// what else is on the card at that moment: by [`SHARE_OVER`] alone it would
/// share in one run and not in the next, on a card with room either way.
const SHARE_BY_NEED_UNDER: u64 = 16 << 30;

/// The budget under which the alias pool's host copies share memory.
fn share_under(wine: bool) -> u64 {
    match (wine, settle()) {
        (true, _) => SHARE_UNDER_WINE,
        (false, true) => SETTLE_SHARE_UNDER,
        (false, false) => SHARE_UNDER,
    }
}

/// The bytes [`may_place`] allowed since the last look at the system.
static PLACED_SINCE: AtomicU64 = AtomicU64::new(0);

// What was given up and what went past the target, since the last line.
const LOOKS: usize = 0;
const LOOKS_OVER: usize = 1;
/// Kept textures dropped for the target, and their bytes ([`KeptDrop`]).
const KEPT_DROPPED: usize = 2;
const KEPT_DROPPED_BYTES: usize = 3;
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
/// Kept textures dropped because the kept side was over its own ceiling,
/// and their bytes ([`KeptDrop`]).
const KEPT_CEILING: usize = 9;
const KEPT_CEILING_BYTES: usize = 10;
const COUNTS: usize = 11;

static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];

/// Counts `n` of `what` (one of the constants above).
pub(crate) fn add(what: usize, n: u64) {
    COUNT[what].fetch_add(n, Relaxed);
}

/// Why a kept texture (`crate::mips` `Store::trim`) left the store: each
/// reason has its own counts on the line, so drops for the card's target
/// are told apart from the kept side's own trimming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeptDrop {
    /// The streamed textures' heaps needed the free space the card's target
    /// asks for.
    Target,
    /// The kept side was over its ceiling, whatever the card's use.
    Ceiling,
}

impl KeptDrop {
    /// Its count of textures and its count of their bytes.
    fn counts(self) -> [usize; 2] {
        match self {
            KeptDrop::Target => [KEPT_DROPPED, KEPT_DROPPED_BYTES],
            KeptDrop::Ceiling => [KEPT_CEILING, KEPT_CEILING_BYTES],
        }
    }
}

/// Counts a kept texture of `bytes` dropped for `why`.
pub(crate) fn kept_dropped(why: KeptDrop, bytes: u64) {
    count_kept_drop(&COUNT, why, bytes);
}

/// [`kept_dropped`] into the counts `count`.
fn count_kept_drop(count: &[AtomicU64; COUNTS], why: KeptDrop, bytes: u64) {
    let [textures, of_bytes] = why.counts();
    count[textures].fetch_add(1, Relaxed);
    count[of_bytes].fetch_add(bytes, Relaxed);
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
    let heaps = crate::texheap::blocks().zip(crate::texheap::empty_since_line()).map_or(
        String::new(),
        |([blocks, pooled, all, spare], [most, ceiling, oldest])| {
            format!(
                "; the streamed textures' heaps: {blocks} of {} MB, {spare} of them empty and kept (the oldest for {} s; \
                 at most {} MB of empty heaps at a look since the last line, under a ceiling of {} MB now), {} MB in \
                 heaps of one texture",
                mb(crate::texheap::block()),
                oldest / 1000,
                mb(most),
                mb(ceiling),
                mb(all.saturating_sub(pooled))
            )
        },
    );
    format!(
        "; the card's budget: target {} of a budget of {}{}{}, the use {} it by {}; by class: {classes} (what no pool names \
         is with the required){heaps}; {}{}",
        mb(f.target()),
        mb(f.budget),
        if f.budget >= f.system {
            ""
        } else if crate::cardroom::room().is_some_and(|r| r == f.budget) {
            " (what the card really holds, PALMLINE_CARD_ROOM)"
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
        since_line(&c),
        shared_text(f.shared),
    )
}

/// The counts `c` of [`line`], taken since the last line.
fn since_line(c: &[u64; COUNTS]) -> String {
    let mb = |b: u64| b >> 20;
    format!(
        "since the last line: {} of {} looks over the target, {} kept textures dropped for it ({} MB) and {} for the \
         kept side's ceiling ({} MB), {} textures placed in a heap made past the target, {} given a heap of their own; \
         of {} streamed textures placed {} on 4 KiB, {} MB less than at 64 KiB",
        c[LOOKS_OVER],
        c[LOOKS],
        c[KEPT_DROPPED],
        mb(c[KEPT_DROPPED_BYTES]),
        c[KEPT_CEILING],
        mb(c[KEPT_CEILING_BYTES]),
        c[PAST_TARGET],
        c[OWN_HEAP],
        c[PLACED],
        c[PLACED_SMALL],
        mb(c[PLACED_SMALL_SAVED]),
    )
}

/// The shared memory's part of the budget's line: empty where the system
/// names no budget for it.
fn shared_text(shared: Shared) -> String {
    if shared.budget == 0 {
        return String::new();
    }
    format!(
        "; the shared memory: {} MB in use of {} MB{}",
        shared.used >> 20,
        shared.budget >> 20,
        if shared.tight { " (nearly full)" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    /// Figures that are not there, or with no budget, are no full card.
    #[test]
    fn headroom_tells_an_unknown_budget_from_a_full_card() {
        let at = |budget, used| {
            Some(Figures { budget, system: budget, used, commit_room: u64::MAX, small: false, shared: Shared::NONE })
        };
        assert_eq!(headroom_of(None), None, "no figures");
        assert_eq!(headroom_of(at(0, 0)), None, "no budget reported");
        assert_eq!(headroom_of(at(0, 5 * GB)), None, "no budget reported, with a use");
        // What is left under the target, whatever margin a budget keeps.
        let target = at(10 * GB, 0).expect("figures").target();
        assert!(target < 10 * GB && target > 6 * GB, "{target}");
        assert_eq!(headroom_of(at(10 * GB, 6 * GB)), Some(target - 6 * GB));
        assert_eq!(headroom_of(at(10 * GB, target)), Some(0), "at the target");
        assert_eq!(headroom_of(at(10 * GB, 12 * GB)), Some(0), "past the budget");
    }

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

    const MB: u64 = 1 << 20;

    /// Figures of a discrete card of `budget` with `used` in use, and a
    /// shared memory of `shared_budget` with `shared_used` in use.
    fn with_shared(budget: u64, used: u64, shared_budget: u64, shared_used: u64, uma: Option<bool>) -> Figures {
        Figures {
            budget,
            system: budget,
            used,
            commit_room: u64::MAX,
            small: false,
            shared: Shared::of(shared_budget, shared_used, uma),
        }
    }

    #[test]
    fn the_shared_memory_is_tight_only_on_a_discrete_card_in_its_last_twentieth() {
        assert!(Shared::of(1000 * MB, 950 * MB, Some(false)).tight);
        assert!(!Shared::of(1000 * MB, 950 * MB - 1, Some(false)).tight);
        assert!(!Shared::of(1000 * MB, 1100 * MB, Some(true)).tight, "UMA: one memory");
        assert!(!Shared::of(1000 * MB, 1100 * MB, None).tight, "not known");
        assert!(!Shared::of(0, u64::MAX, Some(false)).tight, "no budget named");
    }

    #[test]
    fn tight_shared_memory_lets_one_placement_cross_three_quarters() {
        let mut look = a_look(8 * GB, 5632 * MB);
        look.figures = Some(with_shared(8 * GB, 5632 * MB, 1000 * MB, 950 * MB, Some(false)));
        assert!(!look.reserve(GB), "6.5 GiB is past four fifths");
        assert!(look.reserve(640 * MB), "6.125 GiB is under four fifths");
        assert!(!look.reserve(1), "the use and what was placed are past three quarters");
        // The same with room in the shared memory: four fifths hold.
        let mut look = a_look(8 * GB, 5632 * MB);
        look.figures = Some(with_shared(8 * GB, 5632 * MB, 1000 * MB, 900 * MB, Some(false)));
        assert!(look.reserve(640 * MB));
        assert!(look.reserve(1));
    }

    #[test]
    fn both_memories_tight_press_and_empty_the_kept_heaps() {
        let tight = with_shared(8 * GB, 6 * GB, 1000 * MB, 1000 * MB, Some(false));
        assert!(tight.used <= tight.target());
        assert!(tight.spill_pressure() && tight.under_pressure());
        assert_eq!(spare_bytes(Some(tight), 512 * MB), SPARE_LEAST);
        // A byte under three quarters: the usual allowance.
        let under = with_shared(8 * GB, 6 * GB - 1, 1000 * MB, 1000 * MB, Some(false));
        assert!(!under.spill_pressure() && !under.under_pressure());
        assert!(spare_bytes(Some(under), 0) > SPARE_LEAST);
        // The card's memory alone past three quarters: no pressure.
        let roomy = with_shared(8 * GB, 6 * GB, 1000 * MB, 900 * MB, Some(false));
        assert!(!roomy.under_pressure());
        assert_eq!(spare_bytes(Some(roomy), 0), spare_bytes(Some(with_shared(8 * GB, 6 * GB, 0, 0, None)), 0));
    }

    #[test]
    fn a_zero_card_budget_is_no_pressure_but_refusals_still_press() {
        // A reading with no budget: 4 GiB in use reads as over a target of 0.
        let none = with_shared(0, 4 * GB, GB, GB / 2, Some(false));
        assert!(!none.over_target() && !none.under_pressure());
        let mut p = Pressure::default();
        let calm = Sample { card_over: none.under_pressure(), ..CALM };
        assert!(run(&mut p, calm, RAISE_FRAMES * 2).is_empty());
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES), [1]);
        // A real budget with the use past its target still presses.
        let over = with_shared(4 * GB, 4 * GB, GB, GB / 2, Some(false));
        assert!(over.over_target() && over.under_pressure());
    }

    fn a_look(budget: u64, used: u64) -> Look {
        Look {
            frame: 0,
            at: None,
            figures: Some(Figures { budget, system: budget, used, commit_room: u64::MAX, small: false, shared: Shared::NONE }),
            heaps: 0,
            budgets: BudgetMean::new(),
            placed: 0,
            room_look: 0,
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
        look.figures = Some(Figures { budget: u64::MAX, system: u64::MAX, used: u64::MAX, commit_room: u64::MAX, small: false, shared: Shared::NONE });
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
            Figures { budget: 31 * GB, system: 31 * GB, used: 12 * GB, commit_room: room_of(60 * GB, 110 * GB, None), small: false, shared: Shared::NONE };
        assert!(!roomy.bound_by_commit());
        assert_eq!(roomy.target(), roomy.card_target());
        // A PC of 32 GB with a commit limit of 42 GB, 9 GB of it free: the
        // reserve is 5.25 GB (an eighth), so the card may grow by 3.75 GB.
        let short =
            Figures { budget: 31 * GB, system: 31 * GB, used: 12 * GB, commit_room: room_of(9 * GB, 42 * GB, None), small: false, shared: Shared::NONE };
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

    /// A kept texture dropped for the card's target and those dropped for
    /// the kept side's own ceiling land in counts of their own, of sizes
    /// that differ per reason, so one counted under the other shows.
    #[test]
    fn kept_drops_are_counted_by_their_reason() {
        let count: [AtomicU64; COUNTS] = std::array::from_fn(|_| AtomicU64::new(0));
        count_kept_drop(&count, KeptDrop::Target, 5 << 20);
        count_kept_drop(&count, KeptDrop::Ceiling, 3 << 20);
        count_kept_drop(&count, KeptDrop::Ceiling, 4 << 20);
        let c: [u64; COUNTS] = std::array::from_fn(|i| count[i].load(Relaxed));
        let mut want = [0u64; COUNTS];
        want[KEPT_DROPPED] = 1;
        want[KEPT_DROPPED_BYTES] = 5 << 20;
        want[KEPT_CEILING] = 2;
        want[KEPT_CEILING_BYTES] = 7 << 20;
        assert_eq!(c, want);
    }

    /// The line says the target's drops "for it" and the ceiling's apart,
    /// each with its own MB, among counts that all differ.
    #[test]
    fn the_line_says_the_targets_and_the_ceilings_drops_apart() {
        let mut c: [u64; COUNTS] = std::array::from_fn(|i| 100 + i as u64);
        c[KEPT_DROPPED] = 2;
        c[KEPT_DROPPED_BYTES] = 11 << 20;
        c[KEPT_CEILING] = 7;
        c[KEPT_CEILING_BYTES] = 13 << 20;
        let text = since_line(&c);
        assert!(
            text.contains("2 kept textures dropped for it (11 MB) and 7 for the kept side's ceiling (13 MB), "),
            "{text}"
        );
        assert!(text.starts_with("since the last line: 101 of 100 looks over the target, "), "{text}");
    }

    const PRESSED: Sample = Sample { refused: 1000, card_over: false };
    const CALM: Sample = Sample { refused: 0, card_over: false };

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
        assert_eq!(p.level, 0);
    }

    #[test]
    fn refusals_raise_fast_and_calm_lowers_slowly() {
        let mut p = Pressure::NEW;
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
        assert!(run(&mut p, PRESSED, 1000).is_empty());
        assert_eq!(run(&mut p, CALM, LOWER_FRAMES - 1), Vec::<u32>::new());
        assert_eq!(run(&mut p, CALM, 1), [3]);
        let mut q = Pressure::NEW;
        assert_eq!(run(&mut q, Sample { refused: 0, card_over: true }, RAISE_FRAMES), [1]);
    }

    #[test]
    fn calm_lowers_one_level_per_calm_down_to_zero() {
        let mut p = Pressure::NEW;
        assert_eq!(run(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE), [1, 2, 3, 4]);
        for level in (0..MOST_PRESSURE).rev() {
            assert!(run(&mut p, CALM, LOWER_FRAMES - 1).is_empty(), "lowered early to {}", p.level);
            assert_eq!(run(&mut p, CALM, 1), [level]);
        }
        assert!(run(&mut p, CALM, 10_000).is_empty());
        assert_eq!(p.level, 0);
    }

    #[test]
    fn the_card_past_its_target_thins_far_bands_only_and_holds() {
        const OVER: Sample = Sample { refused: 0, card_over: true };
        let mut p = Pressure::NEW;
        assert_eq!(run(&mut p, OVER, 100_000), (1..=CARD_OVER_MOST).collect::<Vec<_>>());
        let hot = Sample { refused: 5, card_over: true };
        assert_eq!(run(&mut p, hot, RAISE_FRAMES * 2), [3, 4]);
        let levels = run(&mut p, OVER, 1_000_000);
        assert_eq!(levels.last(), Some(&CARD_OVER_MOST));
        assert!(levels.iter().all(|&l| l >= CARD_OVER_MOST));
    }

    #[test]
    fn the_settle_pace_takes_a_level_at_a_time_and_thins_only_the_farthest() {
        const OVER: Sample = Sample { refused: 0, card_over: true };
        let mut p = Pressure::NEW;
        let run_by = |p: &mut Pressure, s: Sample, frames: u32| -> Vec<u32> {
            (0..frames).filter_map(|_| p.step_by(s, SETTLE_PACE)).collect()
        };
        assert!(run_by(&mut p, OVER, SETTLE_PACE.raise - 1).is_empty());
        assert_eq!(run_by(&mut p, OVER, 1), [1]);
        assert!(run_by(&mut p, OVER, 100_000).is_empty());
        assert_eq!(p.level, SETTLE_PACE.over_most);
        let hot = Sample { refused: 5, card_over: true };
        assert_eq!(run_by(&mut p, hot, SETTLE_PACE.raise * (MOST_PRESSURE - 1)), [2, 3, 4]);
        let levels = run_by(&mut p, OVER, 1_000_000);
        assert_eq!(levels.last(), Some(&SETTLE_PACE.over_most));
        assert!(levels.iter().all(|&l| l >= SETTLE_PACE.over_most));
        // Calm lowers as at the usual pace.
        let calm = LOWER_FRAMES << p.bounces;
        assert_eq!(run_by(&mut p, CALM, calm), [0]);
    }

    #[test]
    fn the_settle_threshold_names_its_own_reason() {
        let source = ShareSource::Budget { budget: 11 << 30, threshold: SETTLE_SHARE_UNDER };
        assert_eq!(source.why(), "the card's budget is under 12 GB");
        assert!(SHARE_UNDER < SETTLE_SHARE_UNDER && SETTLE_SHARE_UNDER < SHARE_UNDER_WINE);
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

    /// With [`Pace::unwind`]: three lowerings undone at once ask for eight
    /// times the calm; once the card has room each lowering that holds
    /// halves the next calm, so the levels come down in 6,750 frames (about
    /// four minutes at 30 fps) instead of 14,400 with the window of 300
    /// frames, in 8,100 (four and a half minutes) with [`BOUNCE_FRAMES`].
    #[test]
    fn a_lowering_that_holds_halves_the_calm_asked_for_again() {
        let before = Pace { bounce: 300, ..PACE };
        let unwinding = Pace { unwind: true, ..before };
        let unwinding_now = Pace { unwind: true, ..PACE };
        for (pace, frames, levels) in [
            (unwinding, 6_750, vec![3, 2, 1, 0]),
            (before, 6_750, vec![3]),
            (before, 14_400, vec![3, 2, 1, 0]),
            (unwinding_now, 8_100, vec![3, 2, 1, 0]),
            (PACE, 14_400, vec![3, 2, 1, 0]),
        ] {
            let mut p = Pressure::NEW;
            let mut run_by = |p: &mut Pressure, s: Sample, frames: u32| -> Vec<u32> {
                (0..frames).filter_map(|_| p.step_by(s, pace)).collect()
            };
            run_by(&mut p, PRESSED, RAISE_FRAMES * MOST_PRESSURE);
            for _ in 0..MOST_BOUNCES {
                while run_by(&mut p, CALM, 1).is_empty() {}
                assert_eq!(run_by(&mut p, PRESSED, RAISE_FRAMES), [MOST_PRESSURE]);
            }
            assert_eq!((p.level, p.bounces), (MOST_PRESSURE, MOST_BOUNCES));
            assert_eq!(run_by(&mut p, CALM, frames), levels, "{pace:?}");
        }
    }

    /// With [`Pace::unwind`] a lowering undone soon after does not count as
    /// one that held: the calm asked for stays doubled.
    #[test]
    fn a_lowering_undone_does_not_halve_the_calm_later() {
        let pace = Pace { unwind: true, bounce: 300, ..PACE };
        let mut p = Pressure::NEW;
        let mut run_by = |p: &mut Pressure, s: Sample, frames: u32| -> Vec<u32> {
            (0..frames).filter_map(|_| p.step_by(s, pace)).collect()
        };
        run_by(&mut p, PRESSED, RAISE_FRAMES * 2);
        assert_eq!(run_by(&mut p, CALM, LOWER_FRAMES), [1]);
        assert_eq!(run_by(&mut p, PRESSED, RAISE_FRAMES), [2]);
        assert_eq!(p.bounces, 1);
        assert!(run_by(&mut p, CALM, pace.bounce * 2).is_empty());
        assert_eq!(p.bounces, 1);
        assert_eq!(run_by(&mut p, CALM, LOWER_FRAMES * 2 - pace.bounce * 2), [1]);
        // That one held: halved.
        assert!(run_by(&mut p, CALM, pace.bounce + 1).is_empty());
        assert_eq!(p.bounces, 0);
    }

    /// A refill that pushes the card past its target 20 s after a lowering
    /// undoes it with [`BOUNCE_FRAMES`] (the calm asked for grows), not with
    /// the window of 300 frames before.
    #[test]
    fn a_refill_twenty_seconds_after_a_lowering_is_a_bounce() {
        for (bounce, bounced) in [(BOUNCE_FRAMES, 1), (300, 0)] {
            let pace = Pace { bounce, ..PACE };
            let mut p = Pressure::NEW;
            let run_by = |p: &mut Pressure, s: Sample, frames: u32| -> Vec<u32> {
                (0..frames).filter_map(|_| p.step_by(s, pace)).collect()
            };
            run_by(&mut p, PRESSED, RAISE_FRAMES * 2);
            assert_eq!(run_by(&mut p, CALM, LOWER_FRAMES), [1]);
            // The title streams detail back in (a refusal now and then keeps the next
            // lowering away), and 20 s after the lowering the card is pressed again.
            assert!(run_by(&mut p, CALM, 300).is_empty());
            assert!(run_by(&mut p, PRESSED, 1).is_empty());
            assert!(run_by(&mut p, CALM, 600 - 300 - 1 - RAISE_FRAMES).is_empty());
            assert_eq!(run_by(&mut p, PRESSED, RAISE_FRAMES), [2]);
            assert_eq!(p.bounces, bounced, "{bounce}");
        }
    }

    #[test]
    fn the_bounce_window_variable() {
        assert_eq!(bounce_frames_of(None), 1200);
        assert_eq!(bounce_frames_of(Some(" 300 ")), 300);
        assert_eq!(bounce_frames_of(Some("0")), BOUNCE_FRAMES);
        assert_eq!(bounce_frames_of(Some("x")), BOUNCE_FRAMES);
    }

    #[test]
    fn the_reserve_is_an_eighth_of_the_limit_and_at_least_four_gb() {
        assert_eq!(room_of(10 * GB, 16 * GB, None), 6 * GB);
        assert_eq!(room_of(40 * GB, 160 * GB, None), 20 * GB);
        assert_eq!(room_of(3 * GB, 16 * GB, None), 0);
        assert_eq!(room_of(60 * GB, 110 * GB, Some(55 * GB)), 5 * GB);
    }
}

#[cfg(test)]
mod share_tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn copies_are_packed_only_on_an_amd_card_short_of_memory() {
        let gb = |n: u64| n << 30;
        // An 8 GB AMD card (a budget of about 6.5 to 7.4 GB): packed.
        assert!(packs_on(true, false, gb(6) + (512 << 20)));
        assert!(packs_on(true, false, gb(10) - 1));
        // A larger AMD card, and any other vendor's: as before.
        assert!(!packs_on(true, false, gb(10)));
        assert!(!packs_on(true, false, gb(15)));
        assert!(!packs_on(false, false, gb(6)));
        assert!(!packs_on(false, false, gb(23)));
    }

    #[test]
    fn copies_are_not_packed_by_default_under_wine() {
        let gb = |n: u64| n << 30;
        // The same 8 GB AMD card under vkd3d-proton: not measured there, so
        // as before.
        assert!(!packs_on(true, true, gb(6) + (512 << 20)));
        assert!(!packs_on(true, true, gb(10) - 1));
        assert!(!packs_on(false, true, gb(6)));
    }

    #[test]
    fn pack_copies_asked_is_trimmed_one_or_zero_only() {
        // `1` and `0`, the spaces around them gone (cmd keeps the trailing
        // one after `set PALMLINE_PACK_COPIES=1 && ...`).
        for (value, asked) in [("1", true), ("1 ", true), (" 1 ", true), ("0", false), ("0 ", false), (" 0", false)] {
            assert_eq!(pack_copies_asked(Some(value)), Some(asked), "{value:?}");
        }
        // Nothing else is taken: the card's rule decides, as before.
        for value in [None, Some(""), Some("   "), Some("on"), Some("true"), Some("2"), Some("11")] {
            assert_eq!(pack_copies_asked(value), None, "{value:?}");
        }
    }

    #[test]
    fn alias_share_override_accepts_switch_words_and_whitespace() {
        for on in ["1", "true", "TRUE", "on", " yes ", " 1 "] {
            assert_eq!(parse_alias_share_override(Some(OsStr::new(on))), Some(true), "{on:?}");
        }
        for off in ["0", "false", "FALSE", "off", " no ", " 0 "] {
            assert_eq!(parse_alias_share_override(Some(OsStr::new(off))), Some(false), "{off:?}");
        }
        for auto in [None, Some(""), Some("   "), Some("auto"), Some("maybe")] {
            assert_eq!(parse_alias_share_override(auto.map(OsStr::new)), None, "{auto:?}");
        }
    }

    /// What [`share_decision`] answers for a card's budget.
    fn shares(asked: Option<bool>, uma: bool, budget: Option<u64>, wine: bool) -> Option<bool> {
        share_decision(asked, uma, budget, wine).map(|d| d.share)
    }

    #[test]
    fn alias_pool_shares_below_16_gib_under_wine_and_below_10_gib_natively() {
        let gib = |n: u64| n << 30;
        // Wine: a 12 GiB card (a budget near 10.3 GB, then a full 12) shares.
        assert_eq!(shares(None, false, Some(gib(10) + (300 << 20)), true), Some(true));
        assert_eq!(shares(None, false, Some(gib(12)), true), Some(true));
        assert_eq!(shares(None, false, Some(gib(16) - 1), true), Some(true));
        // Wine: a 16 GB card's budget is under its size (about 15 GiB): shares.
        assert_eq!(shares(None, false, Some(gib(15) + (512 << 20)), true), Some(true));
        // Wine: a budget of 16 GiB and larger does not (a 24 GB card).
        assert_eq!(shares(None, false, Some(gib(16)), true), Some(false));
        assert_eq!(shares(None, false, Some(gib(24)), true), Some(false));
        // Native: 12 GiB does not; the 10 GiB line is as it was.
        assert_eq!(shares(None, false, Some(gib(12)), false), Some(false));
        assert_eq!(shares(None, false, Some(gib(10)), false), Some(false));
        assert_eq!(shares(None, false, Some(gib(10) - 1), false), Some(true));
        assert_eq!(shares(None, false, Some(gib(8)), false), Some(true));
        // No figures and nothing else to go by: undecided.
        assert_eq!(shares(None, false, None, true), None);
        assert_eq!(shares(None, false, None, false), None);
    }

    #[test]
    fn alias_pool_override_wins_both_ways_and_uma_always_shares() {
        let gib = |n: u64| n << 30;
        for wine in [false, true] {
            for budget in [None, Some(gib(8)), Some(gib(12)), Some(gib(24))] {
                // Asked on or off, whatever the card, the host or the figures.
                assert_eq!(shares(Some(true), false, budget, wine), Some(true), "{wine} {budget:?}");
                assert_eq!(shares(Some(false), false, budget, wine), Some(false), "{wine} {budget:?}");
                assert_eq!(shares(Some(false), true, budget, wine), Some(false), "{wine} {budget:?}");
                // A UMA host shares, with or without figures, however large.
                assert_eq!(shares(None, true, budget, wine), Some(true), "{wine} {budget:?}");
            }
        }
    }

    #[test]
    fn alias_pool_decision_names_what_decided_it() {
        let gib = |n: u64| n << 30;
        let source = |asked, uma, budget, wine| share_decision(asked, uma, budget, wine).map(|d| d.source);
        assert_eq!(source(Some(true), true, Some(gib(8)), true), Some(ShareSource::Override));
        assert_eq!(source(None, true, Some(gib(24)), false), Some(ShareSource::Uma));
        assert_eq!(
            source(None, false, Some(gib(12)), true),
            Some(ShareSource::Budget { budget: gib(12), threshold: gib(16) })
        );
        assert_eq!(
            source(None, false, Some(gib(12)), false),
            Some(ShareSource::Budget { budget: gib(12), threshold: gib(10) })
        );
    }

    #[test]
    fn a_larger_card_shares_its_pool_only_where_the_pool_takes_much_of_it() {
        let mb = |n: u64| n << 20;
        // A 12 GB NVIDIA card on Windows: at native 4K and at 1440p as a
        // Series X, whatever the budget at the first placement, and at
        // 1080p as a Series S.
        assert!(shares_by_need(true, mb(11323), mb(5500)).is_some());
        assert!(shares_by_need(true, mb(11323), mb(3400)).is_some());
        assert!(shares_by_need(true, mb(12200), mb(3400)).is_some());
        assert!(shares_by_need(true, mb(11323), mb(1800)).is_none());
        // One of 24 GB has room for the pool at native 4K, on either side of
        // the quarter of its budget that pool comes to.
        assert!(shares_by_need(true, mb(23400), mb(5855)).is_none());
        assert!(shares_by_need(true, mb(23500), mb(5855)).is_none());
        // A card of 16 GB is under the line the rule stops at; from that
        // line on, no pool shares by its need.
        assert!(shares_by_need(true, mb(15200), mb(5855)).is_some());
        assert!(shares_by_need(true, mb(16383), mb(5855)).is_some());
        assert!(shares_by_need(true, mb(16384), mb(5855)).is_none());
        assert!(shares_by_need(true, mb(16384), u64::MAX).is_none());
        // Another vendor's card, or Wine: as before, by the budget alone.
        assert!(shares_by_need(false, mb(11323), mb(5500)).is_none());
        assert!(shares_by_need(false, mb(15500), mb(15000)).is_none());
    }

    #[test]
    fn a_sharing_decision_gives_its_reason_in_words() {
        let gib = |n: u64| n << 30;
        let why = |asked, uma, budget, wine| {
            share_decision(asked, uma, budget, wine).filter(|d| d.share).map(|d| d.source.why())
        };
        assert_eq!(why(Some(true), false, None, false), Some("PALMLINE_ALIAS_SHARE"));
        assert_eq!(why(None, true, None, false), Some("the card's memory is the system's"));
        assert_eq!(why(None, false, Some(gib(8)), false), Some("the card's budget is under 10 GB"));
        assert_eq!(why(None, false, Some(gib(12)), true), Some("the card's budget is under 16 GB"));
        // No reason where it does not share: the need of a placement may give one.
        assert_eq!(why(None, false, Some(gib(12)), false), None);
        assert_eq!(why(Some(false), true, Some(gib(8)), true), None);
    }
}

#[cfg(test)]
mod spare_tests {
    use super::{Figures, SPARE_LEAST, SPARE_MOST, Shared, spare_bytes};

    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;

    fn figures(budget: u64, used: u64) -> Option<Figures> {
        Some(Figures { budget, system: budget, used, commit_room: u64::MAX, small: false, shared: Shared::NONE })
    }

    fn target(budget: u64) -> u64 {
        figures(budget, 0).unwrap().target()
    }

    #[test]
    fn the_ceiling_drops_to_its_least_at_the_target_and_past_it() {
        for budget in [4 * GB, 8 * GB, 16 * GB] {
            for used in [target(budget), target(budget) + 1, budget, 2 * budget] {
                assert_eq!(
                    spare_bytes(figures(budget, used), 0),
                    SPARE_LEAST,
                    "{} GiB card, {} MB in use",
                    budget / GB,
                    used / MB
                );
            }
        }
    }

    #[test]
    fn the_ceiling_is_its_least_with_no_figures() {
        assert_eq!(spare_bytes(None, 0), SPARE_LEAST);
        assert_eq!(spare_bytes(None, 4 * GB), SPARE_LEAST);
    }

    /// Over every use from none to the budget, on cards of 4, 8 and 16 GiB,
    /// the ceiling stays in bytes between its least and its most and never
    /// passes half the room above its least.
    #[test]
    fn the_ceiling_is_bounded_in_bytes_for_every_use() {
        for budget in [4 * GB, 8 * GB, 16 * GB] {
            for used in (0..=budget).step_by(32 << 20) {
                let most = spare_bytes(figures(budget, used), 0);
                let half_room = target(budget).saturating_sub(used) / 2;
                assert!(
                    (SPARE_LEAST..=SPARE_MOST).contains(&most)
                        && most <= half_room.max(SPARE_LEAST),
                    "{} GiB card, {} MB in use: {} MB",
                    budget / GB,
                    used / MB,
                    most / MB
                );
            }
        }
    }

    #[test]
    fn the_heaps_kept_do_not_shrink_their_own_ceiling() {
        let without = spare_bytes(figures(8 * GB, 6 * GB), 0);
        assert_eq!(
            spare_bytes(figures(8 * GB, 6 * GB + without), without),
            without
        );
    }

    /// With the heaps kept at the ceiling, the use stays under the target
    /// wherever half the room is more than the least.
    #[test]
    fn heaps_kept_at_the_ceiling_leave_the_use_under_the_target() {
        for budget in [4 * GB, 8 * GB, 16 * GB] {
            for other in (0..=target(budget)).step_by(32 << 20) {
                let kept = spare_bytes(figures(budget, other), 0);
                if (target(budget) - other) / 2 >= SPARE_LEAST {
                    assert!(
                        other + kept <= target(budget),
                        "{} GiB card, {} MB in use besides the heaps",
                        budget / GB,
                        other / MB
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod reserve_tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;

    #[test]
    fn small_discrete_cards_reserve_by_default_and_larger_ones_do_not() {
        // 4, 6 and 8 GB cards as DXGI gives them, a 10 GB card a little under 10 GiB, and an
        // 8 GB budget asked on a 16 GB card.
        for memory in [4 * GB, 6 * GB, 8176 * MB, 8 * GB, 10_067 * MB, card_memory_of(16 * GB, 7178 * MB)] {
            assert!(reserve_for(None, Some(false), memory), "{} MB", memory >> 20);
            assert!(reserve_for(Some(" "), Some(false), memory), "{} MB", memory >> 20);
        }
        // 10 GiB and over, and a --card-budget over the card's.
        for memory in [10 * GB, 12 * GB, 16 * GB, 24 * GB, card_memory_of(16 * GB, 20 * GB)] {
            assert!(!reserve_for(None, Some(false), memory), "{} MB", memory >> 20);
        }
        // A card whose memory is not known, or not known to be its own: none by default.
        assert!(!reserve_for(None, Some(false), 0));
        assert!(!reserve_for(None, None, 8 * GB));
    }

    #[test]
    fn the_switch_turns_it_off_on_a_small_card_and_on_on_a_large_one_never_on_an_integrated_gpu() {
        assert!(!reserve_for(Some("0"), Some(false), 8 * GB));
        assert!(!reserve_for(Some(" off "), Some(false), card_memory_of(16 * GB, 7178 * MB)));
        assert!(reserve_for(Some("1"), Some(false), 16 * GB));
        assert!(reserve_for(Some("1"), None, 16 * GB));
        assert!(!reserve_for(None, Some(true), 512 * MB));
        assert!(!reserve_for(Some("1"), Some(true), 512 * MB));
        assert!(reserve_for(Some("auto"), Some(false), 8 * GB));
        assert!(!reserve_for(Some("auto"), Some(false), 16 * GB));
    }

    #[test]
    fn the_card_memory_is_the_launchs_budget_where_lower() {
        assert_eq!(card_memory_of(16 * GB, 0), 16 * GB);
        assert_eq!(card_memory_of(16 * GB, 7178 * MB), 7178 * MB);
        assert_eq!(card_memory_of(8 * GB, 12 * GB), 8 * GB);
        assert_eq!(card_memory_of(0, 7178 * MB), 7178 * MB);
        assert_eq!(card_memory_of(0, 0), 0);
    }

    #[test]
    fn the_reservation_is_the_layers_budget_at_most_what_the_system_can_reserve() {
        assert_eq!(reserve_target(7300 * MB, 0, 7300 * MB), 7300 * MB);
        assert_eq!(reserve_target(3900 * MB, 0, 7300 * MB), 3900 * MB);
        assert_eq!(reserve_target(15_000 * MB, 0, 7178 * MB), 7178 * MB);
        // Room counted net of what is held does not take it down; never over the budget.
        assert_eq!(reserve_target(100 * MB, 3900 * MB, 7300 * MB), 3900 * MB);
        assert_eq!(reserve_target(100 * MB, 7300 * MB, 7000 * MB), 7000 * MB);
        assert_eq!(reserve_target(0, 0, 7300 * MB), 0);
    }

    #[test]
    fn the_reservation_is_set_again_on_a_change_of_32_mb_or_when_the_system_holds_less() {
        assert!(reserve_due(7178 * MB, None, 0));
        assert!(!reserve_due(0, None, 0));
        assert!(!reserve_due(0, Some(7178 * MB), 7178 * MB));
        assert!(!reserve_due(7178 * MB, Some(7178 * MB), 7178 * MB));
        assert!(!reserve_due(7200 * MB, Some(7178 * MB), 7178 * MB));
        assert!(!reserve_due(7150 * MB, Some(7178 * MB), 7178 * MB));
        assert!(reserve_due(7210 * MB, Some(7178 * MB), 7178 * MB));
        assert!(reserve_due(7146 * MB, Some(7178 * MB), 7178 * MB));
        assert!(reserve_due(7178 * MB, Some(7178 * MB), 7146 * MB - 1));
        assert!(!reserve_due(7178 * MB, Some(7178 * MB), 7146 * MB));
    }

    #[test]
    fn the_reservations_line_says_what_was_asked_and_what_the_system_holds() {
        assert_eq!(
            reserve_line(7178 * MB, 7178 * MB, 8100 * MB, 7178 * MB, 15_800 * MB, 0),
            "card memory: 7178 MB of the card's own reserved for this process (PALMLINE_VRAM_RESERVE): asked 7178 MB, \
             the system could reserve 8100 MB, budget 7178 MB (the system's 15800 MB), held before 0 MB"
        );
    }
}
