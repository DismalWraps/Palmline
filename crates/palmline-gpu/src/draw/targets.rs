//! Render targets and depth: set on the host list, noted as the draws use
//! them, and the draws into a target the title presents.

#[cfg(feature = "diagnostics")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::HostList;
use crate::object::This;

use super::State;
use super::built::gbuffer_target;
#[cfg(feature = "diagnostics")]
use super::CELLS_READ;

/// What a depth view does with its texture ([`depth_state`]): writes it
/// or only tests it, as the legacy state of each
/// (`crate::host::HostList::uses`).
const DEPTH_WRITE: u32 = 0x10;

pub(super) const DEPTH_READ: u32 = 0x20;

impl State {
    /// Render targets and depth, set on the host list at once.
    pub(crate) fn set_targets(&mut self, list: &HostList, handles: &[u64], depth: u64) {
        if crate::host::host().is_none() {
            return;
        }
        self.target_handles.clear();
        self.target_handles.extend_from_slice(handles);
        self.depth_handle = depth;
        self.targets_set = true;
        self.target_views.clear();
        for &h in handles {
            match crate::descriptor::rtv_record(h) {
                Some(record) => self.target_views.push(record),
                None => once!(
                    handle = format_args!("{h:#x}"),
                    "render target: no recorded view"
                ),
            }
        }
        self.depth_view = crate::descriptor::dsv_record(depth);
        if self.depth_view.is_some_and(|record| crate::resource::depth_and_unordered(record.resource)) {
            crate::resource::DEPTH_UNORDERED[1].fetch_add(1, Ordering::Relaxed);
        }
        self.targets_viewed(list, true);
    }

    /// The title bound targets in `list`: `bind`, where they may be its
    /// G-buffer pass. Any bind of the title's takes the place of the pass
    /// bound before it.
    pub(super) fn gbuffer_bound(&mut self, list: &HostList, bind: Option<&crate::rr::gbuffer::Bind>) {
        self.pending_gbuffer = bind.and_then(|bind| crate::rr::gbuffer::note_bind(list, bind));
    }

    /// A draw was recorded into `list` that draws something or not, as far as
    /// the recording tells (`draws`): the first that does into a bound
    /// G-buffer pass makes the pass the list's latest for ray reconstruction.
    /// Every other draw pays for one check.
    #[inline]
    pub(super) fn gbuffer_drawn(&mut self, list: &HostList, draws: bool) {
        if self.pending_gbuffer.is_some() {
            self.record_gbuffer(list, draws);
        }
    }

    #[cold]
    fn record_gbuffer(&mut self, list: &HostList, draws: bool) {
        if !draws {
            return;
        }
        if let Some(pass) = self.pending_gbuffer.take() {
            list.rr.note_gbuffer(pass, crate::frame::current(), list.id());
        }
    }

    /// The targets the title set last, set on `list`: host views of the
    /// views its handles named then. `title_bind`: the title sets them now;
    /// not where they are set again behind work of the layer's, which is no
    /// bind of the title's and leaves the G-buffer pass it bound as it is.
    pub(super) fn targets_viewed(&mut self, list: &HostList, title_bind: bool) {
        let Some(host) = crate::host::host() else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        self.targets_noted = None;
        self.targets.clear();
        let mut rtvs = std::mem::take(&mut self.scratch.rtvs);
        rtvs.clear();
        // One atomic load while ray reconstruction is off; else only a bind
        // of the G-buffer pass's shape gathers its targets, on the stack.
        let mut gbuffer = (title_bind && crate::rr::gbuffer::wants(self.target_views.len(), self.depth_view.is_some()))
            .then(crate::rr::gbuffer::Bind::default);
        for record in &self.target_views {
            let host_copy = crate::resource::host_copy(record.resource);
            if let Some(bind) = gbuffer.as_mut() {
                bind.push(gbuffer_target(record.resource, host_copy.as_ref().map(|c| &c.texture), record.desc().as_ref()));
            }
            let Some(copy) = host_copy else {
                // A typed null view (or a target without a host copy) still
                // takes its slot: left out, the next live target would move
                // into it and the pixel shader's outputs reach the wrong
                // targets. A view of neither a texture nor a description has
                // nothing to stand for and is left out.
                let desc = record.desc();
                if !record.resource.is_null() || desc.is_some_and(|d| d.Format.0 != 0 || d.ViewDimension.0 != 0) {
                    rtvs.push(host.target_view(rtvs.len() as u32, None, desc.as_ref(), &[]).0);
                }
                continue;
            };
            self.targets.push(record.resource as usize);
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            // (A view the host would refuse is a typed null view in its
            // slot: `Host::target_view`.)
            rtvs.push(host.target_view(rtvs.len() as u32, Some(&copy.texture), record.desc().as_ref(), copy.casts()).0);
        }
        self.depth = 0;
        self.depth_state = DEPTH_WRITE;
        let dsv = self.depth_view.and_then(|record| {
            let copy = crate::resource::host_copy(record.resource)?;
            let desc = record.depth_desc();
            // A depth view the host would refuse is not bound (`Host::dsv`).
            let handle = host.dsv(&copy.texture, desc.as_ref(), copy.casts())?;
            self.depth = record.resource as usize;
            self.depth_state = depth_state(&copy.texture, desc.as_ref());
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            Some(handle)
        });
        if title_bind {
            self.gbuffer_bound(list, gbuffer.as_ref());
        }
        self.targets_key = self.targets.iter().fold(self.depth as u64, |key, &t| key.rotate_left(17) ^ t as u64) << 2 | 2;
        // SAFETY: an open list; the views were just made.
        unsafe {
            list.list.OMSetRenderTargets(
                rtvs.len() as u32,
                (!rtvs.is_empty()).then_some(rtvs.as_ptr()),
                false,
                dsv.as_ref().map(std::ptr::from_ref),
            )
        };
        self.scratch.rtvs = rtvs;
    }

