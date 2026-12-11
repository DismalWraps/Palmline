//! The guard on the title's 16-bit record sets: the oldest live records
//! killed before a push would overflow a set.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

#[cfg(test)]
use super::interface::RETAIL_BUILD;

const RECORD_SET_PUSH_BYTES: u32 = 0x30;

const RECORD_SET_NEAR: u32 = 0xFF00;

const RECORD_SET_KEEP: u32 = 0x8000;

const RECORD_SET_LOG_LIMIT: u64 = 16;

static RECORD_SET_KILL: AtomicUsize = AtomicUsize::new(0);

static RECORD_SET_COMPACT: AtomicUsize = AtomicUsize::new(0);

static RECORD_SET_INTERVENTIONS: AtomicU64 = AtomicU64::new(0);

static RECORD_SET_BROKEN_SETS: AtomicU64 = AtomicU64::new(0);

static RECORD_SET_AFTER_BAD: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static RECORD_SET_BUSY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

type RecordSetFn = unsafe extern "system" fn(u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct RecordSetHead {
    pub(super) base: u64,
    pub(super) count: u16,
    pub(super) used: u16,
    cap: u16,
    flags: u16,
}

fn record_set_head_from(b: &[u8; 0x30]) -> RecordSetHead {
    RecordSetHead {
        base: u64::from_le_bytes(b[8..16].try_into().unwrap_or([0; 8])),
        count: u16::from_le_bytes([b[0x24], b[0x25]]),
        used: u16::from_le_bytes([b[0x26], b[0x27]]),
        cap: u16::from_le_bytes([b[0x28], b[0x29]]),
        flags: u16::from_le_bytes([b[0x2A], b[0x2B]]),
    }
}

/// Walks the records of `h` from newest (`base + cap - used`) to oldest:
/// `(address, size, type)`; `None` if the header or chain is inconsistent.
fn walk_record_set(h: &RecordSetHead, rd: impl Fn(u64) -> [u8; 16]) -> Option<Vec<(u64, u8, u8)>> {
    if h.cap == 0
        || h.used > h.cap
        || h.base < (1 << 16)
        || h.base >= (1 << 47)
        || u32::from(h.count) * 0x10 > u32::from(h.used)
    {
        return None;
    }
    let end = h.base + u64::from(h.cap);
    let mut pos = end - u64::from(h.used);
    let mut recs = Vec::with_capacity(usize::from(h.count));
    for _ in 0..h.count {
        if pos + 0x10 > end {
            return None;
        }
        let r = rd(pos);
        let (size, ty) = (r[0xE], r[0xF]);
        if size < 0x10 || ty > 0x24 || pos + u64::from(size) > end {
            return None;
        }
        recs.push((pos, size, ty));
        pos += u64::from(size);
    }
    (pos == end).then_some(recs)
}

/// Chooses the oldest live records to kill so remaining live bytes are at most `keep`.
fn oldest_live_to_kill(recs: &[(u64, u8, u8)], keep: u32) -> (Vec<u64>, u32) {
    let mut live: u32 = recs.iter().filter(|r| r.2 != 0).map(|r| u32::from(r.1)).sum();
    let mut kill = Vec::new();
    for &(at, size, ty) in recs.iter().rev() {
        if live <= keep {
            break;
        }
        if ty != 0 {
            kill.push(at);
            live -= u32::from(size);
        }
    }
    (kill, live)
}

#[derive(Debug, PartialEq, Eq)]
enum RecordSetTrimPlan {
    Broken,
    DeadEnough,
    Kill(Vec<u64>),
}

fn plan_record_set_trim(h: &RecordSetHead, rd: impl Fn(u64) -> [u8; 16]) -> RecordSetTrimPlan {
    let Some(recs) = walk_record_set(h, rd) else {
        return RecordSetTrimPlan::Broken;
    };
    let live: u32 = recs.iter().filter(|r| r.2 != 0).map(|r| u32::from(r.1)).sum();
    if live + RECORD_SET_PUSH_BYTES <= RECORD_SET_NEAR {
        return RecordSetTrimPlan::DeadEnough;
    }
    RecordSetTrimPlan::Kill(oldest_live_to_kill(&recs, RECORD_SET_KEEP).0)
}

/// Compares every expected instruction sequence against the mapped image at `base`
/// (`image_size` bytes), returning descriptions of any out-of-bounds or mismatched sites.
///
/// # Safety
/// `base..base + image_size` must be readable mapped image memory.
unsafe fn verify_image_bytes(base: usize, image_size: usize, checks: &[(usize, &[u8], &str)]) -> Vec<String> {
    let mut mismatches = Vec::new();
    for &(rva, want, label) in checks {
        if rva.checked_add(want.len()).is_none_or(|end| end > image_size) {
            mismatches.push(format!("{rva:#x} ({label}): outside image ({image_size:#x} bytes)"));
            continue;
        }
        let Some(addr) = base.checked_add(rva) else {
            mismatches.push(format!("{rva:#x} ({label}): address overflow"));
            continue;
        };
        // SAFETY: bounds checked above against `image_size`; caller guarantees mapped image.
        let got = unsafe { std::slice::from_raw_parts(addr as *const u8, want.len()) };
        if got != want {
            mismatches.push(format!("{rva:#x} ({label}): got {got:02x?}, expected {want:02x?}"));
        }
    }
    mismatches
}

/// Cold path entered when a type-`0x1a` push would bring `used` within 48 bytes of 64 KiB.
///
/// # Safety
/// `c` must be a valid record-set header currently being pushed into on this thread.
#[cold]
#[inline(never)]
unsafe fn handle_near_record_set_overflow(c: u64) {
    let planned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: caller guarantees `c` is a valid record-set header on this thread.
        let before = record_set_head_from(&unsafe { std::ptr::read_volatile(c as *const [u8; 0x30]) });
        if u32::from(before.used) + RECORD_SET_PUSH_BYTES <= RECORD_SET_NEAR {
            return None;
        }
        // SAFETY: `walk_record_set` bounds every read inside `[before.base, before.base + before.cap)`.
        match plan_record_set_trim(&before, |at| unsafe { std::ptr::read_volatile(at as *const [u8; 16]) }) {
            RecordSetTrimPlan::Broken => {
                let n = RECORD_SET_BROKEN_SETS.fetch_add(1, Ordering::Relaxed) + 1;
                if n <= RECORD_SET_LOG_LIMIT {
                    tracing::warn!(
                        set = format_args!("{c:#x}"),
                        count = before.count,
                        used = format_args!("{:#x}", before.used),
                        cap = format_args!("{:#x}", before.cap),
                        flags = format_args!("{:#x}", before.flags),
                        "record-set guard: set near 16-bit limit has an inconsistent walk; skipping trim ({n})"
                    );
                }
                None
            }
            RecordSetTrimPlan::DeadEnough => None,
            RecordSetTrimPlan::Kill(kill) => (!kill.is_empty()).then_some((kill, before)),
        }
    }));

    let Some((kill, before)) = (match planned {
        Ok(plan) => plan,
        Err(_) => {
            tracing::error!(
                set = format_args!("{c:#x}"),
                "record-set guard: panic while inspecting set; skipping intervention"
            );
            return;
        }
    }) else {
        return;
    };

    let (kill_addr, compact_addr) = (
        RECORD_SET_KILL.load(Ordering::Acquire),
        RECORD_SET_COMPACT.load(Ordering::Acquire),
    );
    if kill_addr == 0 || compact_addr == 0 {
        return;
    }

    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            let _ = RECORD_SET_BUSY.try_with(|b| b.set(false));
        }
    }

    let _ = RECORD_SET_BUSY.try_with(|b| b.set(true));
    let busy = BusyGuard;

    // SAFETY: `kill_addr` and `compact_addr` were verified against the known image before installing.
    let (kill_fn, compact_fn) = unsafe {
        (
            std::mem::transmute::<usize, RecordSetFn>(kill_addr),
            std::mem::transmute::<usize, RecordSetFn>(compact_addr),
        )
    };
    // Call the title's own kill/compact helpers outside `catch_unwind` so no unwind crosses title frames.
    for &at in &kill {
        // SAFETY: `at` is a live record address inside this set validated by `walk_record_set`.
        unsafe { kill_fn(at) };
    }
    // SAFETY: `c` is the set being pushed on this thread.
    unsafe { compact_fn(c) };
    drop(busy);

    let verified = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `c` remains valid on this thread after compaction.
        let after = record_set_head_from(&unsafe { std::ptr::read_volatile(c as *const [u8; 0x30]) });
        // SAFETY: `walk_record_set` bounds every read inside `[after.base, after.base + after.cap)`.
        let ok = walk_record_set(&after, |at| unsafe { std::ptr::read_volatile(at as *const [u8; 16]) }).is_some()
            && u32::from(after.used) + RECORD_SET_PUSH_BYTES <= RECORD_SET_NEAR;
        if !ok {
            RECORD_SET_AFTER_BAD.fetch_add(1, Ordering::Relaxed);
        }
        let n = RECORD_SET_INTERVENTIONS.fetch_add(1, Ordering::Relaxed) + 1;
        if n <= RECORD_SET_LOG_LIMIT || n.is_power_of_two() || !ok {
            tracing::warn!(
                set = format_args!("{c:#x}"),
                dropped = kill.len(),
                before_count = before.count,
                before_used = format_args!("{:#x}", before.used),
                before_cap = format_args!("{:#x}", before.cap),
                before_flags = format_args!("{:#x}", before.flags),
                after_count = after.count,
                after_used = format_args!("{:#x}", after.used),
                after_cap = format_args!("{:#x}", after.cap),
                ok,
                interventions = n,
                "record-set guard: trimmed oldest type-0x1a records before 16-bit capacity wrap"
            );
        }
    }));
    if verified.is_err() {
        tracing::error!(
            set = format_args!("{c:#x}"),
            "record-set guard: panic while verifying set after compact"
        );
    }
}

