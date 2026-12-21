//! The write-combined heap and the alias pool given room, the 16-bit range
//! allocator's slot ensure under its lock, and ray-tracing structure memory.

use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
use super::interface::RETAIL_BUILD;

/// The write-combined heap's size given to the title in place of the
/// console's: the most its allocator's u32 offsets hold, on the heap's
/// 2 MiB pages.
const WC_HEAP: u64 = 0xF000_0000;

/// The alias pool's pages given to the title in place of the console's
/// (3 GiB): the title turns the count into bytes in 32 bits. 2 GiB was too
/// few at native 3840x2160 with every quality row at its most: the title's
/// own capacity check (`cmp rax, rcx; jbe; int3` at +0x247_3E88, the pool's
/// bytes as pages << 16) asked for 2406 MiB on an RTX 5090 and stopped
/// every start. The pool is reserved and committed only where the title
/// touches it (`palmline_hle` `alias_pool_pages`), so a larger one costs no
/// memory until it is used. 0x8000 already set bit 31 of the byte count, so
/// the title's compares of it are unsigned, and 0xC000 adds no new case.
const ALIAS_PAGES: u32 = 0xC000;
/// The most pages the title can count: it shifts the count by 16 in a
/// 32-bit register (`shl`, the page allocation), and a bit more would leave
/// it a pool of no size.
const MOST_ALIAS_PAGES: u32 = u32::MAX >> 16;
const _: () = assert!(ALIAS_PAGES <= MOST_ALIAS_PAGES);

/// `xmem_extheap_alloc_vfn` and `xmem_extheap_free_vfn` as they were.
static WC_HEAP_ALLOC: AtomicUsize = AtomicUsize::new(0);

static WC_HEAP_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `xmem_extheap_alloc_vfn(allocator, size, align)`: the
/// function as it was, then the pages of what it handed out are committed
/// if the allocator is the write-combined heap's (`palmline_gpu::wcdemand`).
extern "system" fn wc_heap_alloc(allocator: u64, size: u64, align: u64) -> u64 {
    // SAFETY: the function as it was, with its arguments.
    let original: extern "system" fn(u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(WC_HEAP_ALLOC.load(Ordering::Acquire)) };
    let at = original(allocator, size, align);
    palmline_hle::wcdemand::allocated(allocator as usize, at as usize, size as usize);
    at
}

/// In place of `xmem_extheap_free_vfn(allocator, address)`: the pages only
/// this allocation holds are given back, then the function as it was.
extern "system" fn wc_heap_free(allocator: u64, at: u64) -> u64 {
    palmline_hle::wcdemand::freeing(allocator as usize, at as usize);
    // SAFETY: the function as it was, with its arguments; its `rax` is passed back.
    let original: extern "system" fn(u64, u64) -> u64 =
        unsafe { std::mem::transmute(WC_HEAP_FREE.load(Ordering::Acquire)) };
    original(allocator, at)
}

