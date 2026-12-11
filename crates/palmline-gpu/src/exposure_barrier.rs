//! A UAV barrier before every dispatch of a listed compute program (`PALMLINE_EXPOSURE_BARRIER`,
//! [`crate::arc::exposure_barrier_on`]). Idea and analysis from larpcity/larp issue #1156
//! (emil-011); our own implementation. GPL-3.0-or-later.
//!
//! The title's auto exposure runs two dispatches back to back on the same two 1024-byte UAV
//! buffers with no barrier of its own between them: program `d511f57ab09c0a90` (1x1x1) sets up
//! a histogram or exposure state, program `214cae4f6e1ef745` (15x1x1) adds into it with
//! atomics. On Intel Arc cards (a B580 under Mesa's ANV; A750 and B580 under Windows reported
//! the same) the two overlapped: the exposure ran away and the whole 3D picture went white,
//! the HUD not. A barrier before every dispatch of the second program left 0 of 768 sampled
//! frames white there, against 429 of 969 without; one barrier a frame.
//!
//! The barrier is `crate::barriers::UAV_BEFORE`, a global barrier from compute shaders'
//! unordered access to compute shaders' unordered access: the enhanced form of a UAV barrier
//! with no resource, narrowed to compute, not a full flush. It cannot name the two buffers: a
//! title buffer's bytes are served by whichever host buffer holds their address, so no one host
//! resource stands for it (`crate::barriers`' notes). Whether a pipeline's program is listed is
//! read once, when its host pipeline is made (`crate::pipeline::host::Stage::uav_barrier`); a
//! dispatch looks at that one flag, and at the switch only when it is set.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::host::HostList;
use crate::pipeline::host::HostPipeline;

/// The programs whose dispatches get the barrier, by their log hash (the first 8 bytes of their
/// container's BLAKE3): the auto exposure's accumulation.
const LISTED: [u64; 1] = [0x214c_ae4f_6e1e_f745];

/// Whether the program of log hash `hash` is [`LISTED`].
pub(crate) fn listed(hash: u64) -> bool {
    LISTED.contains(&hash)
}

/// Whether the program of log hash `hash` (16 hex digits, as `crate::pipeline::Shader::hash`)
/// is [`LISTED`]; not for another text.
pub(crate) fn listed_hex(hash: &str) -> bool {
    hash.len() == 16 && u64::from_str_radix(hash, 16).is_ok_and(listed)
}

/// Whether a dispatch gets the barrier: its program is `listed` and the switch is `on` (asked
/// only for a listed program).
fn wanted(listed: bool, on: impl FnOnce() -> bool) -> bool {
    listed && on()
}

/// The barrier was recorded once (said then).
static SAID: AtomicBool = AtomicBool::new(false);

/// Before a dispatch with compute pipeline `p` bound on `list`, after its bind: the barrier, if
/// its program is listed and the switch is on. The first one is said, with its program.
pub(crate) fn before(list: &HostList, p: &HostPipeline) {
    let Some(stage) = p.stages.first() else { return };
    if !wanted(stage.uav_barrier, crate::arc::exposure_barrier_on) {
        return;
    }
    crate::barriers::uav_before(list);
    if !SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(
            program = %stage.shader.hash,
            "PALMLINE_EXPOSURE_BARRIER: a UAV barrier (compute UAV to compute UAV, no resource) was recorded before a \
             dispatch of {}; every dispatch of a listed program gets one",
            stage.shader.hash,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The accumulation is listed, by number and by its log text; the program before it and
    /// others are not.
    #[test]
    fn only_listed_programs_match() {
        assert!(listed(0x214c_ae4f_6e1e_f745));
        assert!(listed_hex("214cae4f6e1ef745"));
        assert!(listed_hex("214CAE4F6E1EF745"));
        // The exposure's set-up program, dispatched just before it: no barrier.
        assert!(!listed(0xd511_f57a_b09c_0a90));
        assert!(!listed_hex("d511f57ab09c0a90"));
        assert!(!listed_hex("be1e7049f0bd75d0"));
        assert!(!listed(0));
        assert!(!listed_hex(""));
        assert!(!listed_hex("0x214cae4f6e1ef745"));
        assert!(!listed_hex("214cae4f6e1ef74"));
        assert!(!listed_hex("214cae4f6e1ef745 "));
        assert!(!listed_hex("+14cae4f6e1ef745"));
    }

    /// A dispatch gets the barrier only with a listed program and the switch on; for another
    /// program the switch is not even asked.
    #[test]
    fn a_barrier_only_for_a_listed_program_with_the_switch_on() {
        assert!(wanted(true, || true));
        assert!(!wanted(true, || false));
        assert!(!wanted(false, || true));
        assert!(!wanted(false, || panic!("the switch is asked for a program not listed")));
    }

    /// A direct dispatch and an indirect one ask the same: each calls [`before`] (the one
    /// place that reads the predicate) with the pipeline it bound, once, after the bind and
    /// before the host's dispatch call. Compared in the two files' text: a `HostPipeline`
    /// holds a pipeline state and a root signature, which only a device makes.
    #[test]
    fn direct_and_indirect_dispatches_ask_the_same() {
        const CALL: &str = "crate::exposure_barrier::before(list, p);";
        for (file, text, bind, run) in [
            ("draw/dispatch.rs", include_str!("draw/dispatch.rs"), "if !self.bind(list, p, true)", "list.list.Dispatch("),
            (
                "draw/indirect.rs",
                include_str!("draw/indirect.rs"),
                "DISPATCH => self.bind(list, p, true)",
                "list.list.ExecuteIndirect(",
            ),
        ] {
            assert_eq!(text.matches(CALL).count(), 1, "{file}: one call");
            let at = text.find(CALL).unwrap_or_default();
            assert!(text.find(bind).is_some_and(|b| b < at), "{file}: the call follows the bind");
            assert!(text.find(run).is_some_and(|r| r > at), "{file}: the call precedes the dispatch");
        }
    }
}
