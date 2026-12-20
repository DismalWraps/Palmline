//! Structure views: top levels shown in view-heap slots ([`Shown`]) and made
//! again when a build lands ([`Remake`]), and what translated programs are
//! bound (the pool, the counters, their walks).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::{HostList, host};
use crate::sparse::Span;

use super::{P_DROPPED, P_WALKS_BOUND, count, made};
use super::hold::{fill_on, held, mark_held};
use super::live::{Holds, keep_holds, keep_span};
use super::misses::{empty_top, misses, misses_for};
use super::structures::map_read;

// ---- heap slots ----
//
// Title view-heap slots that hold a structure view show, at the same host index, the host top
// level at that view's address: for programs that pick their structure from the heap by an
// index they read from memory. A top level's name is its card address and never changes, so
// a slot shows our empty top level until the first build there has run ([`Remake`], once per
// top level), and that address from then on; a build afterwards is in place and changes only
// what the slot keeps ([`shown_built`]). (Before the first build the address holds no
// structure D3D12 may trace; the title's window test leaves the view's address as it is.)

/// A top level, as a heap slot shows it and keeps it: its buffer, the span of its bytes in a
/// reserved block, and the bottom levels it holds.
#[derive(Clone)]
pub(super) struct Shown {
    pub(super) resource: ID3D12Resource,
    pub(super) gpu: u64,
    pub(super) span: Option<Arc<Span>>,
    pub(super) holds: Option<Arc<Holds>>,
}

/// The slots, by the title slot's handle: the title address of the top level its view names,
/// and what it shows (`None`: a null view, made before [`Ready`]).
#[derive(Default)]
pub(super) struct Slots {
    by_handle: HashMap<u64, (u64, Option<Shown>)>,
    /// By title address, the newest top level whose build has finished: what a slot shows.
    pub(super) built: HashMap<u64, Shown>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Slots {}

static HEAP_SLOTS: Mutex<Option<Slots>> = Mutex::new(None);

pub(super) fn heap_slots() -> std::sync::MutexGuard<'static, Option<Slots>> {
    HEAP_SLOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts: remakes retired (at a build's submission), remakes run (when it finished), slots made
/// while the host side was not ready, dispatches of programs that read heap structures, those
/// dispatched while no slot showed a structure.
const H_RETIRED: usize = 0;

const H_RUN: usize = 1;

const H_UNREADY: usize = 2;

const H_DISPATCHES: usize = 3;

const H_NONE_SHOWN: usize = 4;

static H: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Makes the host slot at `at` for the title slot `handle`, which holds a structure view of the
/// top level at `title`: a structure view of the newest top level built there, else of our empty
/// one. What the slot keeps; `None` before [`Ready`] is made (the slot is made null, and made
/// again at the first bind of a program that reads it).
pub(crate) fn show(handle: u64, title: u64, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<ID3D12Resource> {
    let mut s = heap_slots();
    let s = s.get_or_insert_with(Slots::default);
    let shown = s.built.get(&title).cloned().or_else(|| {
        empty_top().map(|e| Shown {
            resource: e.clone(),
            // SAFETY: a live buffer.
            gpu: unsafe { e.GetGPUVirtualAddress() },
            span: None,
            holds: None,
        })
    });
    let Some(shown) = shown else {
        H[H_UNREADY].fetch_add(1, Ordering::Relaxed);
        s.by_handle.insert(handle, (title, None));
        return None;
    };
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV { Location: shown.gpu },
        },
    };
    let host = host()?;
    // SAFETY: a slot of our heap; a structure view names no resource.
    unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at) };
    crate::shows::wrote(at, None, "as a structure's view");
    let resource = shown.resource.clone();
    // What it showed before goes once the submissions running now have finished.
    if let Some((_, Some(old))) = s.by_handle.insert(handle, (title, Some(shown))) {
        crate::host::retire(old);
    }
    Some(resource)
}