/// Gives the title's write-combined heap and its alias pool room past the
/// console's (`palmline_game::hooks::Capacities`), in the image at `base`,
/// if it is a build we have them for. Both are sized for the console's
/// memory, by the model the title sees, and the title stops at a break
/// when its render targets do not fit: at the render sizes and quality
/// options this host is given they do not (the pool's placer wanted 811
/// and 1293 MiB of its 710; the heap had no range for a target of the
/// output's size). Here neither size is memory: the heap is a reservation
/// committed as the title allocates from it (`palmline_gpu::wcdemand`), and
/// the pool's pages are a section never committed, its targets and buffers
/// on the card only (`palmline_gpu::regions`).
///
/// The pool's page numbers lie in a table in the image with room for 1 GiB
/// of pages, so the table moves to memory of ours near the image and the
/// four instructions that address it are aimed there, and the two counts go
/// with it: all six places or none ([`patch_all`]); without that the pool
/// keeps the console's size. Call before the title runs. An error if the
/// title's code was left half changed: the title must not run then.
pub fn capacities(blake3_hex: &str, base: usize) -> anyhow::Result<()> {
    let Some(c) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.capacities.as_ref()) else {
        tracing::warn!("hook: none for this build (capacities): the write-combined heap and the alias pool are the console's");
        return Ok(());
    };
    palmline_hle::title_wc_heap(base + c.wc_heap_allocator);
    // The heap committed as it is used: both entries hooked, or the heap
    // stays the title's own commit (at the size patched below).
    let entries = [
        ("xmem_extheap_alloc_vfn", c.wc_heap_alloc, wc_heap_alloc as *const () as usize, &WC_HEAP_ALLOC),
        ("xmem_extheap_free_vfn", c.wc_heap_free, wc_heap_free as *const () as usize, &WC_HEAP_FREE),
    ];
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = entries
        .iter()
        .find(|(_, f, ..)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry);
    match differs {
        Some((name, f, ..)) => tracing::warn!("hook: {name} at title+{:#x} is not the code the table names", f.rva),
        None => {
            // SAFETY: the table is for this exact image (its hash), mapped at `base`, its
            // entries compared above, and no title code runs yet. The alloc's detour goes
            // first: alone it commits pages that are committed already.
            let placed = entries.iter().all(|&(name, f, hook, original)| {
                match unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
                        false
                    }
                }
            });
            if placed {
                palmline_hle::wcdemand::arm(base + c.wc_heap_allocator);
                tracing::debug!("hook: write-combined heap reserved, committed as the title allocates from it");
            }
        }
    }
    // SAFETY (every patch below): the table is for this exact image (its
    // hash), mapped at `base`; each patch replaces bytes it compares
    // first with as many, and no title code runs yet.
    let heap = c
        .wc_heap
        .iter()
        .filter(|&&(rva, size)| match unsafe {
            palmline_loader::patch(base + rva, &size.to_le_bytes(), &WC_HEAP.to_le_bytes())
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("hook: write-combined heap size at title+{rva:#x} not patched: {e}");
                false
            }
        })
        .count();
    tracing::debug!(
        "hook: write-combined heap of {WC_HEAP:#x} bytes in {heap} of {} rows of the title's sizes",
        c.wc_heap.len()
    );

    let table = match palmline_loader::near_data(base + c.alias_page_table, ALIAS_PAGES as usize * 8) {
        Ok(table) => table,
        Err(e) => {
            tracing::warn!("hook: alias pool not enlarged: {e}");
            return Ok(());
        }
    };
    let done = alias_sites(c, base, table, ALIAS_PAGES).map_err(NotPatched::AsItWas).and_then(|sites| {
        patch_all(
            &sites,
            // SAFETY: the table is for this exact image (its hash), mapped at `base`; every site is
            // as long after the change as before it.
            |s| unsafe { std::slice::from_raw_parts((base + s.rva) as *const u8, s.old.len()) }.to_vec(),
            // SAFETY: as above; whole instructions for as many, and no title code runs yet.
            |rva, old, new| unsafe { palmline_loader::patch(base + rva, old, new) }.map_err(|e| e.to_string()),
        )
    });
    match done {
        Ok(()) => {}
        Err(NotPatched::AsItWas(e)) => {
            tracing::warn!("hook: alias pool not enlarged: {e}");
            return Ok(());
        }
        Err(NotPatched::HalfChanged(e)) => {
            tracing::error!("hook: title code left half changed: {e}");
            anyhow::bail!("The game was not started: its code in memory was left half changed ({e}). Please start it again.");
        }
    }
    // Only now: the count names the pool's allocation, and the title asks for it only if every
    // place that loads it was changed.
    palmline_hle::alias_pool_pages(ALIAS_PAGES as usize);
    tracing::debug!(
        "hook: alias pool of {ALIAS_PAGES:#x} pages ({} MiB) in both console models' counts, its page table moved to {table:#x}",
        ALIAS_PAGES as usize >> 4,
    );
    Ok(())
}

/// Why [`patch_all`] changed nothing, and what stands there now.
#[derive(Debug, PartialEq, Eq)]
enum NotPatched {
    /// The title's own code at every site.
    AsItWas(String),
    /// Some sites changed and others not: the title must not run.
    HalfChanged(String),
}

/// Title code to change: where (an offset in the image), the bytes there
/// and the bytes to go there.
#[derive(Debug, PartialEq, Eq)]
struct Site {
    rva: usize,
    old: Vec<u8>,
    new: Vec<u8>,
}

/// Every place to change for an alias pool of `pages` pages whose page
/// numbers lie at `table`, in the image at `base`: the instructions that
/// address the table, then those that load the count.
fn alias_sites(c: &palmline_game::hooks::Capacities, base: usize, table: usize, pages: u32) -> Result<Vec<Site>, String> {
    if pages > MOST_ALIAS_PAGES {
        return Err(format!("{pages:#x} pages are more than the title can count ({MOST_ALIAS_PAGES:#x})"));
    }
    // An instruction that addresses the table, aimed at `to`.
    let lea = |rva: usize, head: [u8; 3], to: usize| -> Option<Vec<u8>> {
        let disp = i32::try_from(to as i64 - (base + rva + 7) as i64).ok()?;
        Some([&head[..], &disp.to_le_bytes()].concat())
    };
    let mut sites = Vec::with_capacity(c.alias_page_table_uses.len() + c.alias_pages.len());
    for &(rva, head) in &c.alias_page_table_uses {
        let (Some(old), Some(new)) = (lea(rva, head, base + c.alias_page_table), lea(rva, head, table)) else {
            return Err(format!("the table of ours is out of reach of title+{rva:#x}"));
        };
        sites.push(Site { rva, old, new });
    }
    for &(rva, opcode, count) in &c.alias_pages {
        let load = |n: u32| [&[opcode][..], &n.to_le_bytes()].concat();
        sites.push(Site { rva, old: load(count), new: load(pages) });
    }
    Ok(sites)
}