    /// The bound targets for a zone's name (`crate::cardzones`): the size
    /// of the first one's texture (the depth texture's with none), and how
    /// many there are.
    pub(super) fn targets_name(&self) -> std::borrow::Cow<'static, str> {
        let first = self.targets.first().copied().or((self.depth != 0).then_some(self.depth));
        let Some(texture) = first.and_then(|t| crate::resource::host_resource(t as crate::object::This)) else {
            return "draws, no target".into();
        };
        // SAFETY: a live host texture.
        let desc = unsafe { texture.GetDesc() };
        let depth = if self.depth != 0 { " and depth" } else { "" };
        match self.targets.len() {
            0 => format!("draws {}x{}, depth only", desc.Width, desc.Height).into(),
            1 => format!("draws {}x{}, 1 target{depth}", desc.Width, desc.Height).into(),
            n => format!("draws {}x{}, {n} targets{depth}", desc.Width, desc.Height).into(),
        }
    }

    /// The render targets and the depth texture noted as the draw uses
    /// them (`HostList::uses`: the title's barriers have them in the
    /// layouts it needs), unless the list's last uses are as the last note
    /// of these targets left them.
    pub(super) fn targets_used(&mut self, list: &HostList) {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        const RENDER_TARGET: u32 = 0x4;
        let depth_state = if self.depth == 0 { 0 } else { self.depth_state };
        if self.targets_noted == Some((list.uses_key(), depth_state)) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::TARGETS_SKIPPED, 1);
                self.check_targets(list, RENDER_TARGET, depth_state);
            }
            return;
        }
        for &t in &self.targets {
            crate::list::uses(list, t as This, RENDER_TARGET);
        }
        if self.depth != 0 {
            crate::list::uses(list, self.depth as This, depth_state);
        }
        self.targets_noted = Some((list.uses_key(), depth_state));
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::TARGETS_NOTED, 1);
    }

    /// Diagnostics builds, at skipped notes: each target and the
    /// depth texture looked up in the list's last uses; one whose last use
    /// is another than the draw's counted, the first 16 said.
    #[cfg(feature = "diagnostics")]
    fn check_targets(&self, list: &HostList, target_state: u32, depth_state: u32) {
        use crate::descriptor::host::drawstat;
        let wanted = self
            .targets
            .iter()
            .map(|&t| (t, target_state))
            .chain((self.depth != 0).then_some((self.depth, depth_state)));
        for (t, state) in wanted {
            let Some(copy) = crate::resource::host_copy_made(t as This) else { continue };
            drawstat::add(drawstat::TARGETS_COMPARED, 1);
            let want = crate::host::use_class(crate::host::legal_for(copy.flags(), state));
            let found = list.last_use(&copy);
            if found == Some(want) {
                continue;
            }
            drawstat::add(drawstat::TARGETS_DIFFERENT, 1);
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::warn!(
                    texture = format_args!("{t:#x}"),
                    wanted = format_args!("{want:#x}"),
                    found = ?found,
                    key = ?list.uses_key(),
                    "bind path check: a draw skipped the note of its targets with a target last used otherwise (the \
                     first 16 are said)"
                );
            }
        }
    }

    /// With frame generation (`crate::hudless`), before a draw into one
    /// colour target without depth: if the target is one the title
    /// presents, the draw is told there, where the colour without the
    /// interface is copied in front of the title's interface composite.
    /// `triangle`: one triangle, one instance (the composite's shape).
    /// Only copies and barriers are recorded; the target is moved back to
    /// a render target by the draw's own preparation.
    pub(super) fn before_shown_target(&mut self, list: &HostList, triangle: bool) {
        if self.depth != 0 {
            return;
        }
        let &[target] = self.targets.as_slice() else {
            return;
        };
        let Some(p) = crate::pipeline::peek_host_pipeline(self.pipeline as This) else {
            return;
        };
        if p.compute || p.mesh {
            return;
        }
        // The gps route on the road goes in before the interface (and
        // before the copy of the colour without it, of which it is part).
        if crate::gps_line::before_composite(list, target as This, p, triangle) {
            self.after_foreign(list);
        }
        // Our depth of field (`crate::custom_dof`) over the scene and the
        // route on the road, under the interface; before the copy of the
        // colour without it, of which it is part.
        if crate::custom_dof::before_composite(list, target as This, p, triangle) {
            self.after_foreign(list);
        }
        if crate::hudless::wanted() {
            crate::hudless::before_target_draw(list, target as This, p, triangle);
        }
    }
}

/// What a depth view does with its texture: `DEPTH_READ` if the view
/// writes no plane the format has (the title's read-only flags, with
/// which the host view is made), else `DEPTH_WRITE`
/// (`State::targets_used` notes each).
pub(super) fn depth_state(texture: &ID3D12Resource, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>) -> u32 {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let Some(desc) = desc else {
        return DEPTH_WRITE;
    };
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut needed = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        needed |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    if desc.Flags.0 & needed == needed {
        DEPTH_READ
    } else {
        DEPTH_WRITE
    }
}
