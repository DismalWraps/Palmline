//! Dispatches and mesh dispatches on the host, and the stand-in for the
//! indirect light after the programs it follows.

use std::sync::atomic::Ordering;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

use super::{DISPATCHED, DRAWN, DROPPED, Prepare, Root, State};
use super::indirect::{group_base, order_compute_output};
#[cfg(feature = "diagnostics")]
use super::report::dropped;

impl State {
    /// Runs a dispatch on the host. `threads`: x, y and z count threads
    /// (`DispatchX` with the hardware's `USE_THREAD_DIMENSIONS`), else
    /// thread groups.
    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, threads: bool) {
        if crate::pipeline::is_skipped(self.pipeline as This) {
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        // The console's structure builder never runs (`crate::bvh`): reached only with its
        // calls not hooked.
        if crate::pipeline::is_builder(self.pipeline as This) {
            list.draw_counts.dropped();
            once!("ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run");
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_why_of(
                self.pipeline as This,
                "a stage of the console's ray-tracing structure builder, which never runs".to_owned(),
            );
            return;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            once!(
                pipeline = format_args!("{:#x}", self.pipeline),
                "dispatch: dropped, no host pipeline"
            );
            list.draw_counts.dropped();
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                self.list_dropped_roots(list, Some([x, y, z]));
            }
            return;
        };
        if !p.compute {
            once!("dispatch: dropped, with a graphics pipeline");
            return;
        }
        if !self.bind(list, p, true) {
            list.draw_counts.dropped();
            return;
        }
        // A held ray-tracing dispatch: its outputs filled with fallbacks, it does not run.
        if crate::rt::take_fill(list) {
            self.host_compute_lost();
            list.draw_counts.dropped();
            return;
        }
        // A listed program's dispatch waits for earlier compute UAV access
        // (`crate::exposure_barrier`, Intel cards by default).
        crate::exposure_barrier::before(list, p);
        let asked = [x, y, z];
        let [x, y, z] = if threads { groups_of(p, asked) } else { asked };
        #[cfg(feature = "diagnostics")]
        if threads {
            let all = |n: [u32; 3]| n.iter().map(|n| u64::from(*n)).product();
            crate::list::note_dispatch_x(all(asked), all([x, y, z]));
        }
        let groups = [x, y, z];
        let ([x, y, z], cut) = clamp_direct_dispatch(groups, group_base(p).is_some());
        if cut {
            once!(
                asked = format_args!("{}x{}x{}", groups[0], groups[1], groups[2]),
                sent = format_args!("{x}x{y}x{z}"),
                pipeline = %p.name,
                "dispatch: more than 65,535 groups in a dimension, past D3D12's limit, cut to 65,535"
            );
        }
        // (Nothing on a host that is no Intel adapter's; two programs' dispatches on one.)
        for stage in &p.stages {
            crate::barriers::exposure_wait(list, &stage.shader.hash);
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("dispatch"));
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, true, || format!("dispatch {x}x{y}x{z}"));
        match group_base(p) {
            Some((param, dword)) if x > crate::indirect::PART => {
                // More than the host runs in one dimension: in parts.
                // SAFETY: an open list with everything set; the parameter
                // and dword are the pipeline's.
                unsafe {
                    let mut base = 0;
                    while base < x {
                        list.list.SetComputeRoot32BitConstant(param, base, dword);
                        list.list.Dispatch((x - base).min(crate::indirect::PART), y, z);
                        base += crate::indirect::PART;
                    }
                    list.list.SetComputeRoot32BitConstant(param, 0, dword);
                }
                self.sent.forget(true, param);
            }
            // SAFETY: an open list with everything set.
            _ => unsafe { list.list.Dispatch(x, y, z) },
        }
        order_compute_output(list, p);
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, true, None);
        DISPATCHED.fetch_add(1, Ordering::Relaxed);
        self.after_reflection_filter(list, p);
        // Without host ray tracing: the stand-in for the indirect light after the programs it
        // follows (`crate::ambient`).
        let gps = crate::gps_line::wanted();
        let dof = crate::custom_dof::wanted();
        if crate::ambient::on() || gps || dof {
            let role = p.stages.first().and_then(|s| crate::ambient::role_of(&s.shader));
            if crate::ambient::on()
                && let Some(role) = role
            {
                self.ambient(list, role);
            }
            // The gps route on the road (`crate::gps_line`) is painted from the depth the
            // resolve has just read.
            if gps && role == Some(crate::ambient::Role::Resolve) {
                self.gps_line(list);
            }
            // Our depth of field (`crate::custom_dof`) keeps the same depth in metres.
            if dof && role == Some(crate::ambient::Role::Resolve) {
                self.custom_dof(list);
            }
        }
    }

    /// After a dispatch of the title's spatial filter of its reflections: the reflections'
    /// hit distances for Ray Reconstruction and, asked for, its raw light in place of the
    /// filtered (`crate::rr::reflections`). Nothing for any other program, or with the option
    /// off.
    pub(super) fn after_reflection_filter(&mut self, list: &HostList, p: &HostPipeline) {
        if !crate::rr::reflections::wanted()
            || !p.stages.first().is_some_and(|s| crate::rr::reflections::follows(&s.shader.hash))
        {
            return;
        }
        let roots = &self.compute;
        let view = |(slot, dword): (u8, u32)| match roots.get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        if crate::rr::reflections::after_filter(list, view) {
            self.after_foreign(list);
        }
    }

    /// The depth of field of ours: the depth in metres and the Auto focus
    /// kept after the title's resolve of the screen probes' light, from the
    /// depth in the dispatch's tables (`crate::custom_dof`).
    fn custom_dof(&mut self, list: &HostList) {
        let roots = &self.compute;
        let view = |(slot, dword): (u8, u32)| match roots.get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        if crate::custom_dof::after_resolve(list, view) {
            self.after_foreign(list);
        }
    }

    /// The gps route on the road painted after the title's resolve of the screen probes'
    /// light, from the depth in the dispatch's tables (`crate::gps_line`).
    fn gps_line(&mut self, list: &HostList) {
        let roots = &self.compute;
        let view = |(slot, dword): (u8, u32)| match roots.get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        if crate::gps_line::after_resolve(list, view) {
            self.after_foreign(list);
        }
    }

    /// The stand-in for the indirect light after a dispatch of a program it follows
    /// (`crate::ambient`), given the views of the dispatch's tables. What it records sets state
    /// of its own: the title's is set again at the next draw or dispatch.
    fn ambient(&mut self, list: &HostList, role: crate::ambient::Role) {
        let roots = &self.compute;
        let view = |(slot, dword): (u8, u32)| match roots.get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        if crate::ambient::after(list, role, view) {
            self.after_foreign(list);
        }
    }

    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        if self.masked_out() || self.depth_mesh_left_out() {
            return;
        }
        // More than 65,535 groups in a dimension is undefined on the host
        // (D3D12's limit); cut to that, said once.
        let x = if x > 65_535 {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(groups = x, "a mesh dispatch over 65,535 groups is cut to 65,535"));
            65_535
        } else {
            x
        };
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let prepared = self.prepare_for(list, false, true);
        if prepared == Prepare::MaskedOut {
            return;
        }
        let ran = prepared == Prepare::Ready;
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("mesh {x}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("mesh"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded = self.record_before(list, false, || format!("mesh {x}"));
            // SAFETY: an open list with everything set. Every host list is
            // a list 7 (`HostList::list7`, the same object), which is a list
            // 6: no interface asked for per dispatch.
            unsafe { list.list7.DispatchMesh(x, 1, 1) };
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
            self.gbuffer_drawn(list, x != 0);
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

/// A direct dispatch's groups cut to D3D12's limit of 65,535 per dimension:
/// more is undefined on the host (the driver may drop the dispatch or stop
/// the device), as for mesh dispatches. With a group base `x` is left as
/// asked, for the caller runs it in parts; `y` and `z` are always cut. Says
/// whether anything was cut.
fn clamp_direct_dispatch(groups: [u32; 3], has_group_base: bool) -> ([u32; 3], bool) {
    let max = crate::indirect::PART;
    let x = if has_group_base { groups[0] } else { groups[0].min(max) };
    let out = [x, groups[1].min(max), groups[2].min(max)];
    (out, out != groups)
}

/// The thread groups that hold `threads` threads in each dimension of a
/// compute pipeline's program: each count divided by the console program's
/// group size, rounded up. The host starts every lane of the last group.
fn groups_of(p: &HostPipeline, threads: [u32; 3]) -> [u32; 3] {
    let Some(stage) = p.stages.first() else { return threads };
    let Some(group) = stage.translated().threads.filter(|g| !g.contains(&0)) else {
        once!(
            pipeline = %p.name,
            "dispatch: counted in threads, of a program without a thread-group size; the counts are dispatched as \
             groups"
        );
        return threads;
    };
    std::array::from_fn(|d| threads[d].div_ceil(group[d]))
}

#[cfg(test)]
mod tests {
    use super::clamp_direct_dispatch;

    #[test]
    fn direct_dispatches_are_cut_to_the_group_limit() {
        const MAX: u32 = 65_535;
        // Within the limit nothing changes, with or without a group base.
        for base in [false, true] {
            assert_eq!(clamp_direct_dispatch([MAX, MAX, MAX], base), ([MAX, MAX, MAX], false));
            assert_eq!(clamp_direct_dispatch([1, 1, 1], base), ([1, 1, 1], false));
        }
        // Without a group base every dimension is cut.
        assert_eq!(clamp_direct_dispatch([MAX + 1, 1, 1], false), ([MAX, 1, 1], true));
        assert_eq!(clamp_direct_dispatch([u32::MAX, MAX + 1, 2], false), ([MAX, MAX, 2], true));
        assert_eq!(clamp_direct_dispatch([1, 1, MAX + 1], false), ([1, 1, MAX], true));
        // With one, x is left for the caller to run in parts; y and z are cut.
        assert_eq!(clamp_direct_dispatch([131_072, 1, 1], true), ([131_072, 1, 1], false));
        assert_eq!(clamp_direct_dispatch([131_072, MAX + 1, 2], true), ([131_072, MAX, 2], true));
        assert_eq!(crate::indirect::PART, MAX, "the limit is D3D12's");
    }
}