/// Changes every site or none: the page allocation fills the table the
/// placer reads, and the count goes with both. All are compared (`code`, the
/// bytes at a site) before the first is written (`write(rva, old, new)`); if
/// a write fails, those before it are put back. What the error says of the
/// code is read from it after that, not taken from the writes' word.
fn patch_all(
    sites: &[Site],
    code: impl Fn(&Site) -> Vec<u8>,
    mut write: impl FnMut(usize, &[u8], &[u8]) -> Result<(), String>,
) -> Result<(), NotPatched> {
    if let Some(s) = sites.iter().find(|s| code(s) != s.old) {
        return Err(NotPatched::AsItWas(format!(
            "the code at title+{:#x} is not what the table names; nothing changed",
            s.rva
        )));
    }
    for (i, s) in sites.iter().enumerate() {
        let Err(e) = write(s.rva, &s.old, &s.new) else { continue };
        let failed: Vec<String> = sites[..i]
            .iter()
            .filter_map(|s| write(s.rva, &s.new, &s.old).err().map(|e| format!("title+{:#x}: {e}", s.rva)))
            .collect();
        let e = format!("title+{:#x} not changed: {e}", s.rva);
        let other: Vec<String> = sites.iter().filter(|s| code(s) != s.old).map(|s| format!("title+{:#x}", s.rva)).collect();
        return Err(if other.is_empty() {
            NotPatched::AsItWas(format!("{e}; the {i} before it put back"))
        } else {
            NotPatched::HalfChanged(format!("{e}; NOT put back: {} [{}]", other.join(", "), failed.join("; ")))
        });
    }
    Ok(())
}

#[cfg(test)]
mod alias_pool_tests {
    use super::{ALIAS_PAGES, MOST_ALIAS_PAGES, NotPatched, RETAIL_BUILD, Site, alias_sites, patch_all};
    use std::cell::RefCell;

    const BASE: usize = 0x1_4000_0000;

