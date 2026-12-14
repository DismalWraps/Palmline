//! The merge of what the card wrote into title memory: the runs of bytes
//! that changed, stored without touching the bytes between them.

use std::sync::atomic::{AtomicU64, Ordering};

/// The merge of what the card wrote in a stretch of a copy. `now` is what
/// the card's memory holds there, read once; `was` is the copy's reference
/// for the stretch (its snapshot, or the CPU's side of a copy in the card's
/// memory): what the card's memory held when it was last looked at;
/// `title` is title memory as just read. Every byte the card changed
/// (`now` differs from `was`) goes into `title`; every other byte of
/// `title` keeps what was read, so a byte the title wrote and the card did
/// not keeps the title's value. The runs of changed bytes that title memory
/// did not already hold are added to `runs`, as (offset in the stretch plus
/// `at`, bytes): those, and only those, are stored into title memory
/// ([`store_runs`]). A byte between them is not stored, not even with the
/// value just read: a title thread may write it between the read and the
/// store, and nothing excludes it (title writes to write-watched memory
/// fault nowhere), so the store would undo the title's write.
///
/// Nothing is stored into `now`'s source here, and the relay's callers
/// store nothing there: the card may be writing it for a later flight at
/// this moment, and a store there, even of the value just read, could undo
/// that write. Each caller sets the reference itself. (The merge of a
/// waited-for submission stores the merged stretch back into the copy.)
pub(super) fn merge_piece(now: &[u8], was: &[u8], title: &mut [u8], at: usize, runs: &mut Vec<(usize, usize)>) {
    for (a, n) in changed_runs(now, was) {
        let (card, title) = (&now[a..a + n], &mut title[a..a + n]);
        if title != card {
            title.copy_from_slice(card);
            runs.push((at + a, n));
        }
    }
}

/// Stores the runs of a merge ([`merge_piece`]) into title memory: `runs`
/// are (offset, bytes) in `bytes`, whose offset 0 is title address `start`,
/// in order. One [`crate::watch::our_write`] over the runs' cover, from the
/// first run's first byte to the last run's last: the notices of a layer
/// write (final ranges, buffer objects, the title's textures, the fed heap)
/// and the opening of the guarded blocks are made once for the cover, under
/// one hold of the guards' lock, and the runs are written one by one
/// inside it. The notices over the cover are more than was stored, never
/// less: each only makes its consumer take title memory again. The bytes
/// between runs are not written, so the kernel's write watch marks only
/// the pages of runs; a title write between them marks its own.
///
/// What it costs: one kernel write (`crate::host::write_mapped`) per run,
/// all of them inside the one hold of the guards' lock, which a title
/// write to a guarded block anywhere waits for. A stretch of values the
/// card changed in some bytes and not others (floats whose high byte
/// stays) is a run every few bytes ([`STORED`] counts them). The bytes
/// stored; the runs not wholly stored (title memory not writable there,
/// `crate::host::write_mapped`) are added to `failed`, in order.
pub(super) fn store_runs(start: usize, bytes: &[u8], runs: &[(usize, usize)], failed: &mut Vec<(usize, usize)>) -> usize {
    let (Some(&(first, _)), Some(&(last, n))) = (runs.first(), runs.last()) else {
        return 0;
    };
    let mut stored = 0;
    crate::watch::our_write(start + first, last + n - first, || {
        for &(a, n) in runs {
            if crate::host::write_mapped((start + a) as *mut u8, bytes[a..a + n].as_ptr(), n) {
                stored += n;
            } else {
                failed.push((a, n));
            }
        }
    });
    #[cfg(feature = "diagnostics")]
    for (count, v) in STORED.iter().zip([1, runs.len(), last + n - first, stored]) {
        count.fetch_add(v as u64, Ordering::Relaxed);
    }
    stored
}