/// The top level at `dest` was built on `l` into `gpu` (its name), its bytes' span `span`: if
/// the slots of `dest` do not show it yet (its first build), they show it once `l`'s
/// submission has finished ([`Remake`]), the empty top level until then; else they keep what
/// it holds now.
pub(super) fn shown_built(
    l: &HostList,
    dest: u64,
    resource: &ID3D12Resource,
    gpu: u64,
    span: &Option<Arc<Span>>,
    holds: &Option<Arc<Holds>>,
) {
    let before = {
        let mut s = heap_slots();
        s.as_mut().filter(|s| s.built.get(&dest).is_some_and(|b| b.gpu == gpu)).map(|s| {
            // Built in place: the slots show this buffer already, and keep what it holds now.
            // What they held before stays until this build has run (`keep_until_run`): a list
            // that binds the slots from now on keeps only the new bottom levels
            // (`heap_structures`), and may run before the build.
            let shown = s.built.get_mut(&dest).into_iter().chain(
                s.by_handle.values_mut().filter(|(t, _)| *t == dest).filter_map(|(_, now)| now.as_mut()),
            );
            shown
                .filter(|n| n.gpu == gpu)
                .map(|now| {
                    let held = std::mem::replace(&mut now.holds, holds.clone());
                    (held, std::mem::replace(&mut now.span, span.clone()))
                })
                .collect::<Vec<_>>()
        })
    };
    if let Some(before) = before {
        // (with the slots' lock let go: the list's own is taken here)
        if !before.is_empty() {
            super::structures::keep_until_run(l, before);
        }
        return;
    }
    let shown = Shown { resource: resource.clone(), gpu, span: span.clone(), holds: holds.clone() };
    l.defer_host(move || {
        H[H_RETIRED].fetch_add(1, Ordering::Relaxed);
        crate::host::retire(Remake { dest, shown: Some(shown.clone()) });
    });
}

/// Dropped when the submission that builds a top level has finished: the slots of `dest` show it.
pub(super) struct Remake {
    pub(super) dest: u64,
    shown: Option<Shown>,
}

impl Drop for Remake {
    fn drop(&mut self) {
        let Some(shown) = self.shown.take() else { return };
        H[H_RUN].fetch_add(1, Ordering::Relaxed);
        let handles: Vec<u64> = {
            let mut s = heap_slots();
            let s = s.get_or_insert_with(Slots::default);
            let gpu = shown.gpu;
            if let Some(old) = s.built.insert(self.dest, shown) {
                crate::host::retire(old);
            }
            s.by_handle
                .iter()
                .filter(|(_, (title, now))| *title == self.dest && now.as_ref().is_none_or(|n| n.gpu != gpu))
                .map(|(&h, _)| h)
                .collect()
        };
        // Only a slot that still holds a view of this top level: one the title wrote with
        // another view since leaves the registry.
        let (now, stale): (Vec<u64>, Vec<u64>) =
            handles.into_iter().partition(|&h| crate::descriptor::structure_view_at(h) == Some(self.dest));
        if !stale.is_empty() {
            let mut s = heap_slots();
            if let Some(s) = s.as_mut() {
                for h in &stale {
                    if let Some((_, Some(old))) = s.by_handle.remove(h) {
                        crate::host::retire(old);
                    }
                }
            }
        }
        for handle in now {
            crate::descriptor::remake(handle, crate::descriptor::host::By::Write);
        }
    }
}