    fn capacities() -> &'static palmline_game::hooks::Capacities {
        palmline_game::hooks::hooks(RETAIL_BUILD).and_then(|h| h.capacities.as_ref()).expect("the build's entry")
    }

    #[test]
    fn every_place_of_the_table_and_the_count_is_changed() {
        let c = capacities();
        let table = BASE + 0x1000_0000;
        let sites = alias_sites(c, BASE, table, ALIAS_PAGES).unwrap();
        assert_eq!(sites.len(), c.alias_page_table_uses.len() + c.alias_pages.len());
        for (s, &(rva, head)) in sites.iter().zip(&c.alias_page_table_uses) {
            let aims_at = |code: &[u8]| (BASE + rva + 7).wrapping_add_signed(i32::from_le_bytes(code[3..].try_into().unwrap()) as isize);
            assert_eq!((s.rva, &s.old[..3], &s.new[..3]), (rva, &head[..], &head[..]));
            assert_eq!((aims_at(&s.old), aims_at(&s.new)), (BASE + c.alias_page_table, table));
        }
        for (s, &(rva, opcode, count)) in sites[c.alias_page_table_uses.len()..].iter().zip(&c.alias_pages) {
            assert_eq!((s.rva, s.old[0], s.new[0]), (rva, opcode, opcode));
            assert_eq!(s.old[1..], count.to_le_bytes());
            assert_eq!(s.new[1..], ALIAS_PAGES.to_le_bytes());
        }
    }

    #[test]
    fn a_count_the_title_cannot_shift_is_refused() {
        let c = capacities();
        let table = BASE + 0x1000_0000;
        for pages in [ALIAS_PAGES, MOST_ALIAS_PAGES] {
            assert_eq!(u64::from(pages << 16), u64::from(pages) << 16);
            assert!(alias_sites(c, BASE, table, pages).is_ok());
        }
        assert_eq!(MOST_ALIAS_PAGES, 0xffff);
        assert!(alias_sites(c, BASE, table, MOST_ALIAS_PAGES + 1).is_err());
        assert!(alias_sites(c, BASE, BASE + (4 << 30), ALIAS_PAGES).is_err(), "a table out of the instructions' reach");
    }

    /// The code at each site.
    fn image(sites: &[Site]) -> RefCell<Vec<(usize, Vec<u8>)>> {
        RefCell::new(sites.iter().map(|s| (s.rva, s.old.clone())).collect())
    }

    /// [`patch_all`] on `image`; the writes in `fails` (where, the byte to be written) fail.
    fn run(image: &RefCell<Vec<(usize, Vec<u8>)>>, sites: &[Site], fails: &[(usize, u8)]) -> Result<(), NotPatched> {
        patch_all(
            sites,
            |s| image.borrow().iter().find(|(rva, _)| *rva == s.rva).unwrap().1.clone(),
            |rva, old, new| {
                if fails.contains(&(rva, new[0])) {
                    return Err("protected".to_owned());
                }
                let mut image = image.borrow_mut();
                let code = &mut image.iter_mut().find(|(r, _)| *r == rva).unwrap().1;
                assert_eq!(code, old);
                *code = new.to_vec();
                Ok(())
            },
        )
    }

    #[test]
    fn the_sites_change_together_or_not_at_all() {
        let sites: Vec<Site> = [0x10, 0x20, 0x30].map(|rva| Site { rva, old: vec![1], new: vec![2] }).into();
        let code = |image: &RefCell<Vec<(usize, Vec<u8>)>>| image.borrow().iter().map(|(_, c)| c[0]).collect::<Vec<_>>();

        let all = image(&sites);
        assert_eq!(run(&all, &sites, &[]), Ok(()));
        assert_eq!(code(&all), [2, 2, 2]);

        // Another code at the last: seen before the first is written.
        let other = image(&sites);
        other.borrow_mut()[2].1 = vec![9];
        assert!(matches!(run(&other, &sites, &[]), Err(NotPatched::AsItWas(e)) if e.contains("nothing changed")));
        assert_eq!(code(&other), [1, 1, 9]);

        // Each in turn cannot be written: the ones before it go back.
        for (i, s) in sites.iter().enumerate() {
            let part = image(&sites);
            let Err(NotPatched::AsItWas(e)) = run(&part, &sites, &[(s.rva, 2)]) else { panic!("{i}") };
            assert!(e.contains(&format!("title+{:#x}", s.rva)) && e.contains(&format!("the {i} before it put back")), "{e}");
            assert_eq!(code(&part), [1, 1, 1]);
        }
    }

    /// Where a site cannot go back either the code is mixed, and only that is an error of its own:
    /// the title does not run on it.
    #[test]
    fn code_left_half_changed_is_told_from_code_as_it_was() {
        let sites: Vec<Site> = [0x10, 0x20, 0x30].map(|rva| Site { rva, old: vec![1], new: vec![2] }).into();
        for (fails, stuck, left) in [
            (&[(0x20, 2), (0x10, 1)][..], "NOT put back: title+0x10 [", [2, 1, 1]),
            (&[(0x30, 2), (0x10, 1)], "NOT put back: title+0x10 [", [2, 1, 1]),
            (&[(0x30, 2), (0x20, 1)], "NOT put back: title+0x20 [", [1, 2, 1]),
            (&[(0x30, 2), (0x10, 1), (0x20, 1)], "NOT put back: title+0x10, title+0x20 [", [2, 2, 1]),
        ] {
            let image = image(&sites);
            let Err(NotPatched::HalfChanged(e)) = run(&image, &sites, fails) else { panic!("{fails:?}") };
            assert!(e.contains(stuck) && e.contains("protected"), "{e}");
            assert_eq!(image.borrow().iter().map(|(_, c)| c[0]).collect::<Vec<_>>(), left);
        }

        // A write that says it failed but changed the code, and one back that says it worked and did
        // not: the code is read again, so neither passes for the title's own.
        let code = RefCell::new(vec![1u8, 1]);
        let two = &sites[..2];
        let at = |s: &Site| vec![code.borrow()[s.rva / 0x10 - 1]];
        let half = patch_all(two, at, |rva, _, new| {
            code.borrow_mut()[rva / 0x10 - 1] = new[0];
            if rva == 0x20 { Err("torn".to_owned()) } else { Ok(()) }
        });
        assert!(matches!(half, Err(NotPatched::HalfChanged(e)) if e.contains("title+0x20")));
        *code.borrow_mut() = vec![1, 1];
        let half = patch_all(two, at, |rva, _, new| {
            if rva != 0x10 {
                return Err("protected".to_owned());
            }
            if new[0] == 2 {
                code.borrow_mut()[0] = 2;
            }
            Ok(())
        });
        assert!(matches!(half, Err(NotPatched::HalfChanged(e)) if e.contains("NOT put back: title+0x10")));
    }
}