/// A relay's reference (`held`, the stretch of the copy's reference that
/// starts at offset `from` of the merged stretch) takes what the card wrote
/// (`now`), except where a run of the merge could not be stored (`failed`,
/// offsets in the merged stretch, in order): there it keeps what it held,
/// so the card's bytes still differ from it and the next merge that looks
/// at the piece (a later flight's relay while a flight declares the range,
/// or a card copy's landing) stores them again. Once the range is done
/// with, a PC copy's snapshot goes, and bytes still not stored are lost.
///
/// The cost where title memory stays unwritable (decommitted under us):
/// every later relay of the range stores those runs again, each through
/// the store's 64 KiB and then 4 KiB pieces, for as long as the range is
/// relayed. The refusal is logged for its first few occurrences and
/// counted after (`race`).
pub(crate) fn take_stored(held: &mut [u8], now: &[u8], from: usize, failed: &[(usize, usize)]) {
    let end = from + held.len();
    let mut at = from;
    for &(a, n) in failed {
        let (a, b) = (a.max(from), (a + n).min(end));
        if a >= b {
            continue;
        }
        if at < a {
            held[at - from..a - from].copy_from_slice(&now[at - from..a - from]);
        }
        at = at.max(b);
    }
    if at < end {
        held[at - from..].copy_from_slice(&now[at - from..]);
    }
}

/// Diagnostics, since the last frame-rate line, of [`store_runs`]: stores,
/// their runs, the bytes from each store's first run to its last, and the
/// bytes stored ([`back_line`] says them).
#[cfg(feature = "diagnostics")]
pub(super) static STORED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// `[from, to)` without the ranges of `skip`, in order.
pub(crate) fn outside(from: usize, to: usize, mut skip: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    skip.sort_unstable();
    outside_sorted(from, to, &skip)
}

/// [`outside`] of `skip` sorted already: one sort for many ranges cut by
/// the same `skip` ([`Shadow::take_exact`](super::Shadow::take_exact)).
/// The ranges of `skip` may overlap.
pub(super) fn outside_sorted(from: usize, to: usize, skip: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = from;
    for &(a, b) in skip {
        if b <= at {
            continue;
        }
        if a >= to {
            break;
        }
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < to {
        out.push((at, to));
    }
    out
}

// Fixed-size equality compiles to two SIMD comparisons on Windows x64.
// Only the first or last unequal chunk needs a byte-wise search.
const DIFF_CHUNK: usize = 32;

/// Where `a` and `b` first differ within their common length.
pub(super) fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    let (offset, a, b) = match a_chunks.iter().zip(b_chunks).position(|(x, y)| x != y) {
        Some(i) => (i * DIFF_CHUNK, &a_chunks[i][..], &b_chunks[i][..]),
        None => (len - a_tail.len(), a_tail, b_tail),
    };
    a.iter().zip(b).position(|(x, y)| x != y).map(|i| offset + i)
}

/// Where `a` and `b` last differ within their common length.
pub(super) fn last_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a_chunks, a_tail) = a[..len].as_chunks::<DIFF_CHUNK>();
    let (b_chunks, b_tail) = b[..len].as_chunks::<DIFF_CHUNK>();
    if let Some(i) = a_tail.iter().zip(b_tail).rposition(|(x, y)| x != y) {
        return Some(len - a_tail.len() + i);
    }
    let chunk = a_chunks.iter().zip(b_chunks).rposition(|(x, y)| x != y)?;
    a_chunks[chunk]
        .iter()
        .zip(&b_chunks[chunk])
        .rposition(|(x, y)| x != y)
        .map(|i| chunk * DIFF_CHUNK + i)
}

/// Since the last frame-rate line, of [`Shadow::merge_under_writes`]: pages
/// compared, changed runs put in, and their bytes.
pub(super) static MERGED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// [`MERGED`], taken.
pub(crate) fn merged_stats() -> [u64; 3] {
    [0, 1, 2].map(|i| MERGED[i].swap(0, Ordering::Relaxed))
}