/// Entry hook on the title's type-`0x1a` record pusher (`rcx` = record set).
unsafe extern "C" fn record_set_pusher_entry(regs: *mut palmline_loader::callhook::Regs) {
    if RECORD_SET_BUSY.try_with(std::cell::Cell::get).unwrap_or(true) {
        return;
    }
    // SAFETY: `palmline_loader::callhook` passes a valid pointer to the saved registers.
    let c = unsafe { (*regs).rcx };
    if c == 0 || c & 7 != 0 || c >= 1 << 47 {
        return;
    }
    // SAFETY: `c` is an aligned non-null user-mode record-set pointer (`used` is u16 at +0x26).
    let used = unsafe { ((c + 0x26) as *const u16).read_volatile() };
    if u32::from(used) + RECORD_SET_PUSH_BYTES <= RECORD_SET_NEAR {
        return;
    }
    // SAFETY: `c` is the set being pushed on the current thread and is approaching the 16-bit limit.
    unsafe { handle_near_record_set_overflow(c) };
}

/// Installs the 16-bit record-set overflow guard for known builds
/// (`palmline_game::hooks::RecordSetGuard`).
///
/// The title's `reserve/grow` computes the new capacity in 32 bits but
/// truncates it into a 16-bit `cap` field (`+0x4DA2EB0`), so once live
/// records pass `0xFFE0` bytes the capacity wraps and pushes corrupt memory
/// below the buffer. Type-`0x1a` records are never deduplicated by compaction,
/// so long sessions accumulate them until wrap. After verifying all relied-on
/// instruction sites against `base..base + image_size`, this places an entry
/// hook on the type-`0x1a` pusher that drops the oldest live records and
/// compacts the set whenever a push would cross `0xFF00` live bytes.
///
/// ZerefDragnee1l, larpcity/larp 7141785 (GPL-3.0); ported from GIMZZY larp V4 (`recguard.rs`,
/// GPL-3.0-or-later). Call before the title runs.
pub fn record_set_guard(blake3_hex: &str, base: usize, image_size: usize) {
    if std::env::var("PALMLINE_RECORD_SET_GUARD").is_ok_and(|v| v.trim() == "0") {
        tracing::info!("record-set guard: not placed (PALMLINE_RECORD_SET_GUARD=0)");
        return;
    }
    const WITHOUT: &str = "long-session type-0x1a record-set 16-bit capacity wrap is not guarded";
    let Some(r) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.record_set_guard.as_ref()) else {
        tracing::warn!("hook: none for this build (record-set guard): {WITHOUT}");
        return;
    };
    // SAFETY: `base` is the mapped title image of `image_size` bytes from `LoadedImage`.
    let mismatches = unsafe { verify_image_bytes(base, image_size, r.checks) };
    if !mismatches.is_empty() {
        tracing::warn!(
            mismatches = %mismatches.join("; "),
            "hook: record-set guard byte checks failed; nothing placed ({WITHOUT})"
        );
        return;
    }
    RECORD_SET_KILL.store(base + r.kill, Ordering::Release);
    RECORD_SET_COMPACT.store(base + r.compact, Ordering::Release);
    let f = &r.pusher;
    // SAFETY: `base` is the verified mapped image matching `blake3_hex`, all relied-on
    // instruction sites matched above, `f.entry` is whole position-independent instructions
    // (9 bytes), and no title thread runs yet.
    match unsafe { palmline_loader::callhook::hook_entry(base + f.rva, f.entry, record_set_pusher_entry) } {
        Ok(()) => tracing::info!(
            site = format_args!("{:#x}", f.rva),
            checks = r.checks.len(),
            kill = format_args!("{:#x}", r.kill),
            compact = format_args!("{:#x}", r.compact),
            "hook: type-0x1a record-set 16-bit overflow guard placed"
        ),
        Err(e) => tracing::warn!(
            "hook: type-0x1a record-set guard at title+{:#x} not placed: {e}; {WITHOUT}",
            f.rva
        ),
    }
}