/// `sub_140BC0380(this, size, slot)` as it was.
static SLOT_ENSURE_ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// The allocator's recursive critical section, as the image has it: the
/// object, the lock and the unlock.
static ALLOCATOR_LOCK_OBJECT: AtomicUsize = AtomicUsize::new(0);

static ALLOCATOR_LOCK: AtomicUsize = AtomicUsize::new(0);

static ALLOCATOR_UNLOCK: AtomicUsize = AtomicUsize::new(0);

/// The allocator's capacity, watermark and two list heads, and whether the
/// one-shot log of them has run.
static RANGE_GLOBALS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];

static RANGE_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The slot ensure's arguments and result, and the lock's one argument.
type SlotEnsureFn = unsafe extern "system" fn(usize, u32, usize) -> usize;

type LockFn = unsafe extern "system" fn(usize);

/// Says once what the allocator's globals hold: the node array's capacity,
/// the free-range watermark and the two reserved list heads, and whether the
/// heads are the init's adjacent top pair (values `capacity-2`/`capacity-1`,
/// one apart, as the init at `+0x5BA9270` sets them — the globals themselves
/// sit two bytes apart, `0x908f030`/`0x908f032`). That is what makes the
/// free-node patch's `jbe` exactly the out-of-range half rather than a
/// guess (issue #395, S2 §2.2).
fn range_geometry_once() {
    if RANGE_LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    // SAFETY: the title's four globals in its mapped image, read as the title
    // writes them (a u32 and three u16); this is a diagnostic of values the
    // allocator keeps for the run.
    let (capacity, watermark, head_a, head_b) = unsafe {
        (
            (RANGE_GLOBALS[0].load(Ordering::Relaxed) as *const u32).read_volatile(),
            (RANGE_GLOBALS[1].load(Ordering::Relaxed) as *const u16).read_volatile(),
            (RANGE_GLOBALS[2].load(Ordering::Relaxed) as *const u16).read_volatile(),
            (RANGE_GLOBALS[3].load(Ordering::Relaxed) as *const u16).read_volatile(),
        )
    };
    tracing::info!(
        capacity,
        watermark,
        head_a,
        head_b,
        "hook: range allocator's nodes, watermark, heads (heads adjacent, capacity-2/capacity-1: {})",
        head_a.wrapping_add(1) == head_b
    );
}

/// In place of `sub_140BC0380`: the slot's A and B sizes are read, the four
/// free/alloc helpers are called and the tail call runs as one step under the
/// allocator's own lock, so two workers cannot both pass the size test on one
/// slot and overwrite a live node (issue #395: a list cycle a walker spins on,
/// or a dangling -1 link whose merge writes 20 bytes times 0xFFFFFFFF past the
/// array). The helpers take the same object and it is recursive (the lock at
/// `+0x4B40` counts its owner's re-entries), so their own lock/unlock nest.
unsafe extern "system" fn slot_ensure_locked(this: usize, size: u32, slot: usize) -> usize {
    // SAFETY: all three are stored before the detour is placed and never change.
    let (lock, unlock, original) = unsafe {
        (
            std::mem::transmute::<usize, LockFn>(ALLOCATOR_LOCK.load(Ordering::Relaxed)),
            std::mem::transmute::<usize, LockFn>(ALLOCATOR_UNLOCK.load(Ordering::Relaxed)),
            std::mem::transmute::<usize, SlotEnsureFn>(SLOT_ENSURE_ORIGINAL.load(Ordering::Acquire)),
        )
    };
    let object = ALLOCATOR_LOCK_OBJECT.load(Ordering::Relaxed);
    range_geometry_once();
    // SAFETY: the allocator's own object and entry points, and the body as it
    // was with its own arguments.
    unsafe {
        lock(object);
        let out = original(this, size, slot);
        unlock(object);
        out
    }
}

