//! Descriptors: where a resource's descriptor comes from, handles, heaps and their slots.

use std::collections::HashSet;

use crate::emit::bitcode::{Attr, Bin, V, pred};
use crate::gfx10::{Fields, NULL, Operand};
use crate::ir::{Inst, Program, Reg, Value};
use crate::native::{ResourceType, RootType, StageIo, UsedResource};
use crate::resource::{Site, Source};

use super::{Lower, Val, Why};
use super::lane_analysis::{SPLIT_JOINS, all_lane_blocks, need};
use super::switches::{LANE_PAIRS, LOCAL_WAVES, MEASURED, ONLY_DATA, host_uses_wave32};
use crate::emit::shader::flags;
use super::PendingSlotWord;
use super::PendingSlotWordArgs;
use super::PendingSlotWordArgsRef;
use super::SlotWordKey;
use super::UniformJoins;
use super::plain_wave_form;
use super::used_kind_of_leaf;

impl<'a> Lower<'a> {
    /// A descriptor load (`s_load_dword*` from a table or heap) whose dwords
    /// the code also reads as numbers: the console compiler computes sizes
    /// from descriptor bits (an image's width, height, depth, levels; a
    /// buffer's record count) instead of querying them. Those fields are
    /// rebuilt from the host view's dimensions in the GFX10 layout (image
    /// dword 1 bits 30-31 and dword 2 bits 0-13 width - 1, dword 2 bits
    /// 14-29 height - 1, dword 3 identity swizzle, last level at 16, type at
    /// 28, dword 4 depth or layers - 1; buffer dword 2 the record count).
    // shortcut: the base level reads 0 (the host view starts at its own
    // level 0, so sizes the code shifts by it come out right) and the other
    // dwords (addresses, formats, tiling) have no host value: reading them
    // stops the program.
    pub(super) fn descriptor_data(&mut self, inst: &Inst, site: Site) -> Result<(), Why> {
        const OTHER: Why = "a descriptor's address or format read as data";
        let Fields::Smem {
            data: Some(Operand::Scalar { code, .. }),
            ..
        } = inst.fields
        else {
            return Err("a scalar memory read as data");
        };
        let count = match inst.name().strip_prefix("s_load_dword") {
            Some("") => 1u32,
            Some("x2") => 2,
            Some("x4") => 4,
            Some("x8") => 8,
            Some("x16") => 16,
            _ => return Err("a scalar memory read as data"),
        };
        // How the program uses the descriptor tells the view's kind: an image or buffer
        // instruction before a scalar buffer load, which reads any buffer.
        let x = self.x;
        let loaded_uses = &self.readers.loaded_uses;
        let uses = |of: Site| loaded_uses.get(&of).into_iter().flatten().copied();
        let by_scalar_load = |u: &(Site, u8)| {
            matches!(x.p.blocks[u.0.0].insts[u.0.1].fields, Fields::Smem { .. })
        };
        let use_of = |of: Site| uses(of).find(|u| !by_scalar_load(u)).or_else(|| uses(of).next());
        // The console compiler loads a descriptor again wherever it needs it, and for a
        // size it reads the dwords of a load that nothing uses as a descriptor (a texture
        // picked from the heap by an index held per lane: one load for its width, one for
        // its base level, one for each read of the image). Another load of as many dwords
        // from the same address reads the same descriptor, so what uses that one tells
        // this one's kind. The handle is still made from this load's own operands, which
        // hold here.
        let address = self.scalar.get(&site).copied();
        let twin = || {
            let a = address?;
            let same = |s: Site| x.p.blocks[s.0].insts[s.1].name() == inst.name();
            x.res
                .scalar
                .iter()
                .filter(|(s, b)| *s != site && *b == a && same(*s))
                .find_map(|(s, _)| use_of(*s))
        };
        let use_at = use_of(site).or_else(twin);
        let (first, src, props, image, uav, used) = if let Some((at, first)) = use_at {
            let src = Source::Loaded { load: site, first };
            let used = self.used_kind(&src);
            let ui: &Inst = &self.x.p.blocks[at.0].insts[at.1];
            let un = ui.name();
            let uav = un.contains("store")
                || un.contains("atomic")
                || used.is_some_and(|u| u.kind == ResourceType::Uav);
            let u = if uav { 0x1000 } else { 0 };
            let (props, image) = match &ui.fields {
                // A ray-tracing structure in a buffer of the host: read raw.
                Fields::Image { .. } if un.starts_with("image_bvh") => ((11, 0), None),
                Fields::Image { dim, .. } => {
                    let kind = match dim {
                        0 => 1,
                        1 => 2,
                        2 => 4,
                        4 => 6,
                        5 => super::image::array_kind(un, ui.machine.offset).into(),
                        _ => return Err("an image dimension (cube or MSAA)"),
                    };
                    ((kind | u, 0x409), Some(kind))
                }
                Fields::Buffer { .. } => {
                    // Raw for every untyped access, as the use's handle is
                    // (`buffer`): the size below is the raw view's bytes
                    // over the entry's stride.
                    let props = if un.starts_with("buffer_load_format")
                        || un.starts_with("buffer_store_format")
                    {
                        // Unsigned integers where the use moves halves, as
                        // the use's handle is (`buffer`).
                        let halves = self.half_place(&src, ui).is_some();
                        (10 | u, if halves { 0x405 } else { 0x409 })
                    } else {
                        (11 | u, 0)
                    };
                    if used.is_some_and(|u| u.kind == ResourceType::Cbv) {
                        self.stale.extend(inst.writes.iter().map(|w| w.1));
                        return Err("a constant buffer's descriptor read as data");
                    }
                    (props, None)
                }
                // Read by scalar buffer loads alone: the raw view `smem` reads it through.
                Fields::Smem { .. } if used.is_some_and(|u| u.kind == ResourceType::Srv) => {
                    ((11, 0), None)
                }
                // A constant buffer: nothing of its descriptor is a number.
                Fields::Smem { .. } => {
                    self.stale.extend(inst.writes.iter().map(|w| w.1));
                    return Err("a constant buffer's descriptor read as data");
                }
                _ => return Err("a scalar memory read as data"),
            };
            (first, src, props, image, uav, used)
        } else if let Some(used) = self.counted_view(site, count) {
            // A buffer view the program only counts (`by_hash::COUNTED_VIEWS`): a raw view of
            // it, as a used one is read, whose size in bytes over the entry's stride is the
            // record count below. A null view has none, as the console's has none.
            let src = Source::Loaded {
                load: site,
                first: 0,
            };
            (0, src, (11, 0), None, false, Some(used))
        } else {
            // A descriptor kept per lane in VGPRs (`Resources::lane_copied`): the code only
            // copies its dwords and compares them, lane against first lane, and every load
            // that reaches those lanes reads one address. Each dword stands in as its place
            // in the table, so the lanes compare equal as they do on the console.
            if self.x.res.lane_copied.contains(&site)
                && let Some(a) = self.scalar.get(&site).copied()
            {
                for k in 0..count {
                    let x = self.s.m.i32(a.offset / 4 + k);
                    self.write(inst, Reg::S(code + k as u8), x, None);
                }
                return Ok(());
            }
            // A sampler's descriptor: no program reads its dwords as numbers, so where one
            // meets numbers at a join the register is dead on that path (`dead`), as a
            // descriptor's address or format is.
            let sampler = self.readers.sampler_loads.contains(&site);
            if sampler {
                self.stale.extend(inst.writes.iter().map(|w| w.1));
                return Err("a sampler's descriptor read as data");
            }
            // A buffer view the code only takes the address of, to walk
            // the memory behind it (a ray-tracing structure): the address
            // from the host, the other dwords have no value.
            if count <= 4
                && let Some((lo, hi)) = self.view_address(site)
            {
                for k in 0..count {
                    let reg = Reg::S(code + k as u8);
                    match k {
                        0 => self.write(inst, reg, lo, None),
                        1 => self.write(inst, reg, hi, None),
                        _ => {
                            if let Some(v) = inst.write(reg) {
                                self.vals.insert(v, Val::Missing(OTHER));
                                self.stale.insert(v);
                            }
                        }
                    }
                }
                return Ok(());
            }
            // An image the program only measures (it reads the size bits of a descriptor
            // nothing samples): eight dwords are an image descriptor, taken here as 2D. Only
            // for programs refused otherwise ([`with_measured_descriptors`]).
            // shortcut: a 3D or array image would report depth or layers 1.
            let src = Source::Loaded {
                load: site,
                first: 0,
            };
            let used = self.used_kind(&src);
            if !MEASURED.get() || count != 8 || used.is_some_and(|u| u.kind != ResourceType::Srv)
            {
                return Err(ONLY_DATA);
            }
            (0, src, (2, 0x409), Some(2), false, used)
        };
        // Every descriptor load comes through here, and most only hand the
        // descriptor to the instructions that read through it. Nothing is
        // asked of the view then: no handle of it, no measure, and its
        // entry stays what those instructions make of it.
        if !self.read_as_numbers(site, inst) {
            for w in &inst.writes {
                self.vals.insert(w.1, Val::Missing(OTHER));
                self.stale.insert(w.1);
            }
            return Ok(());
        }
        // Measured: the entry is a view of the host's with a size.
        self.note_slot(&src);
        let h = self.size_view_handle(site, first, &src, props, image.is_none())?;
        let c = self.cur;
        let i32t = self.s.t.i32;
        let dims = self.s.m.named_struct("dx.types.Dimensions", vec![i32t; 4]);
        let mip = if image.is_some() && !uav {
            self.s.m.i32(0)
        } else {
            self.s.m.undef(i32t)
        };
        let d = self
            .s
            .op(c, "getDimensions", Attr::ReadOnly, dims, 72, &[h, mip]);
        let field = |l: &mut Self, k: u32| l.s.m.extract(c, d, k);
        let words: Vec<(u32, V)> = match image {
            Some(kind) => {
                let one = self.s.m.i32(1);
                let w = field(self, 0);
                let (height, depth) = match kind {
                    1 => (one, one),
                    2 => (field(self, 1), one),
                    6 => (one, field(self, 1)),
                    _ => (field(self, 1), field(self, 2)),
                };
                let levels = if uav { one } else { field(self, 3) };
                let less = |l: &mut Self, x: V| l.s.m.bin(c, Bin::Sub, x, one);
                let (w, height, depth, levels) = (
                    less(self, w),
                    less(self, height),
                    less(self, depth),
                    less(self, levels),
                );
                let k = |l: &mut Self, v: u32| l.s.m.i32(v);
                let (k30, k2, k14, k16, mask) = (
                    k(self, 30),
                    k(self, 2),
                    k(self, 14),
                    k(self, 16),
                    k(self, 0x3FFF),
                );
                let d1 = self.s.m.bin(c, Bin::Shl, w, k30);
                let hi = self.s.m.bin(c, Bin::LShr, w, k2);
                let hi = self.s.m.bin(c, Bin::And, hi, mask);
                let ht = self.s.m.bin(c, Bin::Shl, height, k14);
                let d2 = self.s.m.bin(c, Bin::Or, hi, ht);
                // (a cube array, 9, is the console's 2D array, as `image::array_kind` reads it)
                let ty = [0, 8, 9, 0, 10, 0, 12, 13, 0, 13][kind as usize];
                let base = k(self, 0xFAC | ty << 28);
                let last = self.s.m.bin(c, Bin::Shl, levels, k16);
                let d3 = self.s.m.bin(c, Bin::Or, base, last);
                vec![(1, d1), (2, d2), (3, d3), (4, depth)]
            }
            None => {
                // A raw view counts bytes; the descriptor's record count is in elements.
                let mut n = field(self, 0);
                // Not the bytes the host's raw view begins early by
                // (`view_shift`; a null view counts none).
                if props.0 & 0xFF == 11
                    && let Some((shift, _)) = self.view_shift_bounded(&src, props == (11, 0))?
                {
                    let c = self.cur;
                    let i32t = self.s.t.i32;
                    let most = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 39, &[n, shift]);
                    n = self.s.m.bin(c, Bin::Sub, most, shift);
                }
                let c = self.cur;
                let stride = used.map_or(0, |u| u.stride);
                let n = if props.0 & 0xFF == 11 && stride > 1 {
                    let k = self.s.m.i32(stride);
                    self.s.m.bin(c, Bin::UDiv, n, k)
                } else {
                    n
                };
                let mut words = vec![(2, n)];
                // Its address too, where the code computes with it and the
                // host can tell it.
                let computed = (0..2u8).any(|k| {
                    inst.write(Reg::S(code + first + k))
                        .is_some_and(|v| self.computed_with(v, 6))
                });
                if first == 0
                    && computed
                    && let Some((lo, hi)) = self.view_address(site)
                {
                    words.extend([(0, lo), (1, hi)]);
                }
                words
            }
        };
        for k in 0..count {
            let rel = k.wrapping_sub(u32::from(first));
            match words.iter().find(|w| w.0 == rel) {
                Some(&(_, x)) => self.write(inst, Reg::S(code + k as u8), x, None),
                None => {
                    if let Some(v) = inst.write(Reg::S(code + k as u8)) {
                        self.vals.insert(v, Val::Missing(OTHER));
                        self.stale.insert(v);
                    }
                }
            }
        }
        Ok(())
    }

    /// The used-resource entry a descriptor loaded from a table falls in.
    pub(super) fn used_kind(&self, src: &Source) -> Option<&'a UsedResource> {
        if let Source::Phi { args, .. } | Source::Select { args, .. } | Source::Lanes { args, .. } =
            src
        {
            return self.used_kind(args.first()?);
        }
        if let Source::LanePhi { args, .. } = src {
            return args.iter().flatten().find_map(|a| self.used_kind(a));
        }
        used_kind_of_leaf(self.x, self.scalar, src)
    }

    /// Emits a descriptor heap handle, omitting the `VIEW_LIMIT` `UMin` clamp
    /// when `!sampler && bounded` (the caller has proved `index <= VIEW_LIMIT`:
    /// a `ResourceHeap` index already clamped to `view_title_limit() <= VIEW_LIMIT`).
    /// A slot read from a table's list is never bounded: the list word is read at
    /// an offset the title computes, and the list view spans the whole scratch
    /// chunk, so a read past a list yields any 28-bit slot.
    pub(super) fn heap_handle(
        &mut self,
        block: usize,
        index: V,
        sampler: bool,
        nonuniform: bool,
        props: (u32, u32),
        bounded: bool,
    ) -> V {
        if sampler || !bounded {
            return self.s.heap_handle(block, index, sampler, nonuniform, props);
        }
        self.s.flags |= flags::RESOURCE_HEAP;
        #[cfg(test)]
        crate::emit::shader::HEAP_HANDLES.with(|h| h.borrow_mut().push((false, nonuniform)));
        let (s, n) = (self.s.m.bool(false), self.s.m.bool(nonuniform));
        let h = self.s.op(
            block,
            "createHandleFromHeap",
            Attr::ReadNone,
            self.s.t.handle,
            218,
            &[index, s, n],
        );
        // a UAV (bit 12) of a program of ordered views: rasterizer ordered (bit 13)
        let props0 = if self.s.ordered_views && props.0 & 0x1000 != 0 {
            self.s.flags |= flags::ROVS;
            props.0 | 0x2000
        } else {
            props.0
        };
        self.s.annotate(block, h, props0, props.1)
    }

    /// AMD `amdxc64` (RX 9060 XT / 9070 / 9070 XT) crash fix (port of DexNom/VIctory PR 62 / Darner amd.rs):
    /// `amdxc64` dereferences a null pointer (`0xC0000005` / `exit -1073741819`) during shader
    /// compilation when a buffer's `getDimensions` size query shares a uniform heap handle with
    /// the buffer's loads. Giving the size query its own non-uniform handle prevents merging.
    /// With `PALMLINE_SIZE_UNIFORM` ([`crate::emit::size_uniform`], on for an Intel Arc B-series
    /// card) the size is asked through the loads' own handle: on Intel a handle marked non-uniform
    /// makes the compiler treat everything that follows from the size as per-lane.
    /// With `PALMLINE_AMD_TEXTURE_SIZES` ([`crate::emit::amd_texture_sizes`], on for an AMD card
    /// that is not RDNA 2) a texture's size query gets its own handle too, as the same crash
    /// comes from a texture's (`+0x861b9f`); the programs `by_hash::SHARED_TEXTURE_SIZES` names
    /// keep the texture's handle, as AMD's compiler crashes on their pipelines with their own.
    fn size_view_handle(
        &mut self,
        site: Site,
        first: u8,
        src: &Source,
        props: (u32, u32),
        buffer: bool,
    ) -> Result<V, Why> {
        let own_texture_size = !buffer
            && crate::emit::amd_texture_sizes()
            && !crate::emit::by_hash::current_lowering().shared_texture_sizes;
        if !(buffer || own_texture_size) || self.x.res.waterfall.loads.contains(&site) || crate::emit::size_uniform() {
            return self.handle(site, src, false, props);
        }
        let index = self.heap_index(site, first, false)?;
        let (index, bounded) = self.listed(src, index, false, props);
        Ok(self.heap_handle(self.cur, index, false, true, props, bounded))
    }

    /// A handle for the descriptor `src` read at `site`.
    pub(super) fn handle(
        &mut self,
        site: Site,
        src: &Source,
        sampler: bool,
        props: (u32, u32),
    ) -> Result<V, Why> {
        self.handle_unless(site, src, sampler, props, None)
    }

    /// [`Self::handle`], and with `is_buffer` a handle of the null buffer view of its kind
    /// ([`crate::emit::shader::null_buffer_slot`]) in place of the descriptor's slot where
    /// `is_buffer` is false: the check of [`Self::heap_buffer_check`]. Only a descriptor
    /// loaded from the heap has a slot to swap.
    pub(super) fn handle_unless(
        &mut self,
        site: Site,
        src: &Source,
        sampler: bool,
        props: (u32, u32),
        is_buffer: Option<V>,
    ) -> Result<V, Why> {
        match src {
            Source::Loaded { load, first } => {
                let key = (self.cur, *load, *first, sampler, props, is_buffer.is_some());
                if let Some(&h) = self.handles.get(&key) {
                    return Ok(h);
                }
                let index = self.heap_index(*load, *first, sampler)?;
                let (index, bounded) = self.listed(src, index, sampler, props);
                let index = self.or_null_slot(index, is_buffer, props)?;
                // A waterfall loop's load at the first lane's offset reads
                // each lane's own entry (see `resource::Waterfall`).
                let per_lane = self.x.res.waterfall.loads.contains(load);
                let h = self.heap_handle(self.cur, index, sampler, per_lane, props, bounded);
                self.handles.insert(key, h);
                Ok(h)
            }
            Source::Constant(words) if sampler => {
                let words: [u32; 4] = words
                    .get(..4)
                    .and_then(|w| w.try_into().ok())
                    .ok_or("a sampler constant")?;
                // Keyed by the words and the comparison: one sampler used with
                // and without comparison is two static samplers, each of the
                // kind its operations need (#250).
                let cmp = props.0 & 0x8000 != 0;
                let cmps = self.s.cmp_samplers;
                let found = (0..self.samplers.len())
                    .position(|n| self.samplers[n] == words && (cmps >> n & 1 != 0) == cmp);
                let n = match found {
                    Some(n) => n,
                    None => {
                        let n = self.samplers.len();
                        if n >= 64 {
                            return Err("more than 64 immediate samplers");
                        }
                        self.samplers.push(words);
                        if cmp {
                            self.s.cmp_samplers |= 1 << n;
                        }
                        n
                    }
                };
                Ok(self.s.sampler_handle(self.cur, n as u32))
            }
            Source::Constant(_) => Err("a constant resource descriptor"),
            Source::Built { address, .. } => {
                let rp = *self
                    .x
                    .native
                    .layout
                    .get(address.param)
                    .ok_or("a descriptor built around a table in the code")?;
                let kind = self
                    .x
                    .native
                    .used
                    .iter()
                    .find(|u| u.user_data == rp.user_data)
                    .map(|u| u.kind);
                match (rp.root, kind, props.0) {
                    (RootType::Descriptor, Some(ResourceType::Cbv) | None, 13) => {
                        Ok(self.s.root_cbv_handle(rp.slot))
                    }
                    (RootType::Descriptor, Some(ResourceType::Srv), 11) => {
                        Ok(self.s.root_srv_handle(rp.slot))
                    }
                    // A root UAV: a raw buffer whether the access reads
                    // (11) or writes (11 with the UAV bit). Indexed
                    // accesses reach here as raw ones at index times the
                    // entry's stride (`buffer`).
                    (RootType::Descriptor, Some(ResourceType::Uav), 11 | 0x100b) => {
                        Ok(self.s.root_uav_handle(rp.slot))
                    }
                    (RootType::Descriptor, Some(ResourceType::Srv), 0x100b) => {
                        Err("a write through a root SRV")
                    }
                    _ => Err("a typed root view"),
                }
            }
            Source::Phi { block, args } => {
                let _ = site;
                let per_lane = self.split_join(src);
                let phi = self.descriptor_phi(*block, args, sampler, 8)?;
                let (phi, bounded) = self.listed(src, phi, sampler, props);
                let phi = self.or_null_slot(phi, is_buffer, props)?;
                Ok(self.heap_handle(self.cur, phi, sampler, per_lane, props, bounded))
            }
            Source::Select { scc, args } => {
                let per_lane = self.split_join(src);
                let index = self.select_index(*scc, args, sampler)?;
                let (index, bounded) = self.listed(src, index, sampler, props);
                let index = self.or_null_slot(index, is_buffer, props)?;
                Ok(self.heap_handle(self.cur, index, sampler, per_lane, props, bounded))
            }
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => {
                // A descriptor each lane has its own of (a waterfall loop
                // reads it from the first active lane): each lane's heap
                // index, non-uniform.
                let index = self.lane_heap_index(src, sampler)?;
                let (index, bounded) = self.listed(src, index, sampler, props);
                let index = self.or_null_slot(index, is_buffer, props)?;
                Ok(self.heap_handle(self.cur, index, sampler, true, props, bounded))
            }
        }
    }

    /// `slot`, or where `is_buffer` ([`Self::heap_buffer_check`]) is false the slot of the
    /// null buffer view a handle of `props` reads ([`crate::emit::shader::null_buffer_slot`]).
    fn or_null_slot(&mut self, slot: V, is_buffer: Option<V>, props: (u32, u32)) -> Result<V, Why> {
        let Some(is_buffer) = is_buffer else {
            return Ok(slot);
        };
        let view = crate::emit::shader::NullBuffer::for_handle(props).ok_or("a checked heap handle of no buffer")?;
        #[cfg(test)]
        {
            self.checked_heap_handles += 1;
        }
        let null = self.s.m.i32(crate::emit::shader::null_buffer_slot(view));
        Ok(self.s.m.select(self.cur, is_buffer, slot, null))
    }

    /// For a buffer access through a view the program picks from the view heap (`src`), with
    /// [`crate::emit::amd_buffer_slots`]: whether the slot holds a view a buffer access may
    /// read, in the current block. The host's table of strides gives a slot's word as 0 for a
    /// texture's view, a ray-tracing structure's, a null one or one being written; read as a
    /// buffer, the bits of such a descriptor are taken for a buffer's address, and on AMD's
    /// cards the access can fault at a place no allocation owns and remove the device. The
    /// access goes through [`Self::handle_unless`] with this, so such a slot reads the null
    /// buffer view of the handle's kind: loads give 0, stores and atomics do nothing. A
    /// constant buffer's slot (`VIEW_CONSTANT`) and a buffer view's read as before; the scalar
    /// loads guard their reads the same way (`scalar.rs`). `None` where there is nothing to
    /// check: the switch off, no heap pick, or a title heap larger than the host's table of
    /// strides, whose last entry cannot tell the slots past it.
    pub(super) fn heap_buffer_check(&mut self, src: &Source) -> Result<Option<V>, Why> {
        if !crate::emit::amd_buffer_slots() {
            return Ok(None);
        }
        let title_limit = crate::emit::shader::view_title_limit();
        if title_limit == 0 || title_limit > crate::emit::shader::SLOT_STRIDES_COUNT {
            return Ok(None);
        }
        let Some(word) = self.slot_word(src)? else {
            return Ok(None);
        };
        let zero = self.s.m.i32(0);
        Ok(Some(self.s.m.cmp(self.cur, pred::NE, word, zero)))
    }

    /// For a handle made from the scalar descriptor `src`: whether it can differ between lanes
    /// ([`Self::joined_alike`]). Where it can, the console still holds one descriptor for the
    /// wave: the per-lane branches whose lanes meet again at its joins run their regions for
    /// the whole wave there. In a compute program [`super::widen`] can make them so: the
    /// lowering names the joins' predecessors in such regions and stops with [`LANE_MASK`],
    /// the retry takes those branches wave-wide, and the joins are then alike. That is done
    /// only in a thread group of one console wave, where that wave is one host wave and the
    /// program is lowered in its plain form. Elsewhere (another stage; a group of several
    /// console waves; a wave64 program on a host of 32-lane waves, whose
    /// retries are the forms of [`super::emit_forms`] for such programs; lane pairs or each
    /// host wave on its own; a program with an indirect exit, whose per-lane regions are not
    /// known; an AMD host, [`crate::emit::amd_split_joins`]), or where the retry failed ([`with_split_joins`]), each lane keeps its own
    /// descriptor and the handle is non-uniform (`NonUniformResourceIndex`).
    fn whole_blocks(&self) -> Option<&'a [bool]> {
        self.fixed.whole_blocks(self.x.st)
    }

    /// For a handle made from the scalar descriptor `src`: whether it can differ between lanes
    /// ([`Self::joined_alike_at`]). Where it can, the console still holds one descriptor for the
    /// wave: the per-lane branches whose lanes meet again at its joins run their regions for
    /// the whole wave there. In a compute program [`crate::emit::widen_seeded`] can make them so: the
    /// lowering names every such join's predecessors across the program and stops with
    /// [`LANE_MASK`] after lowering all blocks cleanly, the retry takes those branches wave-wide,
    /// and the joins are then alike. That is done only in a thread group of one console wave,
    /// where that wave is one host wave and the program is lowered in its plain form. Elsewhere
    /// (another stage; a group of several console waves; a wave64 program on a host of 32-lane
    /// waves, whose retries are the forms of [`crate::emit::emit_forms`] for such programs; lane pairs
    /// or each host wave on its own; a program with an indirect exit, whose per-lane regions are
    /// not known), or where the retry failed ([`with_split_joins`]), each lane keeps its own
    /// descriptor and the handle is non-uniform (`NonUniformResourceIndex`).
    fn split_join(&self, src: &Source) -> bool {
        if self.joined_alike_at(src, self.cur_ir) {
            return false;
        }
        // (a group of one console wave: in a group of several the waves would decide the
        // branch each on its own, and a group barrier in its region would wait for waves that
        // never enter it, as [`super::widen`] says)
        let wave = if self.x.native.wave64 { 64 } else { 32 };
        let widenable = matches!(self.x.native.io, StageIo::Cs(cs) if cs.threads.iter().product::<u32>() <= wave)
            && plain_wave_form(self.x)
            // Not on an AMD host (`PALMLINE_AMD_SPLIT_JOINS`): AMD's compiler crashed on the
            // widened form, or the card lost its device on entering the world.
            && !crate::emit::amd_split_joins()
            && self.whole_blocks().is_some();
        if !widenable || SPLIT_JOINS.get() {
            return true;
        }
        let mut preds = Vec::new();
        let mut visited = HashSet::new();
        self.collect_split_preds(src, self.cur_ir, &mut visited, &mut preds);
        if preds.is_empty() {
            return true;
        }
        preds.into_iter().for_each(need);
        self.split_join_needed.set(true);
        true
    }

    pub(super) fn collect_split_preds(
        &self,
        src: &Source,
        at_block: usize,
        visited: &mut HashSet<(*const Source, usize)>,
        out: &mut Vec<usize>,
    ) {
        if !visited.insert((src as *const Source, at_block)) || self.joined_alike_at(src, at_block) {
            return;
        }
        match src {
            Source::Phi { block, args } => {
                let whole = self.whole_blocks();
                for (&q, arg) in self.x.p.blocks[*block].preds.iter().zip(args) {
                    if self.rpo[q] == usize::MAX {
                        continue;
                    }
                    if !whole.is_some_and(|w| w.get(q).copied().unwrap_or(false)) {
                        out.push(q);
                    }
                    self.collect_split_preds(arg, q, visited, out);
                }
            }
            Source::Select { args, .. } => {
                args.iter()
                    .for_each(|a| self.collect_split_preds(a, at_block, visited, out));
            }
            _ => {}
        }
    }

    /// Whether every lane that reaches `at_block` holds the same scalar descriptor `src`.
    /// The console keeps it in SGPRs, one for the wave, whereas a branch on a lane mask
    /// (`s_cbranch_execz`, `vccz`) is the lane's own branch here ([`crate::structure`]), so a
    /// descriptor joined where such a branch's lanes meet again is the one each lane's own path
    /// brought. A join holds one descriptor for the wave either when every reachable predecessor
    /// is a block all lanes run (as for [`lane_uniform`]), or when its acyclic dominator hammock
    /// splits solely on wave-uniform conditions ([`UniformJoins`]) and loads from wave-uniform
    /// addresses. The choice of a select is SCC, the same in every lane. A handle made from a
    /// descriptor that is not alike is marked non-uniform (`NonUniformResourceIndex`).
    pub(super) fn joined_alike_at(&self, src: &Source, at_block: usize) -> bool {
        let key = (src as *const Source, at_block);
        if let Some(&cached) = self.joined_alike_memo.borrow().get(&key) {
            return cached;
        }
        let ans = match src {
            Source::Phi { block, args } => {
                let whole = self.whole_blocks();
                let all_whole = self.x.p.blocks[*block]
                    .preds
                    .iter()
                    .filter(|&&q| self.rpo[q] != usize::MAX)
                    .all(|&q| whole.is_some_and(|w| w.get(q).copied().unwrap_or(false)));
                let join_ok = all_whole
                    || self.fixed.uniform_joins(self.x).is_some_and(|uj| {
                        uj.is_uniform_join(self.x.p, self.x.st, *block, at_block)
                            && self.leaves_wave_uniform(src, uj)
                    });
                join_ok
                    && self.x.p.blocks[*block]
                        .preds
                        .iter()
                        .zip(args)
                        .all(|(&q, a)| self.rpo[q] == usize::MAX || self.joined_alike_at(a, q))
            }
            Source::Select { scc, args } => {
                let whole = self.whole_blocks();
                let at_whole = whole.is_some_and(|w| w.get(at_block).copied().unwrap_or(false));
                let scc_ok = at_whole
                    || self
                        .fixed
                        .uniform_joins(self.x)
                        .is_some_and(|uj| uj.wave_uniform.contains(scc));
                scc_ok && args.iter().all(|a| self.joined_alike_at(a, at_block))
            }
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => false,
            Source::Loaded { load, .. } => !self.x.res.waterfall.loads.contains(load),
            Source::Built { .. } | Source::Constant(_) => true,
        };
        self.joined_alike_memo.borrow_mut().insert(key, ans);
        ans
    }

    pub(super) fn leaves_wave_uniform(&self, src: &Source, uj: &UniformJoins) -> bool {
        match src {
            Source::Phi { args, .. } => args.iter().all(|a| self.leaves_wave_uniform(a, uj)),
            Source::Select { scc, args } => {
                uj.wave_uniform.contains(scc)
                    && args.iter().all(|a| self.leaves_wave_uniform(a, uj))
            }
            Source::Loaded { load, .. } => {
                !self.x.res.waterfall.loads.contains(load)
                    && self.scalar.get(load).is_some_and(|a| {
                        a.dynamic.is_none_or(|d| uj.wave_uniform.contains(&d))
                    })
            }
            Source::Built { address, .. } => {
                address.dynamic.is_none_or(|d| uj.wave_uniform.contains(&d))
            }
            Source::Constant(_) => true,
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => false,
        }
    }

    /// The heap slot of the view handle with `props` that `index`, the
    /// word of `src`, makes, in the current block, together with whether the
    /// slot is already statically bounded to `<= VIEW_LIMIT` (so
    /// [`Self::heap_handle`] may omit `UMin(slot, VIEW_LIMIT)`): only a
    /// `ResourceHeap` index is; a list word is whatever the title's offset
    /// reads, and keeps the clamp to the null slot.
    ///
    /// A raw handle of a shader view (`props == (11, 0)`) read through a
    /// table's list takes the word either way ([`Self::in_heap`]): the heap
    /// view's slot where bit 31 is set, and otherwise the word with bits
    /// `28..29` (packed shift) stripped. Every other handle takes the word as
    /// a slot, masking ONLY bits `28..29` (`0xCFFF_FFFF`) while preserving bit
    /// 31 (`CONSTANTS_IN_HEAP` from `CONSTANTS_OTHER_KIND`) and keeping the
    /// `VIEW_LIMIT` `UMin` clamp so bit-31 words always map to `NULL_SLOT`.
    fn listed(&mut self, src: &Source, index: V, sampler: bool, props: (u32, u32)) -> (V, bool) {
        if sampler {
            return (index, false);
        }
        let tl = crate::emit::shader::view_title_limit();
        let vl = crate::emit::shader::view_heap_limit();
        let heap_bounded = |l: &Self| {
            tl != 0
                && (vl == 0 || tl <= vl)
                && l.through_root(src, RootType::ResourceHeap, true)
        };
        if props != (11, 0) {
            self.note_slot(src);
            if self.through_tables(src, false) {
                let mask = self.s.m.i32(0xcfff_ffff);
                let index = self.s.m.bin(self.cur, Bin::And, index, mask);
                return (index, false);
            }
            return (index, heap_bounded(self));
        }
        if self.through_tables(src, false) {
            return (self.in_heap(index).1, false);
        }
        (index, heap_bounded(self))
    }

    /// Whether the dwords the descriptor load `inst` at `site` writes are
    /// read as numbers: as an operand of an instruction that does not take
    /// them as its descriptor (the uses of [`crate::resource::Descriptor`]),
    /// directly or through phis. A copy or a spill of them counts: what
    /// reads the copy is not followed.
    fn read_as_numbers(&self, site: Site, inst: &Inst) -> bool {
        let p = self.x.p;
        let r = &self.readers;
        // What the load writes, and every phi that merges one of those (the least set closed
        // under that).
        let mut values: HashSet<Value> = inst.writes.iter().map(|w| w.1).collect();
        let mut work: Vec<Value> = values.iter().copied().collect();
        while let Some(v) = work.pop() {
            for &phi in r.phis.get(&v).into_iter().flatten() {
                if values.insert(phi) {
                    work.push(phi);
                }
            }
        }
        let none = HashSet::new();
        let takes = r.taken.get(&site).unwrap_or(&none);
        values.iter().flat_map(|v| r.insts.get(v).into_iter().flatten()).any(|&(b, i)| {
            let at = &p.blocks[b].insts[i];
            !takes.contains(&(b, i)) && {
                let operands = crate::ir::operand_reads(p, at);
                at.reads.iter().any(|r| values.contains(&r.1) && operands.contains(&r.0))
            }
        })
    }

    /// The word of what `src` names is taken as a view's slot alone (a
    /// handle that is no raw shader view's, a measure of the view). For
    /// [`crate::emit::HostShader::slot_views`]: the table entry the code loads
    /// from a fixed place; every entry of the table where the place is not
    /// fixed (an offset the code computes, a lane's own entry).
    pub(super) fn note_slot(&mut self, src: &Source) {
        for leaf in src.leaves() {
            let (Source::Loaded { load, first } | Source::Fetched { load, first }) = leaf else {
                continue;
            };
            let Some(a) = self.scalar.get(load) else {
                continue;
            };
            let Some(rp) = self.x.native.layout.get(a.param) else {
                continue;
            };
            if rp.root != RootType::Table {
                continue;
            }
            let fixed = matches!(leaf, Source::Loaded { .. })
                && a.dynamic.is_none()
                && !self.x.res.waterfall.loads.contains(load);
            let entry = if fixed { (a.offset / 4 + u32::from(*first)) / 8 } else { crate::emit::EVERY_ENTRY };
            self.slot_entries.insert((rp.slot, entry));
        }
    }

    /// A table list's word `entry` read either way, in the current block:
    /// whether its top bit says the bytes lie in the heap view
    /// ([`crate::emit::shader::CONSTANTS_IN_HEAP`],
    /// [`crate::emit::shader::BYTES_IN_HEAP`]); the heap slot of the raw view to
    /// read them through, the heap view's then and else the word with bits
    /// `28..29` (packed raw-view shift) stripped (`& 0x0FFF_FFFF`); and the
    /// byte at which they begin in the heap view (the low 28 bits, in units
    /// of 16 bytes), which means nothing otherwise.
    fn in_heap(&mut self, entry: V) -> (V, V, V) {
        let c = self.cur;
        let zero = self.s.m.i32(0);
        let in_heap = self.s.m.cmp(c, pred::SLT, entry, zero);
        let mask = self.s.m.i32(0x0fff_ffff);
        let clean = self.s.m.bin(c, Bin::And, entry, mask);
        let heap_view = self.s.m.i32(crate::emit::shader::heap_view_slot());
        let slot = self.s.m.select(c, in_heap, heap_view, clean);
        // (The shift drops the flag: offsets are below 2^32 bytes.)
        let four = self.s.m.i32(4);
        let offset = self.s.m.bin(c, Bin::Shl, entry, four);
        (in_heap, slot, offset)
    }

    /// Whether a descriptor `src` picks from is loaded through a root
    /// parameter of type `root` (`all`: every leaf of `src`).
    pub(super) fn through_root(&self, src: &Source, root: RootType, all: bool) -> bool {
        let mut leaves = Vec::new();
        fn walk<'s>(src: &'s Source, leaves: &mut Vec<&'s Source>) {
            match src {
                Source::Phi { args, .. } | Source::Select { args, .. } | Source::Lanes { args, .. } => {
                    args.iter().for_each(|a| walk(a, leaves));
                }
                Source::LanePhi { args, .. } => args.iter().flatten().for_each(|a| walk(a, leaves)),
                _ => leaves.push(src),
            }
        }
        walk(src, &mut leaves);
        let matches_root = |leaf: &&Source| match leaf {
            Source::Loaded { load, .. } | Source::Fetched { load, .. } => self
                .scalar
                .get(load)
                .and_then(|a| self.x.native.layout.get(a.param))
                .is_some_and(|p| p.root == root),
            _ => false,
        };
        if all {
            !leaves.is_empty() && leaves.iter().all(matches_root)
        } else {
            leaves.iter().any(matches_root)
        }
    }

    /// Whether a descriptor `src` picks from is loaded through a root
    /// parameter of type `Table` (`all`: every one of them).
    fn through_tables(&self, src: &Source, all: bool) -> bool {
        self.through_root(src, RootType::Table, all)
    }

    /// The constants of the constant view `src` names in a descriptor
    /// table, in the current block: the handle of a raw buffer view that
    /// holds them and the byte in it at which they begin (a multiple of
    /// 16). None for a constant view that is not a table's (a root view, a
    /// descriptor the program picks from the view heap by an index it
    /// computes): those are constant buffer views of the host.
    ///
    /// The console code reads constants with scalar loads from the address
    /// in the view's descriptor; here the dword the stage's lists hold for
    /// a table's constant view ([`crate::emit::shader::SLOT_TABLES`]) says where
    /// its bytes lie. With the top bit set
    /// ([`crate::emit::shader::CONSTANTS_IN_HEAP`]) they are in title memory the
    /// card reads in place: the low 28 bits are their offset, in units of 16
    /// bytes, in the raw view of that memory at view-heap slot
    /// [`crate::emit::shader::heap_view_slot`]. Otherwise the dword is the heap
    /// slot of a raw view that begins at the constants.
    pub(super) fn table_constants(&mut self, src: &Source) -> Result<Option<(V, V)>, Why> {
        if !self.through_tables(src, false) {
            return Ok(None);
        }
        if !self.through_tables(src, true) {
            return Err("a constant view chosen between a table's and another descriptor");
        }
        let (entry, per_lane) = match src {
            Source::Loaded { load, first } => {
                let key = (self.cur, *load, *first);
                if let Some(&found) = self.constants.get(&key) {
                    return Ok(Some(found));
                }
                let entry = self.heap_index(*load, *first, false)?;
                // A waterfall loop's load at the first lane's offset reads
                // each lane's own entry (see `resource::Waterfall`).
                (entry, self.x.res.waterfall.loads.contains(load))
            }
            Source::Phi { block, args } => {
                let per_lane = self.split_join(src);
                (self.descriptor_phi(*block, args, false, 8)?, per_lane)
            }
            Source::Select { scc, args } => {
                let per_lane = self.split_join(src);
                (self.select_index(*scc, args, false)?, per_lane)
            }
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => {
                (self.lane_heap_index(src, false)?, true)
            }
            Source::Built { .. } | Source::Constant(_) => return Ok(None),
        };
        let c = self.cur;
        let zero = self.s.m.i32(0);
        let (in_heap, slot, offset) = self.in_heap(entry);
        let at = self.s.m.select(c, in_heap, offset, zero);
        // (`slot` is a list word's low 28 bits where it is not the heap view's:
        // clamped to the null slot like every other list word, see `listed`.)
        let h = self.heap_handle(c, slot, false, per_lane, (11, 0), false);
        if let Source::Loaded { load, first } = src {
            self.constants.insert((c, *load, *first), (h, at));
        }
        Ok(Some((h, at)))
    }

    /// The 16 bytes of row `row` of the constants at byte `at` of raw
    /// buffer `h` ([`Self::table_constants`]), as the load's result: four
    /// 32-bit integers (`ResRet.i32`).
    pub(super) fn constants_row(&mut self, h: V, at: V, row: u32) -> V {
        let c = self.cur;
        let k = self.s.m.i32(row << 4);
        let byte = self.s.m.bin(c, Bin::Add, at, k);
        // `at <= CONSTANTS_REACH` (`0x7fff_0000`), so `row << 4 <= 0xffc0`
        // (`row <= 4092`) guarantees `byte <= 0x7fff_ffc0`.
        let proven = row.checked_shl(4).is_some_and(|off| off <= 0xffc0);
        self.s.raw_buffer_load_i32(c, h, byte, 15, 4, proven)
    }

    /// Loads `count` consecutive dwords from raw buffer `h` starting at byte
    /// `addr` (with optional bounded view `shift` or root `direct_shift <= 15`),
    /// chunking into up to 4-dword (`mask = 15`, 128-bit) `rawBufferLoad.i32`
    /// calls with 1 `shifted_bounded()` wrap check per chunk.
    pub(super) fn raw_buffer_load_dwords(
        &mut self,
        h: V,
        addr: V,
        shift: Option<(V, u32)>,
        direct_shift: Option<V>,
        count: u32,
    ) -> Vec<V> {
        let b = self.cur;
        let mut out = Vec::with_capacity(count as usize);
        let mut k = 0u32;
        while k < count {
            let n = (count - k).min(4);
            let a = if k == 0 {
                addr
            } else {
                let off = self.s.m.i32(4 * k);
                self.s.m.bin(b, Bin::Add, addr, off)
            };
            let off_max = self.s.m.known_u32_max(a, 12);
            let (a, proven) = match (shift, direct_shift) {
                (Some((shift, shift_max)), _) => (
                    self.shifted_bounded(a, shift, shift_max),
                    off_max <= 0x7fff_ffc0u32.saturating_sub(shift_max),
                ),
                (None, Some(bias)) => (self.s.m.bin(b, Bin::Add, a, bias), off_max <= 0x7fff_ffb0),
                (None, None) => (a, off_max <= 0x7fff_ffc0),
            };
            let mask = (1u8 << n) - 1;
            let r = self.s.raw_buffer_load_i32(b, h, a, mask, 4, proven);
            for j in 0..n {
                out.push(self.s.m.extract(b, r, j));
            }
            k += n;
        }
        out
    }

    /// `count` consecutive dwords starting at the computed byte `a` (taken down
    /// to a dword's start, as a constant buffer's rows are read) of the
    /// constants at byte `at` of raw buffer `h` ([`Self::table_constants`]),
    /// chunked into up to 4-dword (`mask = 15`) `rawBufferLoad.i32` calls.
    pub(super) fn constants_dwords(&mut self, h: V, at: V, a: V, count: u32) -> Vec<V> {
        let c = self.cur;
        let whole = self.s.m.i32(!3);
        let aligned = self.s.m.bin(c, Bin::And, a, whole);
        let mut out = Vec::with_capacity(count as usize);
        let mut k = 0u32;
        while k < count {
            let n = (count - k).min(4);
            let off = if k == 0 {
                aligned
            } else {
                let d = self.s.m.i32(4 * k);
                self.s.m.bin(c, Bin::Add, aligned, d)
            };
            let proven = self.s.m.known_u32_max(off, 12) <= 0xffc0;
            let byte = self.s.m.bin(c, Bin::Add, at, off);
            let mask = (1u8 << n) - 1;
            let r = self.s.raw_buffer_load_i32(c, h, byte, mask, 4, proven);
            for j in 0..n {
                out.push(self.s.m.extract(c, r, j));
            }
            k += n;
        }
        out
    }

    /// A read of the table's constant view `src` names, for
    /// [`crate::emit::HostShader::constant_reads`]: of its bytes up to `end`, or
    /// (`None`) at an offset the code computes. A view the code does not
    /// load from a fixed place in its table is not noted.
    pub(super) fn note_constants(&mut self, src: &Source, end: Option<u32>) {
        let Some(place) = self.table_place(src) else {
            return;
        };
        let e = self.constant_reads.entry(place).or_insert((0, 0));
        match end {
            Some(end) => e.0 = e.0.max(end),
            None => e.1 += 1,
        }
    }

    /// The heap index of a descriptor chosen by SCC (uniform) between two
    /// loaded ones, in the current block.
    fn select_index(&mut self, scc: Value, args: &[Source], sampler: bool) -> Result<V, Why> {
        let [
            Source::Loaded { load: a, first: fa },
            Source::Loaded { load: b, first: fb },
        ] = args[..]
        else {
            return Err("a descriptor chosen by a condition");
        };
        let cond = match self.get(scc)? {
            Val::Bit(x) => x,
            _ => return Err("SCC without a value"),
        };
        let set = self.heap_index(a, fa, sampler)?;
        let clear = self.heap_index(b, fb, sampler)?;
        Ok(self.s.m.select(self.cur, cond, set, clear))
    }

    pub(super) fn descriptor_phi_valid(&self, block: usize, args: &[Source], depth: u32) -> bool {
        if self.block[block].is_none() {
            return false;
        }
        let mut any_pred = false;
        for (&q, arg) in self.x.p.blocks[block].preds.iter().zip(args) {
            if self.block[q].is_none() {
                continue;
            }
            let ok = match arg {
                Source::Loaded { .. } => true,
                Source::Phi { block: inner, args: inner_args } if depth > 0 => {
                    self.descriptor_phi_valid(*inner, inner_args, depth - 1)
                }
                _ => false,
            };
            if !ok {
                return false;
            }
            any_pred = true;
        }
        any_pred
    }

    pub(super) fn fill_descriptor_phi(
        &mut self,
        phi: V,
        block: usize,
        args: &[Source],
        sampler: bool,
        depth: u32,
    ) -> Result<(), Why> {
        const WHY: Why = "a descriptor chosen by control flow";
        let p = self.x.p;
        let mut incoming = Vec::new();
        for (&q, arg) in p.blocks[block].preds.iter().zip(args) {
            if self.block[q].is_none() {
                continue;
            }
            let tail = self.tail[q].ok_or(WHY)?;
            let at = self.edges.get(&(q, block)).copied().unwrap_or(tail);
            let index = match arg {
                Source::Loaded { load, first } => {
                    let here = std::mem::replace(&mut self.cur, at);
                    let index = self.heap_index(*load, *first, sampler);
                    self.cur = here;
                    index?
                }
                Source::Phi { block: inner, args: inner_args } if depth > 0 => {
                    self.descriptor_phi(*inner, inner_args, sampler, depth - 1)?
                }
                _ => return Err(WHY),
            };
            incoming.push((index, at));
        }
        self.s.m.set_phi(phi, incoming);
        Ok(())
    }

    /// The heap index a descriptor phi picks. Each predecessor computes its
    /// heap index at its end and the join picks one with a phi; a
    /// predecessor whose descriptor is itself chosen by control flow (a
    /// phi of an earlier join, which dominates it) gives that join's phi,
    /// at most `depth` joins deep. Predecessors not yet lowered (such as loop
    /// back-edges) are patched in [`Self::fill_phis`].
    fn descriptor_phi(
        &mut self,
        block: usize,
        args: &[Source],
        sampler: bool,
        depth: u32,
    ) -> Result<V, Why> {
        const WHY: Why = "a descriptor chosen by control flow";
        let join = self.block[block].ok_or(WHY)?;
        let p = self.x.p;
        let pending = p.blocks[block]
            .preds
            .iter()
            .any(|&q| self.block[q].is_some() && self.tail[q].is_none());
        if pending {
            if !self.descriptor_phi_valid(block, args, depth) {
                return Err(WHY);
            }
            let phi = self.s.m.phi(join, self.s.t.i32);
            self.pending_descriptor_phis
                .push((phi, block, args.to_vec(), sampler, depth));
            return Ok(phi);
        }
        let phi = self.s.m.phi(join, self.s.t.i32);
        self.fill_descriptor_phi(phi, block, args, sampler, depth)?;
        Ok(phi)
    }

    /// By hash ([`crate::emit::by_hash::CHOSEN_SAMPLERS`]): for a sampler `src` that control flow picks
    /// from immediate samplers (a phi whose every edge gives one), a handle for each sampler it
    /// can be, in the current block, and the number among them of the one the lanes came by: a
    /// phi at the join of each edge's number, its incoming values placed as in
    /// [`Self::descriptor_phi`]. `None` for any other sampler, or with the list off.
    pub(super) fn chosen_samplers(
        &mut self,
        site: Site,
        src: &Source,
        props: (u32, u32),
    ) -> Result<Option<(Vec<V>, V)>, Why> {
        const WHY: Why = "a descriptor chosen by control flow";
        let Source::Phi { block, args } = src else {
            return Ok(None);
        };
        if !crate::emit::by_hash::current_lowering().chosen_samplers
            || !args.iter().all(|a| matches!(a, Source::Constant(w) if w.len() >= 4))
        {
            return Ok(None);
        }
        let p = self.x.p;
        let mut kinds: Vec<&Source> = Vec::new();
        let mut handles = Vec::new();
        let mut incoming = Vec::new();
        for (&q, arg) in p.blocks[*block].preds.iter().zip(args) {
            if self.block[q].is_none() {
                continue;
            }
            let tail = self.tail[q].ok_or(WHY)?;
            let at = self.edges.get(&(q, *block)).copied().unwrap_or(tail);
            let n = match kinds.iter().position(|k| *k == arg) {
                Some(n) => n,
                None => {
                    handles.push(self.handle(site, arg, true, props)?);
                    kinds.push(arg);
                    kinds.len() - 1
                }
            };
            incoming.push((self.s.m.i32(n as u32), at));
        }
        if handles.is_empty() {
            return Err(WHY);
        }
        let join = self.block[*block].ok_or(WHY)?;
        let phi = self.s.m.phi(join, self.s.t.i32);
        self.s.m.set_phi(phi, incoming);
        Ok(Some((handles, phi)))
    }

    /// The bytes per element of the buffer view `src` names, if the program
    /// picks it from the view heap at an index it computes (root type
    /// `ResourceHeap`): read from the host's table by heap slot in the
    /// current block, without the bits that say more of the view
    /// ([`crate::emit::shader::VIEW_STRIDE_BITS`]).
    pub(super) fn slot_stride(&mut self, src: &Source) -> Result<Option<V>, Why> {
        let word = self.slot_word(src)?;
        Ok(word.map(|word| {
            let bits = self.s.m.i32(crate::emit::shader::VIEW_STRIDE_BITS);
            self.s.m.bin(self.cur, Bin::And, word, bits)
        }))
    }

    /// Whether the typed buffer view `src` names is one of an integer format,
    /// and whether a signed one ([`crate::emit::shader::VIEW_INTEGER`]), as
    /// [`Self::slot_stride`] reads the host's table (`None`: a view the
    /// program does not pick from the heap).
    pub(super) fn integer_view(&mut self, src: &Source) -> Result<Option<(V, V)>, Why> {
        let Some(word) = self.slot_word(src)? else {
            return Ok(None);
        };
        let c = self.cur;
        let zero = self.s.m.i32(0);
        let [int, signed] = [crate::emit::shader::VIEW_INTEGER, crate::emit::shader::VIEW_SIGNED].map(|bit| {
            let bit = self.s.m.i32(bit);
            let x = self.s.m.bin(c, Bin::And, word, bit);
            self.s.m.cmp(c, pred::NE, x, zero)
        });
        Ok(Some((int, signed)))
    }

    pub(super) fn is_heap_load(&self, load: Site) -> bool {
        self.scalar
            .get(&load)
            .and_then(|a| self.x.native.layout.get(a.param))
            .is_some_and(|p| p.root == RootType::ResourceHeap)
    }

    /// Validates that every reachable leaf of `src` within `depth` steps is a
    /// `ResourceHeap` `Source::Loaded` descriptor (`Source::Fetched` is
    /// excluded) whose enclosing joins are reachable, and returns its
    /// structural cache key in a single pass. `visited` breaks cycles cleanly
    /// for loop-carried joins; predecessors not yet lowered (`tail[q]` is
    /// `None`) are permitted and patched in [`Self::fill_phis`].
    pub(super) fn slot_word_key(
        &self,
        src: &Source,
        visited: &mut HashSet<*const Source>,
    ) -> Option<SlotWordKey> {
        match src {
            Source::Loaded { load, first } => {
                self.is_heap_load(*load).then_some(SlotWordKey::Loaded(*load, *first))
            }
            Source::Select { scc, args } if args.len() == 2 => {
                let a = self.slot_word_key(&args[0], visited)?;
                let b = self.slot_word_key(&args[1], visited)?;
                Some(SlotWordKey::Select(*scc, vec![a, b]))
            }
            Source::Lanes { mask, args } if args.len() == 2 => {
                let a = self.slot_word_key(&args[0], visited)?;
                let b = self.slot_word_key(&args[1], visited)?;
                Some(SlotWordKey::Lanes(*mask, vec![a, b]))
            }
            Source::LanePhi { block, args } => {
                self.block[*block]?;
                if !visited.insert(src as *const Source) {
                    return Some(SlotWordKey::BackRef(*block));
                }
                let mut any_some = false;
                let mut keys = Vec::new();
                for (&q, opt) in self.x.p.blocks[*block].preds.iter().zip(args) {
                    if self.block[q].is_none() {
                        continue;
                    }
                    match opt {
                        Some(a) => {
                            let Some(k) = self.slot_word_key(a, visited) else {
                                visited.remove(&(src as *const Source));
                                return None;
                            };
                            keys.push(Some(k));
                            any_some = true;
                        }
                        None => keys.push(None),
                    }
                }
                visited.remove(&(src as *const Source));
                any_some.then_some(SlotWordKey::LanePhi(*block, keys))
            }
            Source::Phi { block, args } => {
                self.block[*block]?;
                if !visited.insert(src as *const Source) {
                    return Some(SlotWordKey::BackRef(*block));
                }
                let mut keys = Vec::new();
                for (&q, a) in self.x.p.blocks[*block].preds.iter().zip(args) {
                    if self.block[q].is_none() {
                        continue;
                    }
                    let Some(k) = self.slot_word_key(a, visited) else {
                        visited.remove(&(src as *const Source));
                        return None;
                    };
                    keys.push(k);
                }
                visited.remove(&(src as *const Source));
                (!keys.is_empty()).then_some(SlotWordKey::Phi(*block, keys))
            }
            _ => None,
        }
    }

    pub(super) fn load_clamped_slot_word(&mut self, index: V) -> V {
        let c = self.cur;
        // Inside the table whatever the index (lanes that do not run
        // compute one too): a root view has no bounds of its own.
        let last = self.s.m.i32(crate::emit::shader::SLOT_STRIDES_COUNT - 1);
        let i32t = self.s.t.i32;
        let slot = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[index, last]);
        let two = self.s.m.i32(2);
        let byte = self.s.m.bin(c, Bin::Shl, slot, two);
        let h = self.s.root_srv_handle(crate::emit::shader::SLOT_STRIDES);
        // `slot <= SLOT_STRIDES_COUNT - 1` (`0x1f_ffff`), so `byte <= 0x7f_fffc <= 0x7fff_ffc0`.
        let r = self.s.raw_buffer_load_i32(c, h, byte, 1, 4, true);
        #[cfg(test)]
        {
            self.slot_word_loads_emitted += 1;
        }
        self.s.m.extract(c, r, 0)
    }

    pub(super) fn fill_slot_word_phi(
        &mut self,
        phi: V,
        block: usize,
        args: PendingSlotWordArgsRef<'_>,
    ) -> Result<(), Why> {
        let p = self.x.p;
        let mut incoming = Vec::new();
        match args {
            PendingSlotWordArgsRef::Phi(args) => {
                for (&q, arg) in p.blocks[block].preds.iter().zip(args) {
                    if self.block[q].is_none() {
                        continue;
                    }
                    let tail = self.tail[q].ok_or("a descriptor joined from a later block")?;
                    let at = self.edges.get(&(q, block)).copied().unwrap_or(tail);
                    let here = std::mem::replace(&mut self.cur, at);
                    let res = self.slot_word(arg);
                    self.cur = here;
                    let word = res?.ok_or("a composite slot_word without a heap leaf")?;
                    incoming.push((word, at));
                }
            }
            PendingSlotWordArgsRef::LanePhi(args) => {
                for (&q, arg) in p.blocks[block].preds.iter().zip(args) {
                    if self.block[q].is_none() {
                        continue;
                    }
                    let tail = self.tail[q].ok_or("a descriptor joined from a later block")?;
                    let at = self.edges.get(&(q, block)).copied().unwrap_or(tail);
                    let word = match arg {
                        Some(arg) => {
                            let here = std::mem::replace(&mut self.cur, at);
                            let res = self.slot_word(arg);
                            self.cur = here;
                            res?.ok_or("a composite slot_word without a heap leaf")?
                        }
                        // `resource::track` emits `None` solely for edges proven
                        // unreachable (`meet == false`) for every lane reaching
                        // this access. Matching `lane_heap_index`, supply inert 0
                        // with no `SLOT_STRIDES` load so dead edges can never
                        // affect any active lane.
                        None => self.s.m.i32(0),
                    };
                    incoming.push((word, at));
                }
            }
        }
        self.s.m.set_phi(phi, incoming);
        Ok(())
    }

    /// The host's dword for the buffer view `src` names, when every reachable
    /// branch of `src` picks its descriptor from the view heap (`ResourceHeap`):
    /// its stride and kind ([`crate::emit::shader::SLOT_STRIDES`]), in the current
    /// block.
    pub(super) fn slot_word(&mut self, src: &Source) -> Result<Option<V>, Why> {
        match src {
            Source::Loaded { load, first } => {
                if !self.is_heap_load(*load) {
                    return Ok(None);
                }
                let key = (self.cur, *load, *first);
                if let Some(&v) = self.strides.get(&key) {
                    return Ok(Some(v));
                }
                let slot = self.heap_index(*load, *first, false)?;
                let v = self.load_clamped_slot_word(slot);
                self.strides.insert(key, v);
                Ok(Some(v))
            }
            Source::Lanes { mask, args } | Source::Select { scc: mask, args }
                if args.len() == 2 =>
            {
                let Some(key) = self.slot_word_key(src, &mut HashSet::new()) else {
                    return Ok(None);
                };
                let cache_key = (self.cur, key);
                if let Some(&v) = self.composite_strides.get(&cache_key) {
                    return Ok(Some(v));
                }
                let cond = if matches!(src, Source::Lanes { .. }) {
                    let &m = self
                        .x
                        .st
                        .masks
                        .get(mask)
                        .ok_or("a descriptor chosen per lane by an untracked mask")?;
                    self.boolean(m, self.cur)?
                } else {
                    match self.get(*mask)? {
                        Val::Bit(x) => x,
                        _ => return Err("SCC without a value"),
                    }
                };
                let (Some(set), Some(clear)) =
                    (self.slot_word(&args[0])?, self.slot_word(&args[1])?)
                else {
                    return Ok(None);
                };
                let v = self.s.m.select(self.cur, cond, set, clear);
                #[cfg(test)]
                {
                    self.slot_word_composites_emitted += 1;
                }
                self.composite_strides.insert(cache_key, v);
                Ok(Some(v))
            }
            Source::LanePhi { block, args } => {
                self.slot_word_phi(src, *block, PendingSlotWordArgsRef::LanePhi(args))
            }
            Source::Phi { block, args } => {
                self.slot_word_phi(src, *block, PendingSlotWordArgsRef::Phi(args))
            }
            _ => Ok(None),
        }
    }

    /// [`Self::slot_word`] for a `buffer_atomic_*` under [`table_atomics`]: the host's dword
    /// for the buffer view `src` names, whether the program picks it from the view heap or
    /// takes it through a descriptor table (loaded, phi, select and lane forms; `0` where a
    /// table's entry names bytes directly in the heap view), in the current block. Ported
    /// from the Arc line's `2d8345d2` onto main's slot words.
    pub(super) fn table_slot_word(&mut self, src: &Source) -> Result<Option<V>, Why> {
        let index = match src {
            Source::Built { .. } | Source::Constant(_) => return Ok(None),
            Source::Loaded { load, first } => {
                let wanted = self
                    .scalar
                    .get(load)
                    .and_then(|a| self.x.native.layout.get(a.param))
                    .is_some_and(|p| p.root == RootType::ResourceHeap || p.root == RootType::Table);
                if !wanted {
                    return Ok(None);
                }
                self.heap_index(*load, *first, false)?
            }
            Source::Phi { block, args } => self.descriptor_phi(*block, args, false, 8)?,
            Source::Select { scc, args } => self.select_index(*scc, args, false)?,
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => {
                self.lane_heap_index(src, false)?
            }
        };
        let mut v = self.load_clamped_slot_word(index);
        if self.through_tables(src, false) {
            let (in_heap, _, _) = self.in_heap(index);
            let zero = self.s.m.i32(0);
            v = self.s.m.select(self.cur, in_heap, zero, v);
        }
        Ok(Some(v))
    }

    pub(super) fn slot_word_phi(
        &mut self,
        src: &Source,
        block: usize,
        args: PendingSlotWordArgsRef<'_>,
    ) -> Result<Option<V>, Why> {
        let Some(key) = self.slot_word_key(src, &mut HashSet::new()) else {
            return Ok(None);
        };
        let join = self.block[block].expect("checked by slot_word_key");
        let cache_key = (join, key);
        if let Some(&v) = self.composite_strides.get(&cache_key) {
            return Ok(Some(v));
        }
        let phi = self.s.m.phi(join, self.s.t.i32);
        #[cfg(test)]
        {
            self.slot_word_composites_emitted += 1;
        }
        self.composite_strides.insert(cache_key, phi);
        let pending = self.x.p.blocks[block]
            .preds
            .iter()
            .any(|&q| self.block[q].is_some() && self.tail[q].is_none());
        if pending {
            let owned = match args {
                PendingSlotWordArgsRef::Phi(a) => PendingSlotWordArgs::Phi(a.to_vec()),
                PendingSlotWordArgsRef::LanePhi(a) => PendingSlotWordArgs::LanePhi(a.to_vec()),
            };
            self.pending_slot_words.push(PendingSlotWord { phi, block, args: owned });
        } else {
            self.fill_slot_word_phi(phi, block, args)?;
        }
        Ok(Some(phi))
    }

    /// [`Self::slot_word`], and with [`crate::emit::typed_table_atomics`]
    /// also of a view a descriptor table names (a table's load, or a phi,
    /// select or lanes' pick of such views): the host keeps the word for
    /// the heap slots it makes the tables' views at. 0 (a raw view) where
    /// a table's list names the bytes in the heap view
    /// ([`crate::emit::shader::BYTES_IN_HEAP`]). From YXC0915/larp-arc
    /// 1200e97 (GPL-3.0).
    pub(super) fn table_word(&mut self, src: &Source) -> Result<Option<V>, Why> {
        if let Some(word) = self.slot_word(src)? {
            return Ok(Some(word));
        }
        let index = match src {
            Source::Built { .. } | Source::Constant(_) => return Ok(None),
            Source::Loaded { load, first } => {
                let table = self
                    .scalar
                    .get(load)
                    .and_then(|a| self.x.native.layout.get(a.param))
                    .is_some_and(|p| p.root == RootType::Table);
                if !table {
                    return Ok(None);
                }
                self.heap_index(*load, *first, false)?
            }
            Source::Phi { block, args } => self.descriptor_phi(*block, args, false, 8)?,
            Source::Select { scc, args } => self.select_index(*scc, args, false)?,
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => {
                self.lane_heap_index(src, false)?
            }
        };
        let word = self.stride_at(index);
        if !self.through_tables(src, false) {
            return Ok(Some(word));
        }
        let (in_heap, _, _) = self.in_heap(index);
        let zero = self.s.m.i32(0);
        Ok(Some(self.s.m.select(self.cur, in_heap, zero, word)))
    }

    /// The dword of the host's table of strides at heap slot `index`
    /// ([`crate::emit::shader::SLOT_STRIDES`]), in the current block.
    fn stride_at(&mut self, slot: V) -> V {
        let c = self.cur;
        // Inside the table whatever the index (lanes that do not run
        // compute one too): a root view has no bounds of its own.
        let last = self.s.m.i32(crate::emit::shader::SLOT_STRIDES_COUNT - 1);
        let i32t = self.s.t.i32;
        let slot = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[slot, last]);
        let two = self.s.m.i32(2);
        let byte = self.s.m.bin(c, Bin::Shl, slot, two);
        let h = self.s.root_srv_handle(crate::emit::shader::SLOT_STRIDES);
        let iu = self.s.m.undef(self.s.t.i32);
        let mask = self.s.m.i8(1);
        let align = self.s.m.i32(4);
        let r = self.s.op(
            c,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            self.s.t.res_ret,
            139,
            &[h, byte, iu, mask, align],
        );
        let f = self.s.m.extract(c, r, 0);
        self.as_int(f)
    }

    /// The bytes by which the raw view of the buffer descriptor `src` begins
    /// before the console's view, for a descriptor from a table or the view
    /// heap (the slot's `t253` `SLOT_SHIFTS` dword, or a table word's
    /// `BYTES_IN_HEAP` offset), in the current block. None for root views
    /// (their bias is [`Self::root_bias`]) and constant descriptors.
    pub(super) fn view_shift(&mut self, src: &Source) -> Result<Option<V>, Why> {
        Ok(self.view_shift_bounded(src, true)?.map(|(v, _)| v))
    }

    /// [`Self::view_shift`] together with a statically proven upper bound on
    /// the shift in bytes. Pass `allow_in_heap = true` for raw SRVs
    /// (`props == (11, 0)`) and `false` for raw UAVs (`props == (11 | 0x1000, 0)`),
    /// where `BYTES_IN_HEAP` is never used.
    pub(super) fn view_shift_bounded(
        &mut self,
        src: &Source,
        allow_in_heap: bool,
    ) -> Result<Option<(V, u32)>, Why> {
        let index = match src {
            Source::Built { .. } | Source::Constant(_) => return Ok(None),
            Source::Loaded { load, first } => {
                let key = (self.cur, *load, *first, allow_in_heap);
                if let Some(&v) = self.shifts.get(&key) {
                    return Ok(Some(v));
                }
                let index = self.heap_index(*load, *first, false)?;
                let v = self.listed_shift_bounded(src, index, allow_in_heap);
                self.shifts.insert(key, v);
                return Ok(Some(v));
            }
            Source::Phi { block, args } => self.descriptor_phi(*block, args, false, 8)?,
            Source::Select { scc, args } => self.select_index(*scc, args, false)?,
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => {
                self.lane_heap_index(src, false)?
            }
        };
        Ok(Some(self.listed_shift_bounded(src, index, allow_in_heap)))
    }

    /// [`Self::view_shift_bounded`] of `index`, the word of `src`: the `t253`
    /// (`SLOT_SHIFTS`) dword of the word's slot (`shift_at`), or on raw SRVs
    /// (`allow_in_heap == true`) `entry << 4` when bit 31 (`BYTES_IN_HEAP`)
    /// is set. A tabled word is masked with `0xCFFF_FFFF` first: bits
    /// `28..29` (the shift the layer packed into it) are cleared and bit 31
    /// is kept for `in_heap` / `UMin`.
    ///
    /// The packed bits are not read. They hold the slot's shift as it was
    /// when the layer built the table word, while the heap slot and its
    /// `t253` dword are rewritten in place when the slot takes another view;
    /// a word built before that rewrite and read after it gives the old
    /// shift for the new view.
    pub(super) fn listed_shift_bounded(&mut self, src: &Source, index: V, allow_in_heap: bool) -> (V, u32) {
        if !self.through_tables(src, false) {
            return (self.shift_at(index), crate::emit::shader::CONSTANTS_REACH as u32);
        }
        let key = (self.cur, index, allow_in_heap);
        if let Some(&v) = self.listed_shifts.get(&key) {
            return v;
        }
        let c = self.cur;
        // There is no constant-index case to branch on: reaching here means
        // `src` goes through a table (the guard above), and a tabled word's
        // index is the `SLOT_TABLES` load `heap_slot` emits -- a runtime value,
        // never a translation-time constant. A descriptor phi, select, or
        // per-lane pick is an instruction too. Every index takes the masked
        // path below.
        let mask = self.s.m.i32(0xcfff_ffff);
        let clean_idx = self.s.m.bin(c, Bin::And, index, mask);
        let zero = self.s.m.i32(0);
        let in_heap = self.s.m.cmp(c, pred::SLT, index, zero);
        // Bit 31 (`BYTES_IN_HEAP` / `CONSTANTS_IN_HEAP`) is not a real view slot;
        // pass `0` to `shift_at` so we never index `SLOT_STRIDES_COUNT - 1` (8 MiB
        // into `t253`, which faults smaller test tables and misses L1$ at tail).
        let shift_idx = self.s.m.select(c, in_heap, zero, clean_idx);
        let shift = self.shift_at(shift_idx);
        let res = if !allow_in_heap {
            (shift, crate::emit::shader::CONSTANTS_REACH as u32)
        } else {
            let four = self.s.m.i32(4);
            let offset = self.s.m.bin(c, Bin::Shl, index, four);
            let v = self.s.m.select(c, in_heap, offset, shift);
            (v, crate::emit::shader::CONSTANTS_REACH as u32)
        };
        self.listed_shifts.insert(key, res);
        res
    }

    /// The dword of the host's table of view shifts at heap slot `index`
    /// (`shader.rs` `SLOT_SHIFTS`), in the current block.
    fn shift_at(&mut self, index: V) -> V {
        let c = self.cur;
        // Inside the table whatever the index: a root view has no bounds of
        // its own (the heap's slots all lie below its end).
        let last = self.s.m.i32(crate::emit::shader::SLOT_STRIDES_COUNT - 1);
        let i32t = self.s.t.i32;
        let slot = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[index, last]);
        let two = self.s.m.i32(2);
        let byte = self.s.m.bin(c, Bin::Shl, slot, two);
        let h = self.s.root_srv_handle(crate::emit::shader::SLOT_SHIFTS);
        // `slot <= SLOT_STRIDES_COUNT - 1` (`0x1f_ffff`), so `byte <= 0x7f_fffc <= 0x7fff_ffc0`.
        let r = self.s.raw_buffer_load_i32(c, h, byte, 1, 4, true);
        self.s.m.extract(c, r, 0)
    }

    /// The byte offset `off` through a raw view that begins `shift` bytes
    /// early (bounded by `shift_max`), in the current block: `off + shift`, or
    /// `off` itself where the sum passes 2^32.
    pub(super) fn shifted_bounded(&mut self, off: V, shift: V, shift_max: u32) -> V {
        let c = self.cur;
        let biased = self.s.m.bin(c, Bin::Add, off, shift);
        // `off <= u32::MAX - shift_max` guarantees `off + shift <= u32::MAX`
        // (cannot wrap 32 bits).
        if self.s.m.known_u32_max(off, 12) <= u32::MAX - shift_max {
            return biased;
        }
        let wrapped = self.s.m.cmp(c, pred::IULT, biased, shift);
        self.s.m.select(c, wrapped, off, biased)
    }

    /// The byte offset `off` through a raw view that begins `shift` bytes
    /// early (from [`Self::view_shift`], bounded by `CONSTANTS_REACH = 0x7fff_0000`),
    /// in the current block: `off + shift`, or `off` itself where the
    /// sum passes 2^32. An offset of 2^32 - 4, say (an element below index
    /// 0), lies outside the console's view and outside the host's, and must
    /// not wrap onto the bytes the host's view has before the console's.
    pub(super) fn shifted(&mut self, off: V, shift: V) -> V {
        let shift_max = self
            .s
            .m
            .known_u32_max(shift, 12)
            .min(crate::emit::shader::CONSTANTS_REACH as u32);
        self.shifted_bounded(off, shift, shift_max)
    }

    /// The heap index of a descriptor that may differ between lanes,
    /// computed in the current block (or, chosen by control flow, at the
    /// join).
    fn lane_heap_index(&mut self, src: &Source, sampler: bool) -> Result<V, Why> {
        match src {
            Source::Loaded { load, first } => self.heap_index(*load, *first, sampler),
            Source::Fetched { load, first } => self.fetched_index(*load, *first, sampler),
            Source::Lanes { mask, args } | Source::Select { scc: mask, args } => {
                let [a, b] = &args[..] else {
                    return Err("a descriptor chosen per lane");
                };
                let cond = if matches!(src, Source::Lanes { .. }) {
                    let &m = self
                        .x
                        .st
                        .masks
                        .get(mask)
                        .ok_or("a descriptor chosen per lane by an untracked mask")?;
                    self.boolean(m, self.cur)?
                } else {
                    match self.get(*mask)? {
                        Val::Bit(x) => x,
                        _ => return Err("SCC without a value"),
                    }
                };
                let set = self.lane_heap_index(a, sampler)?;
                let clear = self.lane_heap_index(b, sampler)?;
                Ok(self.s.m.select(self.cur, cond, set, clear))
            }
            Source::LanePhi { block, args } => {
                // Each predecessor computes its heap index at its end (what
                // it reads is there: the dwords are, on that edge); the join
                // picks the one of the edge the lane came by. An edge no
                // lane reading it takes gives index 0.
                let join =
                    self.block[*block].ok_or("a per-lane descriptor chosen by control flow")?;
                let mut incoming = Vec::new();
                for (&q, arg) in self.x.p.blocks[*block].preds.iter().zip(args) {
                    if self.block[q].is_none() {
                        continue;
                    }
                    let tail =
                        self.tail[q].ok_or("a per-lane descriptor joined from a later block")?;
                    let at = self.edges.get(&(q, *block)).copied().unwrap_or(tail);
                    let index = match arg {
                        Some(arg) => {
                            let here = std::mem::replace(&mut self.cur, at);
                            let index = self.lane_heap_index(arg, sampler);
                            self.cur = here;
                            index?
                        }
                        None => self.s.m.i32(0),
                    };
                    incoming.push((index, at));
                }
                let phi = self.s.m.phi(join, self.s.t.i32);
                self.s.m.set_phi(phi, incoming);
                Ok(phi)
            }
            _ => Err("a per-lane descriptor from neither a heap load nor a choice of them"),
        }
    }

    /// The heap index of the descriptor at dword `first` of what the global
    /// load at `load` reads, in each lane: its address (base plus offsets)
    /// over the descriptor size.
    fn fetched_index(&mut self, load: Site, first: u8, sampler: bool) -> Result<V, Why> {
        const WHY: Why = "a per-lane descriptor load";
        let a = *self
            .scalar
            .get(&load)
            .ok_or("an untracked descriptor load")?;
        let root = match self.x.native.layout.get(a.param).map(|p| p.root) {
            Some(root @ (RootType::Table | RootType::ResourceHeap | RootType::SamplerHeap)) => root,
            _ => return Err("a descriptor outside the heaps"),
        };
        let li: &Inst = &self.x.p.blocks[load.0].insts[load.1];
        let Fields::Flat {
            addr: Some(Operand::Vector { reg, .. }),
            saddr,
            offset,
            ..
        } = li.fields
        else {
            return Err(WHY);
        };
        let c = self.cur;
        // The low dword of the address: SGPR base plus VGPR offset, or the
        // VGPR pair's low half (heap addresses fit in 32 bits).
        let mut at = self.i32_of(li.read(Reg::V(reg)).ok_or(WHY)?)?;
        if let Some(Operand::Scalar { code, .. }) = saddr
            && code != NULL
        {
            let base = self.i32_of(li.read(Reg::S(code)).ok_or(WHY)?)?;
            at = self.s.m.bin(c, Bin::Add, base, at);
        }
        let k = self
            .s
            .m
            .i32((offset as i32 as u32).wrapping_add(4 * u32::from(first)));
        at = self.s.m.bin(c, Bin::Add, at, k);
        Ok(self.heap_slot(root, at, sampler))
    }

    /// The heap index of the descriptor at dword `first` of what the scalar
    /// load at `load` reads, computed in the current block.
    fn heap_index(&mut self, load: Site, first: u8, sampler: bool) -> Result<V, Why> {
        let a = *self
            .scalar
            .get(&load)
            .ok_or("an untracked descriptor load")?;
        let root = match self.x.native.layout.get(a.param).map(|p| p.root) {
            Some(root @ (RootType::Table | RootType::ResourceHeap | RootType::SamplerHeap)) => root,
            _ => return Err("a descriptor outside the heaps"),
        };
        let li: &Inst = &self.x.p.blocks[load.0].insts[load.1];
        let Fields::Smem {
            base,
            offset,
            soffset,
            ..
        } = &li.fields
        else {
            return Err("a descriptor load");
        };
        let Operand::Scalar { code, .. } = *base else {
            return Err("a descriptor load");
        };
        let c = self.cur;
        let base = li.read(Reg::S(code)).ok_or("a descriptor load")?;
        let mut addr = self.i32_of(base)?;
        let k = self
            .s
            .m
            .i32((*offset as u32).wrapping_add(4 * u32::from(first)));
        addr = self.s.m.bin(c, Bin::Add, addr, k);
        if !matches!(soffset, Operand::Scalar { code: NULL, .. }) {
            let so = self.operand(li, soffset)?;
            addr = self.s.m.bin(c, Bin::Add, addr, so);
        }
        Ok(self.heap_slot(root, addr, sampler))
    }

    /// The heap index of the descriptor at byte `addr` of what a root
    /// parameter of type `root` points at, in the current block: `addr`
    /// over the descriptor size. A view table's descriptor is the slot in
    /// dword `addr / 32` of the stage's lists
    /// ([`crate::emit::shader::SLOT_TABLES`]), and an index the program computes
    /// into the view heap stops at the end of the title's slots
    /// ([`crate::emit::shader::view_title_limit`], a null slot).
    fn heap_slot(&mut self, root: RootType, addr: V, sampler: bool) -> V {
        let c = self.cur;
        let shift = self.s.m.i32(if sampler { 4 } else { 5 });
        let index = self.s.m.bin(c, Bin::LShr, addr, shift);
        if sampler {
            return index;
        }
        let i32t = self.s.t.i32;
        match root {
            RootType::Table => {
                let two = self.s.m.i32(2);
                let byte = self.s.m.bin(c, Bin::Shl, index, two);
                let h = self.s.root_srv_handle(crate::emit::shader::SLOT_TABLES);
                // `index = addr >> 5 <= 0x07ff_ffff`, so `byte <= 0x1fff_fffc <= 0x7fff_ffc0`.
                let r = self.s.raw_buffer_load_i32(c, h, byte, 1, 4, true);
                self.s.m.extract(c, r, 0)
            }
            RootType::ResourceHeap => match crate::emit::shader::view_title_limit() {
                0 => index,
                limit => {
                    // (`dx.op.binary` UMin, as `Shader::heap_handle` clamps)
                    let end = self.s.m.i32(limit);
                    self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[index, end])
                }
            },
            _ => index,
        }
    }
}
