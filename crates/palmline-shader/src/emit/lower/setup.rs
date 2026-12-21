//! Making a lowering for a program and running it: the code's dwords, its sections, the
//! shape of the DXIL function.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::emit::bitcode::{Attr, Bin, V, pred};
use crate::emit::container::SigElement;
use crate::emit::shader::{Shader, flags};
use crate::gfx10::{Fields, Operand};
use crate::ir::{EXEC, Inst, Reg, Value};
use crate::native::{HwStage, RootType, StageIo};
use crate::resource::{CODE, MEMORY, Source};
use crate::structure::Reordered;

use super::{Fixed, GS_ALLOC_REQ, Lower, Lowered, MESH_GROUP_DWORDS, Parts, Stop, Val, Why};
use super::io_layout::{early_depth, unsupported};
use super::lane_analysis::{
    LANE_MASK, Made, MaskData, all_lane_blocks, every_thread_blocks, lane_uniform, need, once_per_thread,
    own_loop_tests, scalar_made,
};
use super::switches::{
    CONSOLE_BRANCHES, LANE_PAIRS, coherent_views_enabled, LOCAL_ANY, LOCAL_WAVES, MADE, QUAD_MASK, host_uses_wave32,
    implicit_derivatives, reads_mask_as_data,
};
use super::waves::{
    LdsFences, LdsLeft, MEETING_MODE, Meetings, half_lane, lane_constant_masks, lds_fences, lds_left_out,
    lds_meetings,
};
use crate::emit::bitcode::FxHashMap;
use crate::ir::Exit;
use super::FloatMode;
use super::IEEE_WAVE;
use super::IeeeUses;
use super::ieee_lane_branches;
use super::lane_analysis::find_mesh_alloc;
use super::lane_analysis::LOOP_BARRIERS;
use super::lane_analysis::own_loop_blocks;
use super::lane_analysis::{group_derived, guard_exits, scan_blocks};
use super::switches::fence_only_barriers;