/// Wraps the title's 16-bit range allocator's slot ensure in the allocator's
/// own lock and makes its free-node check reject the -1 link, in the image at
/// `base`, if it is a build we have them for
/// (`palmline_game::hooks::RangeAllocator`). Without the first, two workers can
/// both pass the slot size test and overwrite a live node: the free lists take
/// a cycle (a walker spins for good) or a link becomes -1 (the merge scales it
/// by the node's 20 bytes and writes far outside the array). Without the
/// second, `is_free_node(-1)` is true and the "mint a node" path hands -1 to
/// that merge. Call before the title runs.
///
/// Ported from Victory-xmem's `crates/victory-loader/src/range_allocator.rs`
/// (upstream PR #466, by vMohammad24, GPL-3.0-or-later; ported 2026-12-06):
/// the same two fixes at the same three RVAs, with `palmline_loader::detour`
/// building the relay, the copy of the displaced prologue and the jump back,
/// so no page is written executable and writable at once and no hand-written
/// trampoline is needed.
pub fn range_allocator(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "#395's hang and its -1 crash are not fixed";
    let Some(r) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.range_allocator.as_ref()) else {
        tracing::warn!("hook: none for this build (range allocator): {WITHOUT}");
        return;
    };
    for (slot, rva) in RANGE_GLOBALS.iter().zip([r.capacity, r.watermark, r.head_a, r.head_b]) {
        slot.store(base + rva, Ordering::Relaxed);
    }
    ALLOCATOR_LOCK_OBJECT.store(base + r.lock_object, Ordering::Relaxed);
    ALLOCATOR_LOCK.store(base + r.lock, Ordering::Relaxed);
    ALLOCATOR_UNLOCK.store(base + r.unlock, Ordering::Relaxed);
    let f = &r.slot_ensure;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`;
    // the entry bytes are whole instructions with no rip-relative operand and
    // no branch into them, and no title code runs yet.
    match unsafe {
        palmline_loader::detour(
            base + f.rva,
            f.entry,
            f.rip_relative,
            slot_ensure_locked as *const () as usize,
            &SLOT_ENSURE_ORIGINAL,
        )
    } {
        Ok(()) => tracing::info!(
            site = format_args!("{:#x}", f.rva),
            "hook: range allocator's slot ensure runs under the allocator's lock (the race between workers is gone)"
        ),
        Err(e) => tracing::warn!(
            "hook: range allocator's slot ensure at title+{:#x} not placed: {e}; {WITHOUT}",
            f.rva
        ),
    }
    let p = &r.is_free_node_head;
    // SAFETY: as above; the patch replaces bytes it compares first with as many.
    match unsafe { palmline_loader::patch(base + p.rva, p.old, p.new) } {
        Ok(()) => tracing::info!(
            site = format_args!("{:#x}", p.rva),
            "hook: range allocator's free-node check rejects the -1 link (the merge's wild write is unreachable from there)"
        ),
        Err(e) => tracing::warn!(
            "hook: range allocator's free-node check at title+{:#x} not patched: {e}; {WITHOUT}",
            p.rva
        ),
    }
}

#[cfg(test)]
mod range_allocator_tests {
    use super::{ALLOCATOR_LOCK, ALLOCATOR_LOCK_OBJECT, ALLOCATOR_UNLOCK, RANGE_LOGGED, RETAIL_BUILD, SLOT_ENSURE_ORIGINAL, slot_ensure_locked};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    static LOCKED: AtomicBool = AtomicBool::new(false);
    static LOCK_TIMEOUT: AtomicBool = AtomicBool::new(false);
    static ENTERED: AtomicBool = AtomicBool::new(false);
    static CONTENDED: AtomicBool = AtomicBool::new(false);
    static UNLOCKED_ENTRY: AtomicBool = AtomicBool::new(false);
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    static OVERLAPS: AtomicUsize = AtomicUsize::new(0);
    static SLOT_VALUE: AtomicUsize = AtomicUsize::new(0);
    static LOCK_CALLS: AtomicUsize = AtomicUsize::new(0);
    static LOCK_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);
    static UNLOCK_CALLS: AtomicUsize = AtomicUsize::new(0);

    struct RestoreCallbacks {
        original: usize,
        lock: usize,
        unlock: usize,
        object: usize,
        logged: bool,
    }

    impl Drop for RestoreCallbacks {
        fn drop(&mut self) {
            SLOT_ENSURE_ORIGINAL.store(self.original, Ordering::Release);
            ALLOCATOR_LOCK.store(self.lock, Ordering::Release);
            ALLOCATOR_UNLOCK.store(self.unlock, Ordering::Release);
            ALLOCATOR_LOCK_OBJECT.store(self.object, Ordering::Release);
            RANGE_LOGGED.store(self.logged, Ordering::Release);
        }
    }

    unsafe extern "system" fn test_lock(_: usize) {
        LOCK_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while LOCKED.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            if std::time::Instant::now() >= deadline {
                LOCK_TIMEOUT.store(true, Ordering::Relaxed);
                return;
            }
            std::thread::yield_now();
        }
        LOCK_CALLS.fetch_add(1, Ordering::Relaxed);
    }

    unsafe extern "system" fn test_unlock(_: usize) {
        UNLOCK_CALLS.fetch_add(1, Ordering::Relaxed);
        LOCKED.store(false, Ordering::Release);
    }

    unsafe extern "system" fn test_slot_ensure(_: usize, size: u32, slot: usize) -> usize {
        if !LOCKED.load(Ordering::Acquire) {
            UNLOCKED_ENTRY.store(true, Ordering::Relaxed);
        }
        if ACTIVE.fetch_add(1, Ordering::SeqCst) != 0 {
            OVERLAPS.fetch_add(1, Ordering::SeqCst);
        }
        ENTERED.store(true, Ordering::Release);
        let old = SLOT_VALUE.load(Ordering::Relaxed);
        // Keep the first call inside the original until the second worker
        // has reached the lock callback, so this is actual lock contention.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while old == 0 && LOCK_ATTEMPTS.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        if old == 0 && LOCK_ATTEMPTS.load(Ordering::SeqCst) >= 2 {
            CONTENDED.store(true, Ordering::Relaxed);
        }
        SLOT_VALUE.store(old + size as usize, Ordering::Relaxed);
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
        slot
    }

    #[test]
    fn two_workers_updating_one_slot_enter_the_original_one_at_a_time() {
        LOCKED.store(false, Ordering::Relaxed);
        LOCK_TIMEOUT.store(false, Ordering::Relaxed);
        ENTERED.store(false, Ordering::Relaxed);
        CONTENDED.store(false, Ordering::Relaxed);
        UNLOCKED_ENTRY.store(false, Ordering::Relaxed);
        ACTIVE.store(0, Ordering::Relaxed);
        OVERLAPS.store(0, Ordering::Relaxed);
        SLOT_VALUE.store(0, Ordering::Relaxed);
        LOCK_CALLS.store(0, Ordering::Relaxed);
        LOCK_ATTEMPTS.store(0, Ordering::Relaxed);
        UNLOCK_CALLS.store(0, Ordering::Relaxed);
        let _restore = RestoreCallbacks {
            original: SLOT_ENSURE_ORIGINAL.swap(test_slot_ensure as usize, Ordering::AcqRel),
            lock: ALLOCATOR_LOCK.swap(test_lock as usize, Ordering::AcqRel),
            unlock: ALLOCATOR_UNLOCK.swap(test_unlock as usize, Ordering::AcqRel),
            object: ALLOCATOR_LOCK_OBJECT.swap(1, Ordering::AcqRel),
            logged: RANGE_LOGGED.swap(true, Ordering::AcqRel),
        };

        let (first, second, did_enter) = std::thread::scope(|scope| {
            let first = scope.spawn(|| unsafe { slot_ensure_locked(1, 1, 7) });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
            while !ENTERED.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            let did_enter = ENTERED.load(Ordering::Acquire);
            let second = did_enter.then(|| scope.spawn(|| unsafe { slot_ensure_locked(1, 1, 7) }));
            (first.join(), second.map(|worker| worker.join()), did_enter)
        });
        assert!(did_enter, "first worker did not reach the original");
        assert_eq!(first.unwrap(), 7);
        assert_eq!(second.unwrap().unwrap(), 7);
        assert_eq!(LOCK_CALLS.load(Ordering::Relaxed), 2);
        assert_eq!(LOCK_ATTEMPTS.load(Ordering::Relaxed), 2);
        assert_eq!(UNLOCK_CALLS.load(Ordering::Relaxed), 2);
        assert!(!LOCK_TIMEOUT.load(Ordering::Relaxed));
        assert!(CONTENDED.load(Ordering::Relaxed));
        assert!(!UNLOCKED_ENTRY.load(Ordering::Relaxed));
        assert_eq!(OVERLAPS.load(Ordering::Relaxed), 0);
        assert_eq!(SLOT_VALUE.load(Ordering::Relaxed), 2);
    }

    fn range_allocator() -> palmline_game::hooks::RangeAllocator {
        palmline_game::hooks::hooks(RETAIL_BUILD).and_then(|h| h.range_allocator).expect("the build's entry")
    }

    /// The free-node patch changes one byte of the check, `je` to `jbe`: same
    /// length, same target, so the free set only ever narrows (issue #395).
    #[test]
    fn the_free_node_check_rejects_the_negative_index() {
        let p = range_allocator().is_free_node_head;
        assert_eq!(p.old.len(), p.new.len());
        assert_eq!(p.old[7], 0x74, "je short");
        assert_eq!(p.new[7], 0x76, "jbe short");
        assert_eq!(&p.old[..7], &p.new[..7], "the compare is as it was");
        assert_eq!(p.old[8], p.new[8], "the same target");
        assert_eq!(p.old.iter().zip(p.new).filter(|(old, new)| old != new).count(), 1);
    }

    /// The slot ensure's prologue is whole instructions that fit a detour's
    /// displacement (5 to 19 bytes) and hold no RIP-relative operand, so the
    /// detour can move it to its copy (`palmline_loader::detour`).
    #[test]
    fn the_slot_ensure_prologue_fits_a_detour() {
        let f = range_allocator().slot_ensure;
        assert_eq!(f.entry.len(), 15);
        assert!((5..=19).contains(&f.entry.len()));
        assert!(f.rip_relative.is_empty());
    }

    /// The allocator's globals sit where the init reads and writes them: the
    /// capacity's dword, then the watermark and the two heads as u16s. The
    /// globals sit two bytes apart (`+0x14`/`+0x16` from the capacity's
    /// RVA); their VALUES are `capacity-2`/`capacity-1`, adjacent, which is
    /// what `jbe` relies on.
    #[test]
    fn the_allocator_geometry_is_the_one_the_init_sets() {
        let r = range_allocator();
        assert_eq!(r.watermark, r.capacity + 0x12);
        assert_eq!(r.head_a, r.capacity + 0x14);
        assert_eq!(r.head_b, r.capacity + 0x16);
        assert_eq!(r.head_b - r.head_a, 2);
    }
}

/// `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` as they were.
static BVH_ALLOC: AtomicUsize = AtomicUsize::new(0);

static BVH_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer's card address
/// (`palmline_gpu::bvh::structure_block`), or what the function as it was makes, a block of the
/// write-combined heap.
extern "system" fn bvh_alloc(size: u64) -> u64 {
    palmline_hle::bvh::structure_block(size, |size| {
        // SAFETY: the function as it was, which takes the size and returns the address.
        let original: extern "system" fn(u64) -> u64 =
            unsafe { std::mem::transmute(BVH_ALLOC.load(Ordering::Acquire)) };
        original(size)
    })
}

/// In place of `xmem_free_bvh(memory)`: the layer ends what it holds at the address
/// (`palmline_gpu::bvh::structure_freed`), then the function as it was gives the memory back
/// unless it was a buffer of the layer's. The function returns nothing (it ends in jumps to
/// the two frees, or returns what a test left in `rax`; the callers read in the database call
/// it for nothing back), so 0 stands for it when it does not run.
extern "system" fn bvh_freed(memory: u64) -> u64 {
    if !palmline_hle::bvh::structure_freed(memory) {
        return 0;
    }
    // SAFETY: the function as it was, which takes the address; its `rax` is passed back.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(BVH_FREE.load(Ordering::Acquire)) };
    original(memory)
}

/// Detours `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` in the image at `base`, both or
/// neither (both entries compared first), and gives `palmline_gpu::bvh` the structure arena's
/// global and the allocation-failure counts. True when both are in place: only then may the
/// builder's imports be hooked (`run.rs` `bvh_builder`), so that the title's structure memory
/// is the layer's buffers exactly when the layer builds the title's structures. Until the
/// imports are hooked the detours run the functions as they were. Call before the title runs.
pub fn bvh_memory(blake3_hex: &str, base: usize) -> bool {
    let hooks = palmline_game::hooks::hooks(blake3_hex);
    let (Some(alloc), Some(free), Some(arena)) =
        (hooks.and_then(|h| h.bvh_alloc), hooks.and_then(|h| h.bvh_free), hooks.and_then(|h| h.bvh_arena))
    else {
        tracing::warn!("hook: none for this build (xmem_alloc_wc_256_or_break, xmem_free_bvh, g_mem_bvh_arena_q)");
        return false;
    };
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = [("xmem_alloc_wc_256_or_break", alloc), ("xmem_free_bvh", free)]
        .into_iter()
        .find(|(_, f)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry);
    if let Some((name, f)) = differs {
        tracing::warn!("hook: {name} at title+{:#x} is not the code the table names", f.rva);
        return false;
    }
    palmline_hle::bvh::arena_at(base + arena, hooks.and_then(|h| h.bvh_alloc_fail).map(|rva| base + rva));
    let placed = [
        ("xmem_alloc_wc_256_or_break", alloc, bvh_alloc as *const () as usize, &BVH_ALLOC),
        ("xmem_free_bvh", free, bvh_freed as *const () as usize, &BVH_FREE),
    ];
    for (name, f, hook, original) in placed {
        // SAFETY: the table is for this exact image (its hash), mapped at `base`, its entry
        // compared above, and no title code runs yet. A detour placed before the other fails
        // runs the function as it was until the imports are hooked, which they then are not.
        match unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (host ray tracing)", f.rva),
            Err(e) => {
                tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
                return false;
            }
        }
    }
    true
}
