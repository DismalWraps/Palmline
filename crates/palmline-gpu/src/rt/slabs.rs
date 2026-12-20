//! Prebuilt structures: ranges of buffers several share ([`Slab`]), each
//! free again when its last holder lets it go ([`Lease`]).

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::*;

use super::{C, C_SLABS_MADE, C_SLABS_RELEASED};
use super::blocks::structure_buffer;
use super::pool::Runs;

// ---- the prebuilt structures' buffers ----

/// The size of a shared [`Slab`] on a card of 10 GiB or more. Structures are ranges of it on 256
/// bytes, so a structure costs its own bytes and not the 64 KiB a buffer of its own is placed
/// on; one slab is one piece of a heap of `crate::heaps` (made and released without the kernel's
/// allocation). Not measured: the sizes of the prebuilt structures alive (the report gives their
/// bytes against the slabs').
const SLAB: u64 = 4 << 20;

/// The size of a shared slab on a small card (`crate::cardmem::small_card_of`): a slab that a
/// few live ranges keep holds 2 MiB less of a card that has little.
const SMALL_CARD_SLAB: u64 = 2 << 20;

/// `PALMLINE_RT_SLAB_MB`: 1, 2 or 4 (MiB) sets the size of a new shared slab; unset or another
/// value, the size follows the card ([`slab_size_for`]). Read once.
fn slab_size_set() -> Option<u64> {
    static SET: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *SET.get_or_init(|| {
        let set = parse_slab_mb(std::env::var("PALMLINE_RT_SLAB_MB").ok().as_deref());
        if let Some(size) = set {
            tracing::info!(mb = size >> 20, "host ray tracing: prebuilt structures' shared buffers of a set size (PALMLINE_RT_SLAB_MB)");
        }
        set
    })
}

fn parse_slab_mb(value: Option<&str>) -> Option<u64> {
    match value.map(str::trim) {
        Some(mb @ ("1" | "2" | "4")) => mb.parse::<u64>().ok().map(|mb| mb << 20),
        _ => None,
    }
}

/// The size of a new shared slab: [`slab_size_set`], else [`SMALL_CARD_SLAB`] on a small card,
/// else [`SLAB`].
fn slab_size() -> u64 {
    slab_size_for(slab_size_set(), crate::cardmem::small_card_seen())
}

/// [`slab_size`] for the size `set`, on a small card or not (`small`: the last look at the card;
/// before one a slab is [`SLAB`], and one made then stays so until its last range goes).
fn slab_size_for(set: Option<u64>, small: bool) -> u64 {
    set.unwrap_or(if small { SMALL_CARD_SLAB } else { SLAB })
}

/// A structure of `size` bytes, with shared slabs of `regular` bytes: its range's bytes, the
/// bytes of a slab made for it, and whether that slab is its own. One over half a slab has a
/// slab of its own, of its size: it would leave the rest of it to smaller ones only (as
/// `crate::pieces` gives a piece over half a large buffer a buffer of its own).
fn slab_layout(size: u64, regular: u64) -> (u64, u64, bool) {
    let len = size.max(1).next_multiple_of(256);
    let own = len > regular / 2;
    (len, if own { len } else { regular }, own)
}

/// A buffer of the layer's in the structures' state that prebuilt structures lie in, several to
/// it, each in a range on 256 bytes (D3D12's alignment of a structure's address) ([`Lease`]).
pub(super) struct Slab {
    pub(super) resource: ID3D12Resource,
    pub(super) gpu: u64,
    pub(super) len: u64,
    pub(super) free: Runs,
    /// Bytes leased.
    pub(super) used: u64,
    /// The slab of one structure ([`slab_layout`]): no other range is looked for in it.
    pub(super) own: bool,
}