impl<'a> Lower<'a> {
    pub(super) fn new(
        x: &'a Parts<'a>,
        fixed: &'a Fixed<'a>,
        ieee: &'a IeeeUses,
        bad: &'a HashMap<Value, Why>,
        ask: &'a HashSet<usize>,
        together: &'a HashSet<usize>,
        wavewise: &'a HashSet<usize>,
    ) -> Self {
        let p = x.p;
        let mut s = Shader::new(x.native.stage == HwStage::Ps);
        s.inputs = x.inputs.clone();
        s.outputs = x.outputs.clone();
        let quad_mask = s.pixel && QUAD_MASK.get();
        if quad_mask && !s.inputs.iter().any(|e| e.kind == 3) {
            // (in a row of its own after the program's)
            let row = s.inputs.iter().filter_map(|e| e.row).map(|r| r + 1).max().unwrap_or(0);
            s.inputs.push(SigElement {
                name: "SV_Position".into(),
                index: 0,
                kind: 3,
                comp: 9,
                interp: 4,
                row: Some(row),
                col: 0,
                cols: 4,
                usage: 0,
                half: false,
            });
        }
        if !quad_mask && early_depth(&x.native.io, &x.outputs) {
            s.flags |= flags::EARLY_DEPTH;
        }
        s.ordered_views = crate::emit::by_hash::current_lowering().ordered_views;
        let insts = || p.blocks.iter().flat_map(|b| &b.insts);
        let writes_uavs = insts().any(|i| {
            matches!(i.fields, Fields::Image { .. } | Fields::Buffer { .. })
                && (i.name().contains("store") || i.name().contains("atomic"))
        });
        // A compute program whose threads hand each other data through memory across its group
        // barriers (writes and reads of views, `s_barrier`): mark its UAVs globally coherent.
        // The console runs a group on one CU (shared vector cache); an AMD RDNA host runs it
        // on a WGP (two CUs with separate caches), where a read after the barrier can observe
        // stale bytes rewritten by the other CU (tearing NPC mouths in `0aa7934094794dbf`,
        // #1119). On for AMD hosts; `PALMLINE_COHERENT_VIEWS=0`/`1` forces it. (Ported from
        // blueoutpost/CNF-Palmline-linux-amd.)
        if matches!(x.native.stage, HwStage::Cs)
            && writes_uavs
            && insts().any(|i| i.name() == "s_barrier")
            && insts().any(|i| {
                matches!(i.fields, Fields::Image { .. } | Fields::Buffer { .. })
                    && i.name().contains("load")
            })
            && coherent_views_enabled()
        {
            s.coherent_views = true;
        }
        // ([`group_sync_reached_only`]; empty when it is off)
        let fence_only = fence_only_barriers(p, x.st);
        let mut console_lanes = false;
        // LDS accesses get a group barrier each (a console wave split in two host waves)
        let mut split_lds = false;
        // with `split_lds`, LDS accesses in lane branches: the blocks every lane runs, and
        // where the host waves meet around those branches (`lds_meetings`)
        let mut lds_meet: Option<(Vec<bool>, Vec<Meetings>)> = None;
        // with `split_lds`, the meetings left out (`lds_left_out`)
        let mut lds_left = LdsLeft::default();
        // `PALMLINE_LDS_WAVE_FENCE=coalesced`: where the group memory fences go (`lds_fences`)
        let mut lds_fences_at = LdsFences::default();
        // a console wave64 program in two host waves of 32 (`exchange`)
        let mut exchange: Option<(u32, bool, Vec<bool>)> = None;
        let mut exchange_extra: Option<u32> = None;
        // a console wave64 program in host waves of 32: the LDS dword of `wave_base`'s counter
        let mut halves: Option<u32> = None;
        // by hash: the blocks every lane runs are those the whole console wave reaches together
        let mut alike: Option<crate::emit::alike::Alike> = None;
        let mut batch_slots: Option<(u32, u32)> = None;
        let mut gone_slot: Option<u32> = None;
        // by hash (`by_hash::GROUP_SCANS`): wave reductions through LDS (`lds_reduction`), and
        // LDS addresses made from the group id kept inside the console's LDS
        let group_scans = crate::emit::by_hash::current_lowering().group_scans;
        let mut scan: Option<(u32, u32, Vec<bool>)> = None;
        let mut bounds: Option<(u32, HashSet<Value>)> = None;
        if let StageIo::Cs(cs) = x.native.io {
            s.threads = Some(cs.threads);
            // (by code: more than the header's, for code that keeps more there: `LDS_BYTES`)
            s.lds_dwords = crate::emit::by_hash::lds_bytes(&x.native.code, &cs) / 4;
            // by hash: the LDS the program's own arrays take, short of what the console allocates
            let own_barriers = crate::emit::by_hash::current_lowering().own_barriers;
            if let Some(own) = own_barriers {
                s.lds_dwords = s.lds_dwords.min(own);
            }
            if group_scans && s.lds_dwords > 0 {
                let derived = group_derived(p, x.io);
                if !derived.is_empty() {
                    bounds = Some((s.lds_dwords, derived));
                }
            }
            // each host wave on its own, with no barrier but the console's ([`crate::emit::by_hash::OWN_BARRIERS`])
            let own_barriers = own_barriers.is_some() && LOCAL_WAVES.get();
            // Code reading other lanes needs the console's wave size and
            // lane order; so do lane masks read as numbers, and LDS shared
            // within one wave, where the console compiler leaves out barriers.
            console_lanes = insts().any(|i| {
                let n = i.name();
                implicit_derivatives(n)
                    || n.starts_with("ds_swizzle")
                    || n.contains("permute")
                    // (within a 32-lane half, as DPP rows: below)
                    || n.starts_with("v_permlane")
                    || n.starts_with("v_mbcnt")
                    || matches!(n, "v_readlane_b32" | "v_writelane_b32")
                    || matches!(&i.fields, Fields::Valu(v) if v.dpp.is_some())
                    || reads_mask_as_data(x.st, i)
            }) || lane_constant_masks(x.st)
                // (a branch the wave takes together asks the wave)
                || !x.st.wide.is_empty()
                // Pairing maps both logical thread IDs through the host lane.
                || LANE_PAIRS.get();
            let mut wave = if x.native.wave64 { 64 } else { 32 };
            let group = cs.threads.iter().product::<u32>();
            let one_wave = group <= wave;
            // A host whose waves are at most 32 lanes (NVIDIA) refuses `WaveSize(64)`. A console
            // wave64 program whose cross-lane code stays inside 32-lane halves – DPP rows,
            // `ds_swizzle`, `v_permlane16` / `v_permlanex16`, which the ISA confines there – runs
            // exactly in waves of 32: the thread relabelling makes each host wave one half of a
            // console wave (lanes 32k..32k+31); so does `ds_bpermute`, which permutes within
            // each half of a wave of 64. Not when it crosses halves (`v_mbcnt`,
            // `v_readlane`, `v_writelane`, `ds_permute`, masks as numbers or lane-constant
            // masks), nor when LDS may be shared within the console wave without barriers (a
            // group over 32 threads with LDS): those still need 64-lane waves.
            if wave == 64 && host_uses_wave32() && (console_lanes || one_wave && s.lds_dwords > 0) {
                let crosses = insts().any(|i| {
                    let n = i.name();
                    n.starts_with("v_mbcnt")
                        || matches!(n, "v_readlane_b32" | "v_writelane_b32")
                        || n.starts_with("ds_permute")
                        || reads_mask_as_data(x.st, i)
                }) || lane_constant_masks(x.st)
                    || !x.st.wide.is_empty();
                if !crosses && (s.lds_dwords == 0 || group <= 32) {
                    wave = 32;
                } else {
                    // (Groups of several console waves too: each console wave is two host
                    // waves, which exchange through their own pair of dwords.)
                    // LDS the console shares within its one wave without barriers: split into
                    // two waves of 32, a group barrier before every LDS access keeps their order
                    // – where every thread of the group gets there (no lane branch around it,
                    // no guard), else a barrier would hang the group
                    let lds = |i: &Inst| {
                        matches!(i.fields, Fields::Ds { .. })
                            && !(i.name().starts_with("ds_swizzle") || i.name().contains("permute"))
                    };
                    if crate::emit::by_hash::current_lowering().alike {
                        alike = crate::emit::alike::find(p, x.st, &x.res.waterfall.reads);
                    }
                    let every = match &alike {
                        Some(a) => Some(a.all.clone()),
                        None => fixed.whole_blocks(x.st).map(<[bool]>::to_vec),
                    };
                    if let Some(all) = every {
                        let within = |blocks: &[bool]| {
                            p.blocks.iter().enumerate().all(|(b, blk)| {
                                blk.insts.iter().all(|inst| {
                                    !lds(inst) || blocks.get(b).copied().unwrap_or(false)
                                })
                            })
                        };
                        let split = s.lds_dwords > 0 && group > 32;
                        let mut lds_ok = !split || within(&all);
                        // A barrier is passed by every thread of the group, each time: not so
                        // in the test of a loop each lane leaves on its own, which the lanes
                        // pass a different number of times ([`own_loop_tests`]) – a thread
                        // that left early would wait at the barrier behind the loop while the
                        // others wait at this one, and from there on the group's barriers are
                        // no longer the same ones for all (CS_SortRayTiles, a1bf269d5b19f025:
                        // its four loops over a thread's share of the tile list, `ds_add_u32`
                        // and `ds_add_rtn_u32` in them; on an RTX 5090 tiles drop out of the
                        // list whenever the host waves of the group go around a different
                        // number of times). For the accesses' barriers such a block counts
                        // with those only some lanes run: the waves meet before the loop and
                        // behind it ([`lds_meetings`]), as the console has no barrier in the
                        // loop either. Where that cannot keep the order (a read and a write
                        // in the loop) the accesses keep their barriers as before.
                        let tests = own_loop_tests(x.st).unwrap_or_default();
                        let once: Vec<bool> = all
                            .iter()
                            .enumerate()
                            .map(|(b, &a)| a && !tests.get(b).copied().unwrap_or(false))
                            .collect();
                        if split && !own_barriers && !within(&once) {
                            let lane = half_lane(p, x.native);
                            if let Some(meet) = lds_meetings(p, x.st, &once, lane) {
                                lds_meet = Some((once, meet));
                                lds_ok = true;
                            } else if !lds_ok
                                && let Some(meet) = lds_meetings(p, x.st, &all, lane)
                            {
                                lds_meet = Some((all.clone(), meet));
                                lds_ok = true;
                            }
                        }
                        if !lds_ok && !own_barriers {
                            // (the blocks whose LDS accesses not every lane runs: with the
                            // branches around them taken wave-wide they get their barriers)
                            for (b, blk) in p.blocks.iter().enumerate() {
                                if !all.get(b).copied().unwrap_or(false) && blk.insts.iter().any(lds) {
                                    need(b);
                                }
                            }
                        }
                        if lds_ok || own_barriers {
                            wave = 32;
                            split_lds = s.lds_dwords > 0 && group > 32 && !own_barriers;
                            if split_lds {
                                // (over the blocks the accesses' meetings were placed by: with
                                // `lds_meet`, its own, which leave out the tests of loops each
                                // lane leaves on its own)
                                let (blocks, meet) = match &lds_meet {
                                    Some((blocks, meet)) => (&blocks[..], Some(&meet[..])),
                                    None => (&all[..], None),
                                };
                                lds_left = lds_left_out(p, x.st, blocks, meet, &fence_only);
                            }
                            if crosses {
                                // lanes 32..63 are the other host wave: masks, lane reads and lane
                                // numbers go through two exchange dwords past the program's LDS
                                // (none for host waves on their own, which exchange nothing)
                                exchange = Some((s.lds_dwords, group <= 32, all));
                                if !own_barriers {
                                    s.lds_dwords += 2 * group.div_ceil(64);
                                }
                                // by hash: a dword for each lane read of the block that has
                                // the most, per console wave
                                if crate::emit::by_hash::current_lowering().batch && group > 32 {
                                    let most = p
                                        .blocks
                                        .iter()
                                        .map(|blk| blk.insts.iter().filter(|i| i.name() == "v_readlane_b32").count())
                                        .max()
                                        .unwrap_or(0) as u32;
                                    if most > 1 {
                                        batch_slots = Some((s.lds_dwords, most));
                                        s.lds_dwords += most * group.div_ceil(64);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if wave == 32 && x.native.wave64 {
                // console threads go to host waves in the order the waves take them (`wave_base`)
                halves = Some(s.lds_dwords);
                s.lds_dwords += 1;
            }
            // a stripped form: one dword per host wave of a group, for the waves to say
            // together whether a lane is left at a branch the form left out (`gone`)
            if group > 32 && !fixed.left.is_empty() {
                gone_slot = Some(s.lds_dwords);
                s.lds_dwords += group.div_ceil(32);
            }
            // P4-4 (4.1): reserve a second 2-dword-per-console-wave exchange slot for
            // paired exchanges (`v_readfirstlane_b32`, `active_f64_sum`: 4 -> 2 barriers),
            // strictly respecting the 32 KiB (8192-dword) compute LDS limit.
            const MAX_CS_LDS_DWORDS: u32 = 8192;
            if exchange.as_ref().is_some_and(|e| !e.1) && !own_barriers && !LOCAL_WAVES.get() {
                let extra = 2 * group.div_ceil(64);
                if s.lds_dwords
                    .checked_add(extra)
                    .is_some_and(|n| n <= MAX_CS_LDS_DWORDS)
                {
                    exchange_extra = Some(s.lds_dwords);
                    s.lds_dwords += extra;
                }
            }
            // by hash (`by_hash::GROUP_SCANS`): a dword per thread, rounded up to whole console
            // waves, for the wave reductions behind the loops each lane leaves on its own
            if group_scans && !own_barriers && !LOCAL_WAVES.get() {
                let sized = console_lanes || one_wave && s.lds_dwords > 0;
                let width = if exchange.is_some() { 64 } else { wave };
                let every = match &exchange {
                    Some((_, small, all)) => (!small).then(|| all.clone()),
                    None => sized.then(|| fixed.whole_blocks(x.st).map(<[bool]>::to_vec)).flatten(),
                };
                if let Some(every) = every
                    && let Some(blocks) = scan_blocks(p, x.st, &every, exchange.is_none())
                    && s.lds_dwords.saturating_add(group.next_multiple_of(width)) <= MAX_CS_LDS_DWORDS
                {
                    scan = Some((s.lds_dwords, width, blocks));
                    s.lds_dwords += group.next_multiple_of(width);
                }
            }
            if console_lanes || one_wave && s.lds_dwords > 0 {
                s.wave_size = Some(wave);
            }
            // `PALMLINE_INTEL_WAVE32` (`crate::emit::intel_wave32`): Intel's cards run waves of
            // 16 or 32 lanes, and without a wave size their compiler may pick 16, where the
            // forms that take a host wave as 32 lanes (`halves`, `gone_slot`, local waves, LDS
            // handed between the lanes, a lane read, a lane permute) would be wrong.
            if s.wave_size.is_none()
                && host_uses_wave32()
                && (group <= 32 || group.is_multiple_of(32))
                && crate::emit::intel_wave32()
                && (halves.is_some()
                    || gone_slot.is_some()
                    || LOCAL_WAVES.get()
                    || s.lds_dwords > 0
                    || cs.threads[0].is_multiple_of(32) && insts().any(|i| i.name() == "v_readfirstlane_b32")
                    || insts().any(|i| i.name().starts_with("v_permlane")))
            {
                s.wave_size = Some(32);
            }
            if !split_lds && s.lds_dwords > 0 && crate::emit::lds_wave_fence_coalesced() {
                lds_fences_at = lds_fences(p, x.st);
            }
        }
        let mut no_barrier = HashSet::new();
        let (mut count_request, mut alloc_region) = (None, HashSet::new());
        let mut mesh_alloc = None;
        if let StageIo::Ms(ms) = &x.native.io {
            s.prims = x.prims.clone();
            s.threads = Some([ms.threads, 1, 1]);
            s.lds_dwords = ms.lds_bytes.div_ceil(4);
            s.mesh = Some(crate::emit::shader::Mesh {
                max_vertices: ms.max_vertices,
                max_primitives: ms.max_primitives,
                topology: ms.topology,
            });
            // Barriers order the lanes' LDS accesses; the console's
            // allocation request needs them too, but the host does not. One
            // lane sends that request, and what it dominates (the path for
            // counts out of range) runs in that lane alone, so its barrier
            // would hang the host.
            let order = crate::ir::reverse_postorder(&p.blocks);
            let mut index = vec![usize::MAX; p.blocks.len()];
            for (n, &b) in order.iter().enumerate() {
                index[b] = n;
            }
            let idom = crate::ir::idoms(&p.blocks, &order, &index);
            let alloc: Vec<usize> = (0..p.blocks.len())
                .filter(|&b| {
                    p.blocks[b].insts.iter().any(|i| {
                        i.name() == "s_sendmsg"
                            && matches!(i.fields, Fields::Sopp { imm } if imm & 0xF == GS_ALLOC_REQ)
                    })
                })
                .collect();
            for &b in &order {
                let mut d = b;
                let dominated = loop {
                    if alloc.contains(&d) {
                        break true;
                    }
                    if idom[d] == d || idom[d] == usize::MAX {
                        break false;
                    }
                    d = idom[d];
                };
                if ms.lds_bytes == 0 || dominated {
                    no_barrier.insert(b);
                }
                if dominated {
                    alloc_region.insert(b);
                }
            }
            // The deferred counts of [`find_mesh_alloc`] first; where it finds no plan,
            // `PALMLINE_MESH_COUNTS` below.
            #[cfg(test)]
            let deferred = !super::TEST_NO_MESH_ALLOC.get();
            #[cfg(not(test))]
            let deferred = true;
            mesh_alloc = deferred.then(|| find_mesh_alloc(
                p,
                x.st,
                x.io,
                x.res,
                bad,
                fixed,
                &order,
                &index,
                &idom,
                x.native.wave64,
                ms.threads,
                ms.max_primitives,
                s.lds_dwords,
            )).flatten();
            if let Some(plan) = &mesh_alloc
                && let Some(slot) = plan.lds_slot
            {
                s.lds_dwords = slot + 2;
            }
            // `PALMLINE_MESH_COUNTS`: the first block after the one request that every thread
            // passes once, with a barrier ahead of every export the request does not dominate.
            if mesh_alloc.is_none()
                && crate::emit::mesh_counts()
                && let [a] = alloc[..]
                && s.lds_dwords + 2 <= MESH_GROUP_DWORDS
                && let Some((all, once)) = every_thread_blocks(x.st).zip(once_per_thread(x.st))
            {
                let dominates = |c: usize, mut b: usize| loop {
                    if b == c {
                        break true;
                    }
                    if idom[b] == b || idom[b] == usize::MAX {
                        break false;
                    }
                    b = idom[b];
                };
                let first = |b: usize, name: &str| p.blocks[b].insts.iter().position(|i| i.name() == name);
                let request = first(a, "s_sendmsg").unwrap_or(usize::MAX);
                let site = order
                    .iter()
                    .copied()
                    .filter(|&b| index[b] > index[a] && !alloc_region.contains(&b))
                    .filter(|&b| all.get(b).copied().unwrap_or(false) && once.get(b).copied().unwrap_or(false))
                    .find_map(|c| first(c, "s_barrier").map(|at| (c, at)));
                // (every export: on the request's path after the request, else behind the barrier)
                let fits = site.is_some_and(|(c, at)| {
                    p.blocks.iter().enumerate().all(|(b, blk)| {
                        blk.insts.iter().enumerate().all(|(k, i)| {
                            !matches!(i.fields, Fields::Exp { .. })
                                || if alloc_region.contains(&b) {
                                    b != a || k > request
                                } else {
                                    dominates(c, b) && (b != c || k > at)
                                }
                        })
                    })
                });
                if let (true, Some((c, _))) = (fits, site) {
                    count_request = Some((c, s.lds_dwords));
                    s.lds_dwords += 2;
                }
            }
            if count_request.is_none() {
                alloc_region.clear();
            }
        }
        let own_bits: crate::emit::own_bits::OwnBits = match &exchange {
            Some((_, false, _)) if !LOCAL_WAVES.get() => {
                crate::emit::own_bits::find(p, x.st)
            }
            _ => Default::default(),
        };
        let made_of = match &exchange {
            Some((_, false, all)) if CONSOLE_BRANCHES.get() && !LOCAL_WAVES.get() => {
                let mut per_lane = x.res.waterfall.reads.clone();
                per_lane.extend(own_bits.totals.iter().chain(&own_bits.alike).copied());
                scalar_made(p, x.st, all, &per_lane)
            }
            _ => Made::default(),
        };
        // a console wave in two host waves that exchange: the first-lane reads that need no
        // exchange ([`with_made`])
        let scalars = match &exchange {
            Some((_, false, all)) if !LOCAL_WAVES.get() && MADE.get() => crate::emit::made::find(p, x.st, all),
            _ => Default::default(),
        };
        Lower {
            s,
            x,
            fixed,
            bad,
            lane_fail: FxHashMap::default(),
            vals: FxHashMap::default(),
            floats: FxHashMap::default(),
            half_phis: FxHashMap::default(),
            block: vec![None; p.blocks.len()],
            cur: 0,
            bools: HashMap::new(),
            reordered: Reordered::new(&x.st.bools),
            lane_bits: FxHashMap::default(),
            phi_at: &fixed.phi_at,
            readers: &fixed.readers,
            mask_phis: FxHashMap::default(),
            pending_masks: Vec::new(),
            data_phis: Vec::new(),
            read_phis: HashSet::new(),
            stale: HashSet::new(),
            params: &fixed.params,
            user_data: None,
            user_reads: BTreeMap::new(),
            half_views: Default::default(),
            half_accesses: 0,
            constant_reads: BTreeMap::new(),
            slot_entries: Default::default(),
            halves_only: Default::default(),
            samplers: Vec::new(),
            descriptors: &fixed.descriptors,
            scalar: &fixed.scalar,
            exports: &fixed.exports,
            color_outputs: &fixed.color_outputs,
            interps: &fixed.interps,
            handles: HashMap::new(),
            strides: HashMap::new(),
            composite_strides: HashMap::new(),
            pending_slot_words: Vec::new(),
            pending_descriptor_phis: Vec::new(),
            #[cfg(test)]
            slot_word_composites_emitted: 0,
            #[cfg(test)]
            slot_word_loads_emitted: 0,
            #[cfg(test)]
            checked_heap_handles: 0,
            shifts: HashMap::new(),
            listed_shifts: HashMap::new(),
            constants: HashMap::new(),
            edges: HashMap::new(),
            exported: vec![false; p.blocks.len()],
            rpo: vec![usize::MAX; p.blocks.len()],
            tail: vec![None; p.blocks.len()],
            writes_uavs: fixed.writes_uavs,
            src0: None,
            console_lanes,
            split_lds,
            lds_meet,
            lds_left,
            lds_fences: lds_fences_at,
            lds_counts: [0; 2],
            lds_fence_count: 0,
            cs_group_size: match &x.native.io {
                StageIo::Cs(cs) => cs.threads[0]
                    .saturating_mul(cs.threads[1])
                    .saturating_mul(cs.threads[2]),
                _ => 0,
            },
            local: exchange.is_some() && LOCAL_WAVES.get(),
            local_ok: false,
            local_any: LOCAL_ANY.get(),
            uniform: match &exchange {
                Some((_, false, all)) if !LOCAL_WAVES.get() => lane_uniform(p, x.st, all),
                _ => HashSet::new(),
            },
            joined_alike_memo: std::cell::RefCell::new(HashMap::new()),
            split_join_needed: std::cell::Cell::new(false),
            alike: if exchange.as_ref().is_some_and(|e| !e.1) && !LOCAL_WAVES.get() { alike } else { None },
            batch_slots: if LOCAL_WAVES.get() { None } else { batch_slots },
            lane_batch: HashMap::new(),
            own_bits,
            exchange,
            exchange_extra,
            clane: None,
            pair: None,
            pair_extra: None,
            wave64_ballots: HashMap::new(),
            guard_depth: 0,
            halves,
            wave_base: None,
            reservation: None,
            flat: None,
            mesh_alloc,
            mesh_counts: None,
            mbcnt_lo_all: HashMap::new(),
            no_barrier,
            count_request,
            alloc_region,
            fence_only,
            half_outputs: &fixed.half_outputs,
            mask_data: match x.native.stage {
                HwStage::Cs => MaskData::Console,
                HwStage::Ps | HwStage::Vs => MaskData::Host,
                _ => MaskData::None,
            },
            mask_ok: false,
            ballots: FxHashMap::default(),
            balloting: HashSet::new(),
            def_block: &fixed.def_block,
            cur_ir: 0,
            cur_site: (0, 0),
            made_of,
            made: FxHashMap::default(),
            made_phis: Vec::new(),
            unguarded: false,
            cur_inst: 0,
            scalars,
            free: FxHashMap::default(),
            free_on: false,
            free_phis: Vec::new(),
            free_bits: HashSet::new(),
            sections: HashMap::new(),
            section_out: HashSet::new(),
            code_table: None,
            counters: HashMap::new(),
            wave_loops: HashSet::new(),
            latch_next: HashMap::new(),
            folds: HashMap::new(),
            fold_next: HashMap::new(),
            budget: None,
            budget_latches: Vec::new(),
            abort: None,
            rules: crate::emit::by_hash::current(),
            meets: Vec::new(),
            every: &fixed.every,
            quad_live: HashMap::new(),
            quad_live_on: HashSet::new(),
            quad_whole: None,
            quad_pos: None,
            quad_every: None,
            left: &fixed.left,
            inner: vec![None; p.blocks.len()],
            ways: Vec::new(),
            gone: HashMap::new(),
            ask,
            together,
            wavewise,
            gone_slot,
            gone_own: None,
            scan,
            bounds,
            span: None,
            live_guards: HashMap::new(),
            float_modes: &fixed.float_modes,
            float_mode: FloatMode::INITIAL,
            ieee,
            ray_queries: HashMap::new(),
            user_zero: None,
            user_zero_loading: false,
        }
    }

    /// The dword of the program's code at byte `byte` (a constant table
    /// the compiler appends to the code), as an internal constant array.
    // shortcut: an index outside the table reads its last dword (the
    // console would read whatever memory follows the code).
    pub(super) fn code_dword(&mut self, byte: V) -> Result<V, Why> {
        let (g, base, len) = match self.code_table {
            Some(t) => t,
            None => {
                let first = self
                    .x
                    .res
                    .scalar
                    .iter()
                    .map(|s| s.1)
                    .chain(self.x.res.descriptors.iter().flat_map(|d| {
                        d.source.leaves().into_iter().filter_map(|l| match l {
                            Source::Built { address, .. } => Some(*address),
                            _ => None,
                        })
                    }))
                    .filter(|a| a.param == CODE)
                    .map(|a| a.offset & !3)
                    .min()
                    .ok_or("a code table")?;
                // The table is what the compiler appends after the last
                // instruction. An address whose constant part lies lower
                // (the `s_getpc_b64` base with the table's offset in its
                // computed term) took the instructions in as well: 4432
                // and 4592 dwords for 77a7af30c430cd16 and d9978c76c746d809,
                // that now keep 165 and 158. The host keeps the array per
                // thread in local memory (NVIDIA: 17744 and 18384 bytes), and
                // that times the card's resident threads passes 2^32 bytes.
                let code_end = self
                    .x
                    .p
                    .blocks
                    .iter()
                    .flat_map(|b| b.insts.iter())
                    .map(|i| i.machine.offset + 4 * i.machine.words.len())
                    .max()
                    .unwrap_or(0) as u32;
                // (No bytes after the instructions: keep the old table.)
                let first = if (code_end as usize) < self.x.native.code.len() {
                    first.max(code_end & !3)
                } else {
                    first
                };
                let code = &self.x.native.code;
                let words: Vec<u32> = code
                    .get(first as usize..)
                    .ok_or("a code table past the code")?
                    .chunks(4)
                    .map(|c| {
                        let mut w = [0u8; 4];
                        w[..c.len()].copy_from_slice(c);
                        u32::from_le_bytes(w)
                    })
                    .collect();
                if words.is_empty() {
                    return Err("a code table past the code");
                }
                let elems: Vec<V> = words.iter().map(|&w| self.s.m.i32(w)).collect();
                let arr = self.s.m.array(words.len() as u32, self.s.t.i32);
                let init = self.s.m.aggregate(arr, &elems);
                let g = self.s.m.constant_global("code", init);
                let t = (g, first, words.len() as u32);
                self.code_table = Some(t);
                t
            }
        };
        let c = self.cur;
        let k = self.s.m.i32(base);
        let rel = self.s.m.bin(c, Bin::Sub, byte, k);
        let two = self.s.m.i32(2);
        let index = self.s.m.bin(c, Bin::LShr, rel, two);
        let last = self.s.m.i32(len - 1);
        let over = self.s.m.cmp(c, pred::IUGT, index, last);
        let index = self.s.m.select(c, over, last, index);
        let at = self.s.m.element(c, g, index);
        Ok(self.s.m.load(c, at))
    }

    /// One aligned raw SRV granule. Keep UAVs and offsets requiring a
    /// per-component clamp on the scalar path.
    pub(super) fn wide_root_load(&mut self, h: V, off: V, n: u32, proven: bool) -> Option<V> {
        if !(2..=4).contains(&n) || !proven
            || self.s.m.known_align(off, 12) < 16
            || !self.s.root_srvs.iter().any(|&(_, srv)| srv == h)
        {
            return None;
        }
        Some(self.s.raw_buffer_load_i32(self.cur, h, off, (1u8 << n) - 1, 4, true))
    }

    /// A global memory load (`global_load_*`): from the program's constant
    /// table, or from a root SRV at the address the title sets.
    pub(super) fn flat(&mut self, inst: &Inst, b: usize, i: usize) -> Result<(), Why> {
        let Fields::Flat { dst, .. } = &inst.fields else {
            unreachable!()
        };
        let name = inst.name();
        if self.scalar.get(&(b, i)).is_some_and(|a| a.param == MEMORY) {
            return self.memory_flat(inst, b, i);
        }
        let rest = name
            .strip_prefix("global_load_")
            .ok_or("a global memory write")?;
        let (n, sub) = match rest {
            "dword" => (1, None),
            "dwordx2" => (2, None),
            "dwordx3" => (3, None),
            "dwordx4" => (4, None),
            "ubyte" => (1, Some((8, false))),
            "sbyte" => (1, Some((8, true))),
            "ushort" => (1, Some((16, false))),
            "sshort" => (1, Some((16, true))),
            _ => return Err(name),
        };
        let a = *self
            .scalar
            .get(&(b, i))
            .ok_or("an untracked global address")?;
        let guard = self.guard(b, i)?;
        let Some(Operand::Vector { reg, .. }) = *dst else {
            return Err("a global load result");
        };
        let c = self.cur;
        let mut off = self.s.m.i32(a.offset);
        if let Some(d) = a.dynamic {
            let d = self.i32_of(d)?;
            off = self.s.m.bin(c, Bin::Add, off, d);
        }
        let bias = if a.param == CODE {
            None
        } else {
            self.root_bias(a.param)
        };
        let max_bias = if bias.is_some() { 15 } else { 0 };
        let max_step = if sub.is_some() { 0 } else { 4 * (n - 1) };
        // `root_bias` is at most 15 and `4 * k <= max_step`, so
        // `off <= 0x7fff_ffc0 - max_bias - max_step` guarantees every dword
        // byte offset stays `<= 0x7fff_ffc0`.
        let proven = self.s.m.known_u32_max(off, 12) <= 0x7fff_ffc0 - max_bias - max_step;
        let h = if a.param == CODE {
            None
        } else {
            let src = Source::Built {
                address: a,
                bits: 0,
                words: [0, 0],
            };
            if let Some(bias) = bias {
                off = self.s.m.bin(c, Bin::Add, off, bias);
            }
            Some(self.handle((b, i), &src, false, (11, 0))?)
        };
        if let Some(h) = h && sub.is_none()
            && let Some(r) = self.wide_root_load(h, off, n, proven)
        {
            for k in 0..n {
                let x = self.s.m.extract(c, r, k);
                self.write(inst, Reg::V(reg + k as u8), x, guard);
            }
            return Ok(());
        }
        let dword = |l: &mut Self, byte: V| -> Result<V, Why> {
            match h {
                None => l.code_dword(byte),
                Some(h) => {
                    let c = l.cur;
                    let r = l.s.raw_buffer_load_i32(c, h, byte, 1, 4, proven);
                    Ok(l.s.m.extract(c, r, 0))
                }
            }
        };
        for k in 0..n {
            let x = match sub {
                None => {
                    let four = self.s.m.i32(4 * k);
                    let at = self.s.m.bin(c, Bin::Add, off, four);
                    dword(self, at)?
                }
                Some((width, signed)) => {
                    // shortcut: the field is taken not to cross a dword.
                    let (not3, three) = (self.s.m.i32(!3), self.s.m.i32(3));
                    let at = self.s.m.bin(c, Bin::And, off, not3);
                    let w = dword(self, at)?;
                    let byte = self.s.m.bin(c, Bin::And, off, three);
                    let sh = self.s.m.bin(c, Bin::Shl, byte, three);
                    let x = self.s.m.bin(c, Bin::LShr, w, sh);
                    let left = self.s.m.i32(32 - width);
                    let x = self.s.m.bin(c, Bin::Shl, x, left);
                    self.s
                        .m
                        .bin(c, if signed { Bin::AShr } else { Bin::LShr }, x, left)
                }
            };
            self.write(inst, Reg::V(reg + k as u8), x, guard);
        }
        Ok(())
    }

    /// Finds the whole-wave sections and the values they leave.
    fn find_sections(&mut self) {
        let p = self.x.p;
        let mut inside: HashMap<Value, (usize, usize, usize)> = HashMap::new();
        for b in 0..p.blocks.len() {
            let mut found = crate::emit::wave::sections(p, b);
            // The section simulator follows lane arithmetic. Execute scalar
            // MODE updates and their consumers through the normal lowering.
            if !self.ieee.reads.is_empty() {
                found.retain(|&start, section| {
                    !(start + 1..section.end).any(|i| {
                        self.ieee.reads.contains(&(b, i))
                            || p.blocks[b].insts[i].write(Reg::ModeIeee).is_some_and(|v| self.ieee.runtime.contains(&v))
                    })
                });
            }
            for (&start, sec) in &found {
                for i in start + 1..sec.end {
                    for &(_, w) in &p.blocks[b].insts[i].writes {
                        inside.insert(w, (b, start, sec.end));
                    }
                }
            }
            if !found.is_empty() {
                self.sections.insert(b, found);
            }
        }
        if inside.is_empty() {
            return;
        }
        for (b, block) in p.blocks.iter().enumerate() {
            for phi in &block.phis {
                self.section_out
                    .extend(phi.args.iter().filter(|a| inside.contains_key(a)));
            }
            for (i, inst) in block.insts.iter().enumerate() {
                for &(_, r) in &inst.reads {
                    if let Some(&(sb, start, end)) = inside.get(&r)
                        && !(sb == b && i > start && i < end)
                    {
                        self.section_out.insert(r);
                    }
                }
            }
        }
    }

    /// An instruction inside a whole-wave section: the values that leave
    /// the section are made from what the simulation found them to be.
    fn section_inst(&mut self, b: usize, i: usize, start: usize) {
        const UNKNOWN: Why = "a whole-wave section step the simulation does not follow";
        let inst = &self.x.p.blocks[b].insts[i];
        for &(_, w) in &inst.writes {
            let val = if self.section_out.contains(&w) {
                let shape = self.sections[&b][&start].shapes.get(&w).copied();
                match shape.ok_or(UNKNOWN).and_then(|sh| self.shape(sh, w)) {
                    Ok(x) => Val::I32(x),
                    Err(why) => Val::Missing(why),
                }
            } else {
                Val::Missing(UNKNOWN)
            };
            self.vals.insert(w, val);
        }
    }

    /// Only the two tests of a minimum waterfall may read the result. The
    /// header exits on the identity and the back edge advances the lanes
    /// whose offered item equals the minimum. A value used as data (even
    /// through a phi) must keep its wave result for quad reads and derivatives.
    fn waterfall_minimum(&self, total: Value, item: Value) -> bool {
        const ZERO: Operand = Operand::Const(128);
        const IDENTITY: Operand = Operand::Const(193); // inline -1

        let b = self.cur_ir;
        let header = &self.x.p.blocks[b];
        let Exit::Branch { taken, not_taken: next } = header.exit else {
            return false;
        };
        let body = &self.x.p.blocks[next];
        if taken == b || taken == next || body.preds != [b] || body.exit != Exit::Jump(b)
            || self.readers.phis.contains_key(&total)
            || self.readers.insts.get(&total).is_none_or(|uses| uses.len() != 2)
        {
            return false;
        }
        let [.., done, branch] = &header.insts[..] else { return false };
        let [matches, step, advance, back] = &body.insts[..] else { return false };
        if done.name() != "s_cmp_eq_u32" || branch.name() != "s_cbranch_scc1"
            || matches.name() != "v_cmp_eq_u32" || step.name() != "v_cndmask_b32"
            || advance.name() != "v_add_nc_u32" || back.name() != "s_branch"
        {
            return false;
        }
        let Fields::Sop { src, .. } = &done.fields else { return false };
        let [Operand::Scalar { code, .. }, IDENTITY] = src[..] else { return false };
        let plain = |inst: &Inst| match &inst.fields {
            Fields::Valu(v) if v.dpp.is_none() && v.sdwa.is_none() && v.abs == 0
                && v.neg == 0 && !v.clamp && v.omod == 0 => Some(v.src),
            _ => None,
        };
        let (Some(eq), Some(delta), Some(add)) = (plain(matches), plain(step), plain(advance)) else {
            return false;
        };
        let [Operand::Scalar { code: min, .. }, Operand::Vector { reg, .. }] = eq[..] else {
            return false;
        };
        let [ZERO, Operand::Vector { reg: one, .. }, Operand::Scalar { code: mask, .. }] = delta[..] else {
            return false;
        };
        let [Operand::Vector { reg: cursor, .. }, Operand::Vector { reg: inc, .. }] = add[..] else {
            return false;
        };
        // The two readers must compare this very reduction, and the item
        // comparison must select the increment, with no lane permutation.
        if done.read(Reg::S(code)) != Some(total)
            || matches.read(Reg::S(min)) != Some(total)
            || matches.read(Reg::V(reg)) != Some(item)
            || matches.writes.first().map(|w| w.0) != Some(Reg::S(mask))
            || step.write(Reg::V(inc)).is_none()
        {
            return false;
        }
        let Some(Val::I32(unit)) = step.read(Reg::V(one)).and_then(|v| self.vals.get(&v)) else {
            return false;
        };
        if self.s.m.int_value(*unit) != Some(1) {
            return false;
        }

        // Close the cycle: cursor += (minimum == item), and the same
        // cursor (or the identity when exhausted) is offered next time.
        let Some(counter) = advance.read(Reg::V(cursor)) else { return false };
        let Some(&(block, i)) = self.phi_at.get(&counter) else { return false };
        let Some(edge) = header.preds.iter().position(|&pred| pred == next) else { return false };
        if block != b || advance.write(Reg::V(cursor)) != Some(header.phis[i].args[edge]) {
            return false;
        }
        header.insts.iter().rev().any(|inst| {
            inst.write(Reg::V(reg)) == Some(item)
                && inst.name() == "v_cndmask_b32"
                && plain(inst).is_some_and(|args| matches!(args[..],
                    [IDENTITY, Operand::Vector { reg, .. }, _]
                        if inst.read(Reg::V(reg)) == Some(counter)))
        })
    }

    /// A value a whole-wave section leaves, as DXIL wave operations over the
    /// host's active lanes: the console's result with console lanes; on
    /// another wave size, what the HLSL wave operation the console compiler
    /// expanded gives on that wave.
    ///
    /// `result` identifies reductions used only to steer a loop: a wave OR
    /// over each lane's own bits ([`crate::emit::own_bits`]) or a waterfall minimum.
    fn shape(&mut self, shape: crate::emit::wave::Shape, result: Value) -> Result<V, Why> {
        use crate::emit::wave::{Op, Shape};
        let (op, src, mask, ident, prefix) = match shape {
            Shape::K(k) => return Ok(self.s.m.i32(k)),
            Shape::Value(v) => return self.i32_of(v),
            Shape::Active(op, src, mask, ident) => (op, src, mask, ident, None),
            Shape::ActiveF64(lo, hi, mask, high) => {
                return self.active_f64_sum(lo, hi, mask, high);
            }
            Shape::Masked(src, mask, ident) => {
                let c = self.cur;
                let &m = self
                    .x
                    .st
                    .masks
                    .get(&mask)
                    .ok_or("a wave reduction's untracked mask")?;
                let on = self.boolean(m, c)?;
                let x = self.i32_of(src)?;
                let id = self.s.m.i32(ident);
                return Ok(self.s.m.select(c, on, x, id));
            }
            Shape::Prefix(op, src, mask, ident, inclusive) => {
                (op, src, mask, ident, Some(inclusive))
            }
        };
        // Mesh: no host wave size can be declared, so a reduction is over this host wave
        // only. A minimum or maximum is taken that way: the compiler's "next distinct
        // value" loop (the wave's minimum, then the lanes that hold it) serves every
        // lane however the lanes are divided into waves. A sum, a bit reduction or a
        // prefix would be of part of a console wave: still refused.
        if self.mask_data == MaskData::None
            && (prefix.is_some()
                || !matches!(
                    op,
                    Op::MinU | Op::MaxU | Op::MinI | Op::MaxI | Op::MinF | Op::MaxF
                ))
        {
            return Err("a wave reduction in a mesh shader");
        }
        let c = self.cur;
        let &m = self
            .x
            .st
            .masks
            .get(&mask)
            .ok_or("a wave reduction's untracked mask")?;
        let on = self.boolean(m, c)?;
        let x = self.i32_of(src)?;
        let id = self.s.m.i32(ident);
        let x = self.s.m.select(c, on, x, id);
        self.s.flags |= flags::WAVE_OPS;
        if op == Op::AddH {
            return match prefix {
                Some(_) => Err("a wave prefix of an operation other than a sum"),
                None => self.half_sum(x),
            };
        }
        // by hash (`by_hash::GROUP_SCANS`): over the console's wave through LDS
        if self.scans(self.cur_ir) && (prefix.is_none() || matches!(op, Op::AddU | Op::AddF)) {
            return Ok(self.lds_reduction(op, x, prefix, ident));
        }
        let float = matches!(op, Op::AddF | Op::MinF | Op::MaxF);
        let (i32t, f32t) = (self.s.t.i32, self.s.t.f32);
        let arg = if float { self.as_float(x) } else { x };
        let ty = if float { f32t } else { i32t };
        let sfx = if float { "f32" } else { "i32" };
        let r = match (op, prefix) {
            (Op::AddU | Op::AddF, Some(inclusive)) => {
                let (k0, k1) = (self.s.m.i8(0), self.s.m.i8(1));
                let r = self.s.op(
                    c,
                    &format!("wavePrefixOp.{sfx}"),
                    Attr::NoUnwind,
                    ty,
                    121,
                    &[arg, k0, k1],
                );
                if inclusive {
                    self.s.m.bin(c, Bin::Add, r, arg)
                } else {
                    r
                }
            }
            (_, Some(_)) => return Err("a wave prefix of an operation other than a sum"),
            (Op::Or | Op::And | Op::Xor, None) => {
                let k = self.s.m.i8(match op {
                    Op::And => 0,
                    Op::Or => 1,
                    _ => 2,
                });
                self.s
                    .op(c, "waveActiveBit.i32", Attr::NoUnwind, i32t, 120, &[arg, k])
            }
            (_, None) => {
                let (code, unsigned) = match op {
                    Op::AddU => (0, 1),
                    Op::AddF => (0, 0),
                    Op::MinU => (2, 1),
                    Op::MaxU => (3, 1),
                    Op::MinI | Op::MinF => (2, 0),
                    _ => (3, 0),
                };
                let (k, u) = (self.s.m.i8(code), self.s.m.i8(unsigned));
                self.s.op(
                    c,
                    &format!("waveActiveOp.{sfx}"),
                    Attr::NoUnwind,
                    ty,
                    119,
                    &[arg, k, u],
                )
            }
        };
        // two host waves of 32 hold the console's 64 lanes: their results combine
        let r = if self.local || self.exchange.as_ref().is_some_and(|e| e.1) {
            // this host wave's own result (and prefix): each wave on its own, or a group of
            // 32 threads or fewer, which one host wave holds whole (combining with the 0 a
            // missing half "gives" broke AND, MIN and signed MAX)
            r
        } else if prefix.is_none() && op == Op::Or && self.own_bits.totals.contains(&result)
            && !self.all_lanes(self.cur_ir)
        {
            // each thread walks the bits of this value and works only at its own, which the
            // host wave's OR holds: the same run as with the console wave's OR
            r
        } else if self.exchange.is_some() {
            if !self.all_lanes(self.cur_ir) {
                need(self.cur_ir);
                return Err("a wave reduction where not every lane runs");
            }
            let bits = |l: &mut Self, v: V| if float { l.as_int(v) } else { v };
            let back = |l: &mut Self, v: V| if float { l.as_float(v) } else { v };
            match prefix {
                Some(_) => {
                    // the upper half adds the lower half's total to its prefix
                    let (k0, ku) = (self.s.m.i8(0), self.s.m.i8(u8::from(!float)));
                    let total = self.s.op(c, &format!("waveActiveOp.{sfx}"), Attr::NoUnwind, ty, 119, &[arg, k0, ku]);
                    let tb = bits(self, total);
                    let c = self.cur;
                    let (lo, _) = self.exchange_halves(c, tb);
                    let lo = back(self, lo);
                    let cl = self.console_lane();
                    let k32 = self.s.m.i32(32);
                    let upper = self.s.m.cmp(c, pred::IUGE, cl, k32);
                    let zero = if float { self.s.m.f32(0) } else { self.s.m.i32(0) };
                    let add = self.s.m.select(c, upper, lo, zero);
                    self.s.m.bin(c, Bin::Add, r, add)
                }
                None => {
                    let rb = bits(self, r);
                    let c = self.cur;
                    let (lo, hi) = self.exchange_halves(c, rb);
                    let (lo, hi) = (back(self, lo), back(self, hi));
                    match op {
                        Op::AddU | Op::AddF => self.s.m.bin(c, Bin::Add, lo, hi),
                        Op::Or => self.s.m.bin(c, Bin::Or, lo, hi),
                        Op::And => self.s.m.bin(c, Bin::And, lo, hi),
                        Op::Xor => self.s.m.bin(c, Bin::Xor, lo, hi),
                        _ => {
                            // FMax 35, FMin 36, IMax 37, IMin 38, UMax 39, UMin 40
                            let code = match op {
                                Op::MaxF => 35,
                                Op::MinF => 36,
                                Op::MinU => 40,
                                Op::MaxU => 39,
                                Op::MinI => 38,
                                _ => 37,
                            };
                            self.s.op(c, &format!("binary.{sfx}"), Attr::ReadNone, ty, code, &[lo, hi])
                        }
                    }
                }
            }
        } else {
            r
        };
        let r = if float { self.as_int(r) } else { r };
        // Whole-quad mode gives helpers the console's reduction result, but SM 6.6
        // leaves it undefined. A helper left alone in a minimum waterfall may then
        // neither match the next item nor see the identity. Its own masked operand
        // lets it advance or leave while live lanes keep the wave result.
        Ok(if self.s.pixel && prefix.is_none() && op == Op::MinU
            && self.waterfall_minimum(result, src)
        {
            self.helper_reads_own(x, r)
        } else {
            r
        })
    }

    /// `WaveActiveSum` of 64-bit floats (`f64(lo, hi)` in active lanes, `+0.0` elsewhere),
    /// returning the low (`!high`) or high (`high`) 32-bit word.
    fn active_f64_sum(
        &mut self,
        lo: Value,
        hi: Value,
        mask: Value,
        high: bool,
    ) -> Result<V, Why> {
        if self.mask_data == MaskData::None {
            return Err("a wave reduction in a mesh shader");
        }
        let c = self.cur;
        let &m = self
            .x
            .st
            .masks
            .get(&mask)
            .ok_or("a wave reduction's untracked mask")?;
        let on = self.boolean(m, c)?;
        let lo = self.i32_of(lo)?;
        let hi = self.i32_of(hi)?;
        let z = self.s.m.i32(0);
        let lo = self.s.m.select(c, on, lo, z);
        let hi = self.s.m.select(c, on, hi, z);
        self.s.flags |= flags::WAVE_OPS | flags::DOUBLES;
        let f64t = self.s.m.double();
        let i32t = self.s.t.i32;
        let split_ty = self
            .s
            .m
            .named_struct("dx.types.splitdouble", vec![i32t, i32t]);
        let arg = self
            .s
            .op(c, "makeDouble.f64", Attr::ReadNone, f64t, 101, &[lo, hi]);
        let (k0, k0b) = (self.s.m.i8(0), self.s.m.i8(0));
        let sum = self
            .s
            .op(c, "waveActiveOp.f64", Attr::NoUnwind, f64t, 119, &[arg, k0, k0b]);
        let split = self
            .s
            .op(c, "splitDouble.f64", Attr::ReadNone, split_ty, 102, &[sum]);
        let mut r_lo = self.s.m.extract(c, split, 0);
        let mut r_hi = self.s.m.extract(c, split, 1);
        if self.exchange.is_some() {
            if !self.all_lanes(self.cur_ir) {
                need(self.cur_ir);
                return Err("a wave reduction where not every lane runs");
            }
            let ((lo0, lo1), (hi0, hi1)) = self.exchange_halves_pair(self.cur, r_lo, r_hi);
            let c = self.cur;
            let d0 = self
                .s
                .op(c, "makeDouble.f64", Attr::ReadNone, f64t, 101, &[lo0, hi0]);
            let d1 = self
                .s
                .op(c, "makeDouble.f64", Attr::ReadNone, f64t, 101, &[lo1, hi1]);
            let total = self.s.m.bin(c, Bin::Add, d0, d1);
            let split = self
                .s
                .op(c, "splitDouble.f64", Attr::ReadNone, split_ty, 102, &[total]);
            r_lo = self.s.m.extract(c, split, 0);
            r_hi = self.s.m.extract(c, split, 1);
        }
        Ok(if high { r_hi } else { r_lo })
    }

    /// A store through the typed UAV handle `h` that writes nothing (to the last index there
    /// is, past every view: the host drops it), so the handle counts as written as well as
    /// read. dxil-spirv declares a heap UAV handle only read as a view of its own marked
    /// NonWritable, and Mesa then takes its loads as free to reorder and cache: RADV leaves
    /// them in the CU's cache across a group barrier, and they miss what the group's waves on
    /// the WGP's other CU wrote through the handles that store (`Shader::coherent_views`).
    pub(super) fn written_too(&mut self, c: usize, h: V, float: bool) {
        let iu = self.s.m.undef(self.s.t.i32);
        let past = self.s.m.i32(u32::MAX);
        let zero = self.s.m.i32(0);
        let zero = if float { self.as_float(zero) } else { zero };
        let mask = self.s.m.i8(0xF);
        let void = self.s.t.void;
        let name = if float { "bufferStore.f32" } else { "bufferStore.i32" };
        self.s.op(c, name, Attr::NoUnwind, void, 69, &[h, past, iu, zero, zero, zero, zero, mask]);
    }

    /// The sum of two 16-bit floats (the low halves of `a` and `b`) as the console's
    /// `v_add_f16` gives it: added in f32 and rounded to 16 bits as MODE says there
    /// ([`Self::f16_narrow`]).
    fn add_halves(&mut self, a: V, b: V) -> V {
        let c = self.cur;
        let low = self.s.m.i32(0xFFFF);
        let wide = |l: &mut Self, x: V| {
            let h = l.s.m.bin(c, Bin::And, x, low);
            l.f16_to_f32(h)
        };
        let (fa, fb) = (wide(self, a), wide(self, b));
        let f = self.s.m.bin(c, Bin::Add, fa, fb);
        self.f16_narrow(f)
    }

    /// `WaveActiveSum` of 16-bit floats (`x`: each lane's term in its low half, +0 in the
    /// lanes outside the mask), bit for bit as the console adds it: every addition rounds to
    /// 16 bits, so the order counts, and the compiler's is the balanced tree over the lanes
    /// in their order (lanes 2k and 2k+1, then pairs, ... then the wave's two halves;
    /// [`crate::emit::wave::buddies`]). Each lane adds its partner's partial sum, read from the
    /// lane whose number differs in one bit, step by step; two host waves of 32 then exchange
    /// their halves' sums for the last addition. The high half of the result is lane 0's,
    /// which no `v_add_f16` writes.
    /// On a host wave of 64 lanes where not every lane runs, the lanes that are elsewhere
    /// count as the console's do (it masks them to +0): a partner's partial sum is read from
    /// the first lane there is of the partner's run of lanes, and is +0 without one. Two host
    /// waves of 32 can only exchange where every lane runs: refused elsewhere, in a thread
    /// group that does not fill its waves, and for each half-wave on its own (half a sum is
    /// no sum).
    fn half_sum(&mut self, x: V) -> Result<V, Why> {
        const WHERE: Why = "a wave sum of 16-bit floats where not every lane runs";
        let threads = self
            .s
            .threads
            .ok_or("a wave sum of 16-bit floats outside compute")?;
        if threads.iter().product::<u32>() % 64 != 0 {
            return Err("a wave sum of 16-bit floats in a wave that is not full");
        }
        if self.local {
            return Err("a wave sum of 16-bit floats in a half-wave");
        }
        // two host waves of 32 that exchange, or one host wave of 64 lanes
        let halves = match (&self.exchange, self.s.wave_size) {
            (Some((_, false, _)), _) => true,
            (None, Some(64)) if self.x.p.wave64 => false,
            _ => return Err("a wave sum of 16-bit floats on these waves"),
        };
        let every = if halves {
            self.all_lanes(self.cur_ir)
        } else {
            all_lane_blocks(self.x.st).is_some_and(|all| all.get(self.cur_ir).copied().unwrap_or(false))
        };
        if !every && halves {
            need(self.cur_ir);
            return Err(WHERE);
        }
        let c = self.cur;
        let i32t = self.s.t.i32;
        let lane = self
            .s
            .op(c, "waveGetLaneIndex", Attr::ReadOnly, i32t, 111, &[]);
        let (high, low, zero) = (
            self.s.m.i32(0xFFFF_0000),
            self.s.m.i32(0xFFFF),
            self.s.m.i32(0),
        );
        // the lanes that are here, when not all are
        let here = (!every).then(|| {
            self.s.flags |= flags::WAVE_OPS;
            let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
            let yes = self.s.m.bool(true);
            let r = self
                .s
                .op(c, "waveActiveBallot", Attr::NoUnwind, four, 116, &[yes]);
            (self.s.m.extract(c, r, 0), self.s.m.extract(c, r, 1))
        });
        // `v` of the first lane here of the `n` (a power of two) lanes from `base`: +0 of none
        let first_of = |l: &mut Self, v: V, base: V, n: u32| {
            let Some((lo, hi)) = here else {
                return l.read_lane(v, base);
            };
            let (k31, k32) = (l.s.m.i32(31), l.s.m.i32(32));
            let lower = l.s.m.cmp(c, pred::IULT, base, k32);
            let word = l.s.m.select(c, lower, lo, hi);
            let shift = l.s.m.bin(c, Bin::And, base, k31);
            let word = l.s.m.bin(c, Bin::LShr, word, shift);
            let run = l.s.m.i32(u32::MAX >> (32 - n));
            let word = l.s.m.bin(c, Bin::And, word, run);
            let any = l.s.m.cmp(c, pred::NE, word, zero);
            let nth =
                l.s.op(c, "unaryBits.i32", Attr::ReadNone, i32t, 32, &[word]);
            let from = l.s.m.bin(c, Bin::Add, base, nth);
            // (no lane there: this one, which is here; the read is not used)
            let from = l.s.m.select(c, any, from, lane);
            let got = l.read_lane(v, from);
            l.s.m.select(c, any, got, zero)
        };
        let mut sum = x;
        for step in 0..if halves { 5 } else { 6 } {
            let bit = self.s.m.i32(1 << step);
            let mut partner = self.s.m.bin(c, Bin::Xor, lane, bit);
            if !every {
                let run = self.s.m.i32(!((1 << step) - 1));
                partner = self.s.m.bin(c, Bin::And, partner, run);
            }
            let theirs = first_of(self, sum, partner, 1 << step);
            sum = self.add_halves(sum, theirs);
        }
        let first = first_of(self, x, zero, 1);
        let first = self.s.m.bin(c, Bin::And, first, high);
        let sum = self.s.m.bin(c, Bin::And, sum, low);
        let mine = self.s.m.bin(c, Bin::Or, first, sum);
        if !halves {
            return Ok(mine);
        }
        let (lo, hi) = self.exchange_halves(c, mine);
        let c = self.cur;
        let total = self.add_halves(lo, hi);
        let total = self.s.m.bin(c, Bin::And, total, low);
        let first = self.s.m.bin(c, Bin::And, lo, high);
        Ok(self.s.m.bin(c, Bin::Or, first, total))
    }

    pub(super) fn run(mut self) -> Result<Lowered, Stop> {
        #[cfg(test)]
        crate::emit::shader::HEAP_HANDLES.with(|h| h.borrow_mut().clear());
        let p = self.x.p;
        // Host lanes must not select MODE or its scalar sources separately.
        // An exact read also cannot use a program that has already left out an EXEC skip.
        if !self.ieee.reads.is_empty()
            && (self.local || ieee_lane_branches(self.x.st).next().is_some()
                || p.blocks.iter().any(|block| {
                    matches!(block.exit, Exit::Jump(_))
                        && block.insts.last().is_some_and(|inst| inst.name() == "s_cbranch_execz")
                }))
        {
            return Err(unsupported(0, IEEE_WAVE));
        }
        self.halves_only = self.places_read_as_halves();
        let order = crate::ir::reverse_postorder(&p.blocks);
        for (n, &b) in order.iter().enumerate() {
            self.rpo[b] = n;
        }
        for (n, &b) in order.iter().enumerate() {
            self.block[b] = Some(if n == 0 {
                self.s.entry
            } else {
                self.s.m.new_block()
            });
        }
        // Loop headers count iterations (`LOOP_LIMIT`), but those of loops
        // that count to a literal (`crate::emit::counted`): they end by what
        // the code states.
        let mut counted = None;
        for &b in &order {
            let back = |q: usize| self.block[q].is_some() && self.rpo[b] <= self.rpo[q];
            let header = p.blocks[b].preds.iter().any(|&q| back(q))
                && counted.get_or_insert_with(|| crate::emit::counted::Counted::new(p)).passes(b, back).is_none();
            if header {
                let blk = self.block[b].expect("reachable");
                let phi = self.s.m.phi(blk, self.s.t.i32);
                self.counters.insert(b, (phi, Vec::new()));
            }
        }
        // by hash (`by_hash::GROUP_SCANS`): a loop with one exit test takes its limit there
        if crate::emit::by_hash::current_lowering().group_scans
            && self.s.threads.is_some()
            && self.s.mesh.is_none()
            && !self.s.pixel
            && !crate::emit::loop_report()
        {
            let mut headers: Vec<usize> = self.counters.keys().copied().collect();
            headers.sort_unstable();
            self.folds = guard_exits(self.x.st, &self.rpo, &headers);
        }
        if !self.left.is_empty() {
            // the innermost region around each block is that of the branch lowered last
            // (every region lies behind its branch, `ir::unfit`)
            for (k, site) in self.left.iter().enumerate() {
                for b in (0..p.blocks.len()).filter(|&b| site.region[b]) {
                    let later = |o: usize| self.rpo[self.left[o].block] < self.rpo[site.block];
                    if self.rpo[site.block] != usize::MAX && self.inner[b].is_none_or(later) {
                        self.inner[b] = Some(k);
                    }
                }
            }
            self.ways = crate::ir::ways(p);
        }
        self.cur = self.s.entry;
        self.find_sections();
        // loops that hold a whole-wave section (`wave_loops`), by the sections found once above
        if !self.sections.is_empty() {
            let headers: Vec<usize> = self.counters.keys().copied().collect();
            for b in headers {
                let back = |q: usize| self.block[q].is_some() && self.rpo[b] <= self.rpo[q];
                let reachable = |q: usize| self.block[q].is_some();
                if super::flow::loop_body(&p.blocks, b, back, reachable).iter().any(|q| self.sections.contains_key(q)) {
                    self.wave_loops.insert(b);
                }
            }
        }
        if let Some((b, Some(mut idx))) = self.mesh_alloc.as_ref().map(|p| p.alloc_at) {
            // Never let a whole-wave section skip silently disable M1: advance `idx`
            // past any skipped section `(start, sec.end)` containing `idx`.
            if let Some(secs) = self.sections.get(&b) {
                while let Some(end) = secs
                    .iter()
                    .find_map(|(&start, sec)| (idx > start && idx < sec.end).then_some(sec.end))
                {
                    idx = end;
                }
            }
            let crossed_exp = p.blocks[b]
                .insts
                .iter()
                .enumerate()
                .any(|(ei, inst)| ei < idx && matches!(inst.fields, Fields::Exp { .. }));
            if crossed_exp {
                self.mesh_alloc = None;
            } else if let Some(plan) = &mut self.mesh_alloc {
                plan.alloc_at = if idx < p.blocks[b].insts.len() {
                    (b, Some(idx))
                } else {
                    (b, None)
                };
            }
        }
        self.inputs()?;
        if self.s.pixel && QUAD_MASK.get() {
            let position = self.s.inputs.iter().position(|e| e.kind == 3).expect("declared in `Lower::new`");
            let mask = self.host_word(RootType::Other(crate::emit::shader::USER_QUAD_MASK), 0, 0);
            let entry = self.s.entry;
            self.s.kill_by_quad_mask(entry, position, mask);
        }
        if let Some(mesh) = self.s.mesh {
            let mesh = self.mesh_validate_and_clamp(mesh).map_err(|w| unsupported(0, w))?;
            if self.mesh_alloc.is_none() {
                self.mesh_prologue(mesh);
                self.block[order[0]] = Some(self.cur);
            }
        }
        for &b in &order {
            self.cur = self.block[b].expect("reachable");
            self.cur_ir = b;
            let preds: Vec<usize> = p.blocks[b]
                .preds
                .iter()
                .copied()
                .filter(|&q| self.block[q].is_some())
                .collect();
            self.exported[b] = !preds.is_empty() && preds.iter().all(|&q| self.exported_out(q));
            for (i, phi) in p.blocks[b].phis.iter().enumerate() {
                let val = match phi.reg {
                    Reg::S(c) if c == EXEC || c == EXEC + 1 => Val::Missing("a lane mask"),
                    _ if self.bad.contains_key(&phi.value) => Val::Missing(self.bad[&phi.value]),
                    Reg::ModeIeee if !self.ieee.runtime.contains(&phi.value) => continue,
                    Reg::Scc => {
                        let v = self.s.m.phi(self.cur, self.s.t.i1);
                        self.data_phis.push((v, b, i));
                        Val::Bit(v)
                    }
                    _ => {
                        let v = self.s.m.phi(self.cur, self.s.t.i32);
                        self.data_phis.push((v, b, i));
                        Val::I32(v)
                    }
                };
                if self.made_of.makes.contains(&phi.value) {
                    // a join of values made of scalars: the join of their numbers
                    let m = self.s.m.phi(self.cur, self.s.t.i32);
                    self.made_phis.push((m, b, i));
                    self.made.insert(phi.value, m);
                }
                self.vals.insert(phi.value, val);
                // a join of values made of scalars: what the scalars made, joined alike
                if self.scalars.needed.contains(&phi.value) && !self.bad.contains_key(&phi.value) {
                    let v = self.s.m.phi(self.cur, self.s.t.i32);
                    self.free_phis.push((v, b, i));
                    self.free.insert(phi.value, v);
                }
            }
            if self.lds_meet.as_ref().is_some_and(|(_, meet)| meet[b].start) {
                let left = self.lds_left.start.get(b).copied().unwrap_or(false);
                self.lds_counts[usize::from(left)] += 1;
                if !left {
                    self.lds_meeting();
                }
            }
            let mut i = 0;
            self.float_mode = self.float_modes[b];
            while i < p.blocks[b].insts.len() {
                if self
                    .mesh_alloc
                    .as_ref()
                    .is_some_and(|plan| plan.alloc_at == (b, Some(i)))
                {
                    self.close_span();
                    let plan = self.mesh_alloc.clone().expect("checked");
                    let offset = p.blocks[b].insts[i].machine.offset;
                    self.emit_mesh_alloc(&plan)
                        .map_err(|w| unsupported(offset, w))?;
                }
                let run = self.float_atomic_run(b, i);
                self.inst(b, i, run)?;
                // Grouped atomics have no register writes or mode changes.
                i += run - 1;
                self.float_mode = self.float_mode.after(&p.blocks[b].insts[i]);
                if let Some(end) = self.sections.get(&b).and_then(|s| s.get(&i)).map(|s| s.end) {
                    self.close_span();
                    for j in i + 1..end {
                        self.section_inst(b, j, i);
                        self.float_mode = self.float_mode.after(&p.blocks[b].insts[j]);
                    }
                    i = end;
                    continue;
                }
                i += 1;
            }
            self.close_span();
            if self
                .mesh_alloc
                .as_ref()
                .is_some_and(|plan| plan.alloc_at == (b, None))
            {
                let plan = self.mesh_alloc.clone().expect("checked");
                let offset = p.blocks[b]
                    .insts
                    .last()
                    .map_or(p.blocks[b].offset, |inst| inst.machine.offset);
                self.emit_mesh_alloc(&plan)
                    .map_err(|w| unsupported(offset, w))?;
            }
            self.mask_ok = self.mask_data == MaskData::Console;
            if self.lds_meet.as_ref().is_some_and(|(_, meet)| meet[b].exit) {
                let left = self.lds_left.exit.get(b).copied().unwrap_or(false);
                self.lds_counts[usize::from(left)] += 1;
                if !left {
                    self.lds_meeting();
                }
            }
            self.tail[b] = Some(self.cur);
            self.exit(b)?;
        }
        debug_assert!(self.mesh_alloc.is_none() || self.mesh_counts.is_some());
        if self.split_join_needed.get() {
            return Err(unsupported(0, LANE_MASK));
        }
        self.fill_phis()?;
        self.settle_left()?;
        // A join made after the joins were filled would go out with no edge, which the host's
        // converter faults on: the program is refused instead.
        if !(self.pending_masks.is_empty()
            && self.made_phis.is_empty()
            && self.data_phis.is_empty()
            && self.free_phis.is_empty()
            && self.pending_slot_words.is_empty()
            && self.pending_descriptor_phis.is_empty())
        {
            return Err(unsupported(0, "a join made after the joins were filled"));
        }
        // A group barrier a lane can reach after a back edge that spends from the loop budget:
        // lowered again without the budget ([`crate::emit::loop_budget`], its scope).
        if self.budget_reaches_barrier() {
            return Err(Stop::Fail(crate::emit::loop_budget::REACHES_BARRIER));
        }
        if LANE_PAIRS.get() {
            debug_assert!(
                self.halves.is_none() && self.reservation.is_none(),
                "halves wave counter reservation cannot coexist with lane_pairs"
            );
            self.s.pair_lanes(MEETING_MODE).map_err(|w| unsupported(0, w))?;
        } else if let Some((ptr, old, reserve)) = self.reservation {
            // (only thread zero clears the counter, only reserving waves add to it)
            self.s.m.guard_wave_counter(ptr, old, reserve).map_err(|w| unsupported(0, w))?;
        }
        // (a console wave as two host waves that meet in a loop each lane leaves on its own:
        // [`take_loop_barriers`])
        if self.halves.is_some()
            && !self.meets.is_empty()
            && let Some(loops) = own_loop_blocks(self.x.st)
            && self.meets.iter().any(|&b| loops.get(b) == Some(&true))
        {
            LOOP_BARRIERS.set(true);
        }
        // CS_Visibility (369cbe906ea72764) uses separate shared counters for sort keys and
        // base offsets. Keep the same lane order at both by pairing this form.
        // Exempt returning LDS atomics only when their byte address is provably
        // lane-private (injective over all 64 lanes of `threads` with >= 4-byte stride).
        let split_lds_atomics = self.halves.is_some()
            && self.split_lds
            && crate::emit::one_console_wave(self.x.native)
            && super::has_two_shared_returning_lds_atomics(
                self.x.p,
                &self.x.io.inputs,
                self.s.threads.unwrap_or([64, 1, 1]),
            );
        let user_data = self.user_reads.values().copied().collect();
        self.s.samplers = self.samplers.len() as u32;
        let root_cbvs = self.s.root_cbvs.iter().map(|r| r.0).collect();
        let root_srvs = self.s.root_srvs.iter().map(|r| r.0).collect();
        let root_uavs = self.s.root_uavs.iter().map(|r| r.0).collect();
        let cmp_samplers = self.s.cmp_samplers;
        let wave_size = self.s.wave_size;
        #[cfg(all(test, windows))]
        let typed_buffer_accesses = self.s.m.typed_buffer_accesses()
            .map(|(name, props, mask)| (name.to_owned(), props, mask))
            .collect();
        #[cfg(test)]
        let user_rows = self.user_data.map_or_else(Vec::new, |h| self.s.m.cbuffer_rows(h));
        #[cfg(test)]
        let barrier_modes = self.s.m.barrier_modes();
        #[cfg(all(test, windows))]
        let blocks_and_phis = self.s.m.blocks_and_phis();
        let dxil = {
            let _zone = palmline_tracy::zone!("shader: write DXIL");
            // (every read known: unused packed inputs follow their register's live mode)
            if self.x.native.stage == HwStage::Ps {
                super::match_unused_interpolation(&mut self.s.inputs);
            }
            self.s.finish_stage().map_err(|why| unsupported(0, why))?
        };
        Ok(Lowered {
            #[cfg(all(test, windows))]
            blocks_and_phis,
            #[cfg(all(test, windows))]
            typed_buffer_accesses,
            #[cfg(test)]
            user_rows,
            #[cfg(test)]
            slot_word_composites_emitted: self.slot_word_composites_emitted,
            #[cfg(test)]
            slot_word_loads_emitted: self.slot_word_loads_emitted,
            #[cfg(test)]
            barrier_modes,
            #[cfg(test)]
            checked_heap_handles: self.checked_heap_handles,
            wave_size,
            cmp_samplers,
            root_cbvs,
            root_srvs,
            root_uavs,
            half_views: std::mem::take(&mut self.half_views).into_iter().collect(),
            half_accesses: self.half_accesses,
            lds_meetings: self.lds_counts,
            split_lds_atomics,
            lds_fences: self.lds_fence_count,
            cs_group_size: self.cs_group_size,
            constant_reads: self.constant_reads.iter().map(|(&(slot, dword), &(end, computed))| (slot, dword, end, computed)).collect(),
            slot_views: std::mem::take(&mut self.slot_entries).into_iter().collect(),
            dxil,
            user_data,
            samplers: self.samplers,
        })
    }
}