/// At a bind of a program that picks structures from the view heap (`shader_replace`, a
/// `.views` file's `heap` line) on `list`: the slots made before the host side was ready are
/// made, and the list keeps what every slot shows and the structure at its title address now
/// (an in-place rebuild changes what a top level holds). False before [`Ready`] or [`Misses`]
/// are made: the dispatch is dropped (counted for `hash`). While the frames that trace are
/// held back ([`held`]) also false, or with `PALMLINE_RT_HOLD_FILL` true with the slots left as
/// they are: the dispatch fills its outputs with fallbacks instead of running
/// (`super::hold::take_fill`).
pub(crate) fn heap_structures(list: &HostList, hash: &str) -> bool {
    if made().is_none() && misses_for(hash).is_none() {
        count(hash, P_DROPPED);
        return false;
    }
    // (held back: dropped as before the host side is ready, [`held`])
    if held() {
        count(hash, P_DROPPED);
        if !fill_on() {
            return false;
        }
        mark_held(hash);
        return true;
    }
    list.note_rt_read();
    H[H_DISPATCHES].fetch_add(1, Ordering::Relaxed);
    // A slot the title wrote with another view since is let go of here.
    let entries: Vec<(u64, u64)> = heap_slots()
        .as_ref()
        .map(|s| s.by_handle.iter().map(|(&h, &(t, _))| (h, t)).collect())
        .unwrap_or_default();
    let stale: Vec<u64> = entries
        .iter()
        .filter(|&&(h, t)| crate::descriptor::structure_view_at(h) != Some(t))
        .map(|&(h, _)| h)
        .collect();
    let unmade: Vec<u64> = {
        let mut s = heap_slots();
        let s = s.get_or_insert_with(Slots::default);
        for h in &stale {
            if let Some((_, Some(old))) = s.by_handle.remove(h) {
                crate::host::retire(old);
            }
        }
        s.by_handle.iter().filter(|(_, (_, now))| now.is_none()).map(|(&h, _)| h).collect()
    };
    for handle in unmade {
        crate::descriptor::remake(handle, crate::descriptor::host::By::Write);
    }
    let mut titles: Vec<u64> = Vec::new();
    let mut shown = 0usize;
    if let Some(s) = heap_slots().as_ref() {
        for (title, now) in s.by_handle.values() {
            if let Some(now) = now {
                shown += 1;
                list.keep(&now.resource);
                keep_span(list, &now.span);
                if let Some(holds) = &now.holds {
                    keep_holds(list, holds);
                }
            }
            if !titles.contains(title) {
                titles.push(*title);
            }
        }
    }
    if let Some(m) = map_read().as_ref() {
        for title in &titles {
            if let Some(s) = m.get(title).filter(|s| s.top) {
                list.keep(&s.resource);
                keep_span(list, &s.span);
                if let Some(holds) = &s.holds {
                    keep_holds(list, holds);
                }
            }
        }
    }
    if shown == 0 {
        H[H_NONE_SHOWN].fetch_add(1, Ordering::Relaxed);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                hash,
                "host ray tracing: a program that picks structures from the view heap is dispatched while no heap slot \
                 shows a structure: a slot its records name holds no structure view of the layer's"
            );
        });
    }
    true
}

/// The slots showing a host top level and the empty one, and the [`H`] counts.
#[cfg(feature = "diagnostics")]
pub(super) fn heap_counts() -> [u64; 7] {
    let (mut host, mut empty) = (0u64, 0u64);
    let empty_gpu = empty_top().map(|e| {
        // SAFETY: a live buffer.
        unsafe { e.GetGPUVirtualAddress() }
    });
    if let Some(s) = heap_slots().as_ref() {
        for (_, now) in s.by_handle.values() {
            match now {
                Some(n) if Some(n.gpu) == empty_gpu => empty += 1,
                Some(_) => host += 1,
                None => {}
            }
        }
    }
    let h = |i: usize| H[i].load(Ordering::Relaxed);
    [host, empty, h(H_RETIRED), h(H_RUN), h(H_UNREADY), h(H_DISPATCHES), h(H_NONE_SHOWN)]
}

/// The pool's address ([`SLOT_POOL`]); [`Misses`]' stand-in, else `None`, before [`Ready`] is
/// made.
pub(crate) fn pool() -> Option<u64> {
    match made() {
        Some(r) => Some(r.copies.gpu),
        // SAFETY: a live buffer.
        None => misses().map(|m| unsafe { m.pool.GetGPUVirtualAddress() }),
    }
}