/// The slabs by the order they were made in, which is the order a range is looked for in: the
/// oldest fill first, and the newest are the first to empty and go.
pub(super) struct Slabs {
    pub(super) by_id: BTreeMap<u64, Slab>,
    next: u64,
    /// Leases alive and their bytes, for the report.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    leases: u64,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    leased: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Slabs {}

static SLABS: Mutex<Slabs> = Mutex::new(Slabs { by_id: BTreeMap::new(), next: 0, leases: 0, leased: 0 });

pub(super) fn slabs() -> std::sync::MutexGuard<'static, Slabs> {
    SLABS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A structure's range of a [`Slab`]: its bytes are free again when its last holder drops it.
/// The holders are the structure and every top level built while the structure was alive
/// ([`Holds`]), with the lists that built or bound such a top level until their reset. So a
/// range is another structure's only once no top level that could name the first stands or is
/// in a list not yet run: when the title takes a resource's memory back relative to the last
/// top level that named its structure was not read in the title, so the layer does not rest on
/// it (the positions' copies are held the same way, [`Range`]).
///
/// A slab whose last range is given back leaves [`SLABS`] and its buffer is let go once the
/// submissions in flight have run (`crate::host::retire`).
pub(super) struct Lease {
    slab: u64,
    pub(super) at: u64,
    pub(super) len: u64,
    pub(super) resource: ID3D12Resource,
    /// The range's card address.
    pub(super) gpu: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Lease {}

impl Lease {
    /// A range for a structure of `size` bytes: in the first shared slab with room, else in a
    /// new one of [`slab_size`]; over half of that, a slab of its own. `None` when no buffer
    /// could be made (counted).
    pub(super) fn take(size: u64) -> Option<Lease> {
        let (len, whole, own) = slab_layout(size, slab_size());
        let mut s = slabs();
        let found = if own {
            None
        } else {
            // (shared slabs of either size: one made before the first look at the card, or
            // before `PALMLINE_RT_SLAB_MB` was read, is filled as the others)
            s.by_id.iter_mut().filter(|(_, b)| !b.own).find_map(|(&id, b)| b.free.take(len).map(|at| (id, at)))
        };
        let (id, at) = match found {
            Some(f) => f,
            None => {
                let (resource, _) = structure_buffer(whole, "ray tracing prebuilt structures", false)?;
                crate::host::name(&resource, || "host ray tracing: prebuilt structures".into());
                // SAFETY: a live buffer.
                let gpu = unsafe { resource.GetGPUVirtualAddress() };
                let mut free = Runs::new(whole);
                let at = free.take(len)?;
                let id = s.next;
                s.next += 1;
                s.by_id.insert(id, Slab { resource, gpu, len: whole, free, used: 0, own });
                C[C_SLABS_MADE].fetch_add(1, Ordering::Relaxed);
                (id, at)
            }
        };
        let b = s.by_id.get_mut(&id)?;
        b.used += len;
        let (resource, gpu) = (b.resource.clone(), b.gpu + at);
        s.leases += 1;
        s.leased += len;
        Some(Lease { slab: id, at, len, resource, gpu })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let emptied = {
            let mut s = slabs();
            s.leases -= 1;
            s.leased -= self.len;
            match s.by_id.get_mut(&self.slab) {
                Some(b) => {
                    b.free.give(self.at, self.len);
                    b.used -= self.len;
                    if b.used == 0 { s.by_id.remove(&self.slab) } else { None }
                }
                None => None,
            }
        };
        if let Some(b) = emptied {
            C[C_SLABS_RELEASED].fetch_add(1, Ordering::Relaxed);
            crate::host::retire(b.resource);
        }
    }
}

/// The slabs now: (leases, their bytes, slabs, their bytes, slabs of one structure each).
#[cfg(feature = "diagnostics")]
pub(super) fn slab_counts() -> (u64, u64, usize, u64, usize) {
    let s = slabs();
    let own = s.by_id.values().filter(|b| b.own).count();
    (s.leases, s.leased, s.by_id.len(), s.by_id.values().map(|b| b.len).sum(), own)
}

/// The size of a new shared slab now, for the report.
#[cfg(feature = "diagnostics")]
pub(super) fn slab_size_now() -> u64 {
    slab_size()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_card_has_2_mib_slabs_and_a_set_size_wins() {
        assert_eq!(slab_size_for(None, false), 4 << 20);
        assert_eq!(slab_size_for(None, true), 2 << 20);
        for (value, mb) in [("1", 1), (" 2 ", 2), ("4", 4)] {
            let set = parse_slab_mb(Some(value));
            assert_eq!(set, Some(mb << 20), "{value}");
            assert_eq!(slab_size_for(set, true), mb << 20);
            assert_eq!(slab_size_for(set, false), mb << 20);
        }
        for value in [None, Some(""), Some("0"), Some("3"), Some("8"), Some("2MB"), Some("-1")] {
            assert_eq!(parse_slab_mb(value), None, "{value:?}");
        }
        // Two small card slabs are one large card slab.
        assert_eq!(2 * SMALL_CARD_SLAB, SLAB);
    }

    #[test]
    fn a_structure_over_half_a_slab_has_its_own() {
        for regular in [1 << 20, SMALL_CARD_SLAB, SLAB] {
            let half = regular / 2;
            assert_eq!(slab_layout(0, regular), (256, regular, false));
            assert_eq!(slab_layout(1, regular), (256, regular, false));
            assert_eq!(slab_layout(half, regular), (half, regular, false));
            assert_eq!(slab_layout(half + 1, regular), (half + 256, half + 256, true));
            assert_eq!(slab_layout(regular + 1, regular), (regular + 256, regular + 256, true));
        }
        // A structure of 1.5 MiB shares a large card's slab but has its own on a small card.
        assert!(!slab_layout(3 << 19, SLAB).2);
        assert!(slab_layout(3 << 19, SMALL_CARD_SLAB).2);
    }
}