#[cfg(test)]
mod record_set_guard_tests {
    use super::{
        RECORD_SET_KEEP, RECORD_SET_PUSH_BYTES, RETAIL_BUILD, RecordSetHead, RecordSetTrimPlan,
        oldest_live_to_kill, plan_record_set_trim, record_set_head_from, verify_image_bytes,
        walk_record_set,
    };

    fn record_set_guard() -> palmline_game::hooks::RecordSetGuard {
        palmline_game::hooks::hooks(RETAIL_BUILD)
            .and_then(|h| h.record_set_guard)
            .expect("the build's entry")
    }

    fn build_set(specs: &[(u8, u8)], cap: u16) -> (Vec<u8>, RecordSetHead) {
        let mut buf = vec![0u8; usize::from(cap)];
        let used: usize = specs.iter().map(|&(sz, _)| usize::from(sz)).sum();
        let start = usize::from(cap) - used;
        let mut pos = start;
        for &(sz, ty) in specs {
            buf[pos + 0xE] = sz;
            buf[pos + 0xF] = ty;
            pos += usize::from(sz);
        }
        let base = 0x10_0000u64;
        let head = RecordSetHead {
            base,
            count: specs.len() as u16,
            used: used as u16,
            cap,
            flags: 0x5000,
        };
        (buf, head)
    }