/// The host address of the sites' counters (`palmline_shader::emit::sites::SLOT_RT_COUNTS`).
pub(crate) fn counters() -> Option<u64> {
    // SAFETY: a live buffer.
    made().map(|r| r.counts_gpu).or_else(|| misses().map(|m| unsafe { m.counts.GetGPUVirtualAddress() }))
}

/// A listed program bound with its walks (its translation without queries).
pub(crate) fn walks_bound(hash: &str) {
    count(hash, P_WALKS_BOUND);
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.iter().any(|h| h == hash) {
        said.push(hash.to_owned());
        tracing::warn!(hash, "host ray tracing: a program with query sites runs with its walks (its translation says why)");
    }
}

/// A program that reads title memory by address and traces no host structure is bound for a
/// dispatch: one of the title's programs with a node test that is neither in the site table
/// nor replaced, whose walks read title memory where nothing
/// builds a structure. The first of each program is said once; diagnostics builds count the
/// dispatches by program for the report.
///
/// False: the dispatch is dropped ([`drop_unbuilt`]). Its walks read node memory that no
/// build ever writes in the console's layout, because the host builds structures of its own
/// and with ray tracing off nothing is built at all. Such a walk can run without end: on an
/// RX 6800 the device was removed 1-2 s after the first dispatch of 6d7fe7745ab9c6d8
/// (RaytraceVBuffer) in 5 of 5 runs, and on any card maker a walk over memory no one wrote is
/// a read of whatever lies there. What the program would trace is not there either way, so
/// the drop loses nothing it could have found. This holds whether ray tracing is on or off,
/// so the drop does not depend on it.
pub(crate) fn walks_unbuilt(hash: &str) -> bool {
    // On a card without inline ray queries a walk's node tests miss without reading
    // (`super::setup::inline_rt`): it ends at its first node, so it runs.
    let run = !palmline_shader::emit::host_inline_rt() || !drop_unbuilt();
    if !run {
        dropped_unbuilt(hash, 0, "its walks of the console's structures, which nothing builds");
    } else {
        static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.iter().any(|h| h == hash) {
            said.push(hash.to_owned());
            if palmline_shader::emit::host_inline_rt() {
                tracing::warn!(
                    hash,
                    "host ray tracing: a program runs with its walks of the console's structures, which nothing builds"
                );
            } else {
                // (as every program that traces on a card without inline ray queries: its
                // node tests miss without reading, `super::setup::inline_rt`)
                tracing::debug!(hash, "host ray tracing: below tier 1.1, a program runs with its walks, every ray a miss");
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        let mut u = UNBUILT.lock().unwrap_or_else(|e| e.into_inner());
        match u.iter_mut().find(|e| e.0 == hash) {
            Some(e) => e.1 += 1,
            None => u.push((hash.to_owned(), 1)),
        }
    }
    run
}

/// Whether a dispatch that would run over structures nothing has built is dropped: one that
/// traces a top level of the title's structure memory not built yet
/// (`super::structures::structure`), or a program that walks the console's structures
/// ([`walks_unbuilt`]). On unless `PALMLINE_DROP_UNBUILT_RT` is set to an off word, which runs
/// them as before. Read once.
pub(super) fn drop_unbuilt() -> bool {
    const NAME: &str = "PALMLINE_DROP_UNBUILT_RT";
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(NAME).is_none() || palmline_core::switch::on(NAME))
}

/// A dispatch of the program `hash` dropped by [`drop_unbuilt`]'s rule, `why` it was (and the
/// top level's address `title`, 0 where there is none): said once per program.
pub(super) fn dropped_unbuilt(hash: &str, title: u64, why: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.iter().any(|h| h == hash) {
        said.push(hash.to_owned());
        tracing::warn!(
            hash,
            title = format_args!("{title:#x}"),
            why,
            "host ray tracing: a dispatch over structures nothing has built is dropped (PALMLINE_DROP_UNBUILT_RT=0 runs it)"
        );
    }
}

/// [`walks_unbuilt`]'s dispatches since the last report: program, count.
#[cfg(feature = "diagnostics")]
pub(super) static UNBUILT: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