/// The runs of bytes where `now` differs from `was` (of one length), as
/// (offset, bytes) in order: every differing byte is in a run and no equal
/// byte is.
fn changed_runs_scalar(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    let n = now.len().min(was.len());
    let mut runs = Vec::new();
    let mut i = 0;
    while i < n {
        // Equal bytes, eight at a time while they last.
        while i + 8 <= n && now[i..i + 8] == was[i..i + 8] {
            i += 8;
        }
        while i < n && now[i] == was[i] {
            i += 1;
        }
        if i >= n {
            break;
        }
        let first = i;
        while i < n && now[i] != was[i] {
            i += 1;
        }
        runs.push((first, i - first));
    }
    runs
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn changed_runs_avx2(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    use std::arch::x86_64::{__m256i, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8};

    let n = now.len().min(was.len());
    let now_ptr = now.as_ptr();
    let was_ptr = was.as_ptr();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < n {
        // Skip equal bytes 32 at a time using AVX2 unaligned loads.
        while i + 32 <= n {
            // SAFETY: i + 32 <= n <= now.len(), was.len(), and _mm256_loadu_si256
            // permits arbitrary byte alignment.
            let eq = unsafe {
                let a = _mm256_loadu_si256(now_ptr.add(i) as *const __m256i);
                let b = _mm256_loadu_si256(was_ptr.add(i) as *const __m256i);
                _mm256_movemask_epi8(_mm256_cmpeq_epi8(a, b)) as u32
            };
            if eq == u32::MAX {
                i += 32;
            } else {
                i += (!eq).trailing_zeros() as usize;
                break;
            }
        }
        while i + 8 <= n && now[i..i + 8] == was[i..i + 8] {
            i += 8;
        }
        while i < n && now[i] == was[i] {
            i += 1;
        }
        if i >= n {
            break;
        }
        let first = i;
        // Skip differing bytes 32 at a time using AVX2 unaligned loads.
        while i + 32 <= n {
            // SAFETY: i + 32 <= n <= now.len(), was.len().
            let eq = unsafe {
                let a = _mm256_loadu_si256(now_ptr.add(i) as *const __m256i);
                let b = _mm256_loadu_si256(was_ptr.add(i) as *const __m256i);
                _mm256_movemask_epi8(_mm256_cmpeq_epi8(a, b)) as u32
            };
            if eq == 0 {
                i += 32;
            } else {
                i += eq.trailing_zeros() as usize;
                break;
            }
        }
        while i < n && now[i] != was[i] {
            i += 1;
        }
        runs.push((first, i - first));
    }
    runs
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn changed_runs_sse2(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    use std::arch::x86_64::{__m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8};

    let n = now.len().min(was.len());
    let now_ptr = now.as_ptr();
    let was_ptr = was.as_ptr();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < n {
        // Skip equal bytes 16 at a time using SSE2 unaligned loads.
        while i + 16 <= n {
            // SAFETY: i + 16 <= n <= now.len(), was.len(), and _mm_loadu_si128
            // permits arbitrary byte alignment.
            let eq = unsafe {
                let a = _mm_loadu_si128(now_ptr.add(i) as *const __m128i);
                let b = _mm_loadu_si128(was_ptr.add(i) as *const __m128i);
                _mm_movemask_epi8(_mm_cmpeq_epi8(a, b)) as u16
            };
            if eq == u16::MAX {
                i += 16;
            } else {
                i += (!eq).trailing_zeros() as usize;
                break;
            }
        }
        while i + 8 <= n && now[i..i + 8] == was[i..i + 8] {
            i += 8;
        }
        while i < n && now[i] == was[i] {
            i += 1;
        }
        if i >= n {
            break;
        }
        let first = i;
        // Skip differing bytes 16 at a time using SSE2 unaligned loads.
        while i + 16 <= n {
            // SAFETY: i + 16 <= n <= now.len(), was.len().
            let eq = unsafe {
                let a = _mm_loadu_si128(now_ptr.add(i) as *const __m128i);
                let b = _mm_loadu_si128(was_ptr.add(i) as *const __m128i);
                _mm_movemask_epi8(_mm_cmpeq_epi8(a, b)) as u16
            };
            if eq == 0 {
                i += 16;
            } else {
                i += eq.trailing_zeros() as usize;
                break;
            }
        }
        while i < n && now[i] != was[i] {
            i += 1;
        }
        runs.push((first, i - first));
    }
    runs
}
pub(super) fn changed_runs(now: &[u8], was: &[u8]) -> Vec<(usize, usize)> {
    #[cfg(target_arch = "x86_64")]
    {
        let n = now.len().min(was.len());
        if n >= 32 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: runtime AVX2 feature check succeeded above.
            return unsafe { changed_runs_avx2(now, was) };
        }
        if n >= 16 {
            // SAFETY: SSE2 is guaranteed on x86_64.
            return unsafe { changed_runs_sse2(now, was) };
        }
    }
    changed_runs_scalar(now, was)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The walk of the sorted ranges gives what the old `outside` gave:
    /// the same walk after its own sort, here with overlapping, touching,
    /// nested and outlying ranges.
    #[test]
    fn outside_sorted_matches_outside_on_overlapping_ranges() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as usize
        };
        for _ in 0..2000 {
            let skip: Vec<(usize, usize)> = (0..next(8))
                .map(|_| {
                    let a = next(300);
                    (a, a + next(80))
                })
                .collect();
            let mut sorted = skip.clone();
            sorted.sort_unstable();
            let from = next(300);
            let to = from + next(200);
            let got = outside_sorted(from, to, &sorted);
            assert_eq!(got, outside(from, to, skip.clone()), "{from}..{to} {skip:?}");
            // In order, inside `[from, to)`, and meeting no range of `skip`.
            assert!(got.windows(2).all(|w| w[0].1 <= w[1].0));
            for &(a, b) in &got {
                assert!(from <= a && a < b && b <= to);
                assert!(skip.iter().all(|&(s, e)| e <= a || s >= b || s == e));
            }
        }
        assert_eq!(outside_sorted(10, 50, &[(0, 5), (15, 20), (18, 30), (40, 45)]), [(10, 15), (30, 40), (45, 50)]);
        assert_eq!(outside_sorted(10, 50, &[]), [(10, 50)]);
        assert_eq!(outside_sorted(10, 50, &[(0, 60)]), []);
    }

    #[test]
    fn changed_runs_matches_scalar_across_edge_cases_and_fuzz() {
        // Empty, short, and exact-boundary lengths.
        for len in [0usize, 1, 7, 8, 15, 31, 32, 33, 63, 64, 65, 95, 96, 128, 257] {
            let a = vec![0x5Au8; len];
            let b = vec![0x5Au8; len];
            assert_eq!(changed_runs(&a, &b), changed_runs_scalar(&a, &b));

            let c = vec![0xA5u8; len];
            assert_eq!(changed_runs(&a, &c), changed_runs_scalar(&a, &c));
        }

        // Single-byte diff at every offset 0..72 and unaligned sub-slice offsets 0..32.
        let base = vec![0x11u8; 104];
        for start in 0..32 {
            let a = &base[start..start + 72];
            for pos in 0..72 {
                let mut b = a.to_vec();
                b[pos] ^= 0xFF;
                assert_eq!(changed_runs(a, &b), changed_runs_scalar(a, &b));
                assert_eq!(changed_runs(a, &b), vec![(pos, 1)]);
            }
        }

        // Unequal slice lengths: must stop at min(now.len(), was.len()).
        let short = vec![1u8; 40];
        let long = vec![2u8; 96];
        assert_eq!(changed_runs(&short, &long), changed_runs_scalar(&short, &long));
        assert_eq!(changed_runs(&long, &short), changed_runs_scalar(&long, &short));

        // Deterministic fuzz across 4 KiB buffers with sparse, dense, and alternating runs.
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case in 0..64 {
            let len = 4096 - (case % 33);
            let mut a = vec![0u8; len];
            for byte in &mut a {
                *byte = (next() & 0xFF) as u8;
            }
            let mut b = a.clone();
            match case % 4 {
                0 => {
                    // Sparse 1..64 byte runs.
                    for _ in 0..12 {
                        let off = (next() as usize) % len;
                        // + 1 after the min: clamp to what is left, minus the one byte the +1 adds.
                        let run = 1 + ((next() as usize) % 64).min(len - off - 1);
                        for j in off..off + run {
                            b[j] ^= 1;
                        }
                    }
                }
                1 => {
                    // Alternating equal/diff every few bytes (float-like pattern).
                    for j in (0..len).step_by(4) {
                        b[j] ^= 0x0F;
                        if j + 1 < len {
                            b[j + 1] ^= 0xF0;
                        }
                    }
                }
                2 => {
                    // Long contiguous diff crossing multiple 32-byte boundaries.
                    let off = 17 + (case % 31);
                    let end = (len - 19).max(off);
                    for j in off..end {
                        b[j] = b[j].wrapping_add(1);
                    }
                }
                _ => {
                    // Identical buffer (hot unchanged-page fast path).
                }
            }
            assert_eq!(changed_runs(&a, &b), changed_runs_scalar(&a, &b));
        }
    }
}