    fn reader(buf: &[u8], base: u64) -> impl Fn(u64) -> [u8; 16] + '_ {
        move |at| {
            let offset = (at - base) as usize;
            buf[offset..offset + 16].try_into().unwrap()
        }
    }

    #[test]
    fn retail_table_is_consistent() {
        let r = record_set_guard();
        assert_eq!(r.pusher.entry.len(), 9);
        assert!(r.pusher.rip_relative.is_empty());
        assert_eq!(r.checks.len(), 7);
        assert_eq!(r.checks[0].0, r.pusher.rva);
        assert!(r.checks[0].1.starts_with(r.pusher.entry));
        assert!(r.checks.iter().any(|&(rva, _, _)| rva == r.kill));
        assert!(r.checks.iter().any(|&(rva, _, _)| rva == r.compact));
    }

    #[test]
    fn head_from_decodes_layout_offsets() {
        let mut raw = [0u8; 0x30];
        raw[8..16].copy_from_slice(&0x1234_5678_9ABCu64.to_le_bytes());
        raw[0x24..0x26].copy_from_slice(&0x0554u16.to_le_bytes());
        raw[0x26..0x28].copy_from_slice(&0xFFD0u16.to_le_bytes());
        raw[0x28..0x2A].copy_from_slice(&0xFFE0u16.to_le_bytes());
        raw[0x2A..0x2C].copy_from_slice(&0x5000u16.to_le_bytes());
        assert_eq!(
            record_set_head_from(&raw),
            RecordSetHead {
                base: 0x1234_5678_9ABC,
                count: 0x0554,
                used: 0xFFD0,
                cap: 0xFFE0,
                flags: 0x5000,
            }
        );
    }

    #[test]
    fn walk_and_trim_drops_oldest_live_records_at_brink() {
        let specs = vec![(0x30u8, 0x1Au8); 1364];
        let (buf, head) = build_set(&specs, 0xFFE0);
        let recs = walk_record_set(&head, reader(&buf, head.base)).unwrap();
        assert_eq!(recs.len(), 1364);
        let RecordSetTrimPlan::Kill(kill) = plan_record_set_trim(&head, reader(&buf, head.base)) else {
            panic!("expected trim plan at brink");
        };
        let remaining_live = u32::from(head.used) - (kill.len() as u32) * RECORD_SET_PUSH_BYTES;
        assert!(remaining_live <= RECORD_SET_KEEP);
        assert!(remaining_live + RECORD_SET_PUSH_BYTES > RECORD_SET_KEEP);
        assert_eq!(kill[0], recs.last().unwrap().0);
        assert_eq!(kill.len() + (remaining_live / RECORD_SET_PUSH_BYTES) as usize, 1364);
        // Oldest records are removed first, leaving newest entries untouched.
        assert!(kill.windows(2).all(|w| w[0] > w[1]));
        assert!(!kill.contains(&recs[0].0));
    }

    #[test]
    fn dead_records_prevent_unnecessary_trim_and_are_skipped() {
        // Enough dead records so live bytes + 0x30 stay <= 0xFF00 -> no trim needed.
        let mut mostly_dead = vec![(0x30u8, 0x00u8); 100];
        mostly_dead.extend(std::iter::repeat_n((0x30u8, 0x1Au8), 1264));
        let (buf, head) = build_set(&mostly_dead, 0xFFE0);
        assert_eq!(
            plan_record_set_trim(&head, reader(&buf, head.base)),
            RecordSetTrimPlan::DeadEnough
        );

        // Mixed live/dead still over 0xFF00 live bytes: dead records are never killed.
        let mut mixed = vec![(0x30u8, 0x1Au8); 1362];
        mixed.push((0x30u8, 0x00u8));
        mixed.push((0x30u8, 0x00u8));
        let (buf, head) = build_set(&mixed, 0xFFE0);
        let recs = walk_record_set(&head, reader(&buf, head.base)).unwrap();
        let (kill, remaining) = oldest_live_to_kill(&recs, RECORD_SET_KEEP);
        assert!(remaining <= RECORD_SET_KEEP);
        let dead_oldest = recs[1363].0;
        let dead_second_oldest = recs[1362].0;
        assert!(!kill.contains(&dead_oldest));
        assert!(!kill.contains(&dead_second_oldest));
        assert_eq!(kill[0], recs[1361].0);
    }

    #[test]
    fn malformed_sets_are_rejected() {
        let specs = vec![(0x30u8, 0x1Au8); 10];
        let (buf, head) = build_set(&specs, 0x200);
        assert!(walk_record_set(&head, reader(&buf, head.base)).is_some());

        let mut bad = head;
        bad.cap = 0;
        assert!(walk_record_set(&bad, reader(&buf, bad.base)).is_none());

        bad = head;
        bad.used = bad.cap + 1;
        assert!(walk_record_set(&bad, reader(&buf, bad.base)).is_none());

        bad = head;
        bad.base = 0x1000;
        assert!(walk_record_set(&bad, reader(&buf, bad.base)).is_none());

        bad = head;
        bad.base = 1u64 << 47;
        assert!(walk_record_set(&bad, reader(&buf, bad.base)).is_none());

        bad = head;
        bad.count = 0x30;
        assert!(walk_record_set(&bad, reader(&buf, bad.base)).is_none());

        bad = head;
        bad.count = 9;
        assert!(walk_record_set(&bad, reader(&buf, bad.base)).is_none());

        let mut bad_size = buf.clone();
        let start = usize::from(head.cap) - usize::from(head.used);
        bad_size[start + 0x30 + 0xE] = 0x08;
        assert!(walk_record_set(&head, reader(&bad_size, head.base)).is_none());

        let mut bad_ty = buf.clone();
        bad_ty[start + 0x30 + 0xF] = 0x25;
        assert!(walk_record_set(&head, reader(&bad_ty, head.base)).is_none());

        let mut overrun = buf;
        overrun[start + 9 * 0x30 + 0xE] = 0x40;
        assert!(walk_record_set(&head, reader(&overrun, head.base)).is_none());
    }

    #[test]
    fn verify_image_bytes_checks_bounds_and_content() {
        let image = [0x41u8, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28];
        let base = image.as_ptr() as usize;

        // SAFETY: `base..base + image.len()` is our local slice above.
        let ok = unsafe {
            verify_image_bytes(
                base,
                image.len(),
                &[(0, &image[..4], "head"), (4, &image[4..], "tail")],
            )
        };
        assert!(ok.is_empty(), "{ok:?}");

        // SAFETY: `verify_image_bytes` rejects out-of-bounds and overflow RVAs before reading.
        let errs = unsafe {
            verify_image_bytes(
                base,
                image.len(),
                &[
                    (7, &[0xEC, 0x28, 0x00], "oob"),
                    (usize::MAX, &[0x00], "overflow"),
                    (1, &[0x90, 0x56], "mismatch"),
                ],
            )
        };
        assert_eq!(errs.len(), 3);
        assert!(errs[0].contains("outside image"));
        assert!(errs[1].contains("outside image"));
        assert!(errs[2].contains("got [56, 56]"));
    }
}
