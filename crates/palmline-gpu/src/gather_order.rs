//! Full ordering barriers around the indirect dispatches of the ray-traced gathers
//! (`PALMLINE_RT_GATHER_BARRIER`, `PALMLINE_RT_PRIMARY_ISOLATE`). GPL-3.0-or-later.
//!
//! The two indirect gather programs that trace the world's far field, `3592426e3e9142d8`
//! (Primary_GatherVBuffer_WithFar) and `b58eb3ca6ee46427` (IrradianceCache_GatherVBuffer_WithFar),
//! get a global barrier ALL / COMMON to ALL / COMMON ([`crate::barriers::FULL`]) before their
//! indirect execution; `b58eb3ca` also after it. The primary gather's "isolation" puts one before
//! and one after it. Without them an RX 7900 GRE lost its card on the primary gather's indirect
//! execution, and an Intel Arc card hung (`DXGI_ERROR_DEVICE_HUNG`) within a second of the first
//! indirect primary gather on entering the world: the same programs our own RX 7900 XT hangs
//! (0x887A0006) stopped in. The clamp of their records (`crate::indirect::GUARDED`) bounds what a
//! bad record asks; these barriers order the execution against the work around it. The two are
//! different mitigations and both stand.
//!
//! Defaults by card ([`by_card`]): AMD RDNA 2 and RDNA 3 both, RDNA 4 the barriers and the
//! isolation only on Navi 48, every Intel card both, NVIDIA and AMD's older chips none. Only a
//! dispatch whose program traces a host structure (`Plan::structures`) gets them: with ray
//! tracing off the programs run no ray query and nothing is added.

use std::sync::OnceLock;

use crate::host::HostList;
use crate::pipeline::host::HostPipeline;

/// Primary_GatherVBuffer_WithFar.
pub(crate) const PRIMARY_WITH_FAR: &str = "3592426e3e9142d8";
/// IrradianceCache_GatherVBuffer_WithFar.
pub(crate) const GATHER_WITH_FAR: &str = "b58eb3ca6ee46427";

const AMD: u32 = 0x1002;
const INTEL: u32 = 0x8086;
/// Navi 48 (RX 9070, 9070 XT, 9070 GRE): the RDNA 4 chip that keeps the isolation.
const NAVI_48: u32 = 0x7550;

/// An AMD chip's architecture, by its PCI device id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AmdArch {
    Gcn,
    Rdna1,
    Rdna2,
    Rdna3,
    Rdna4,
    Unknown,
}

/// The architecture of AMD's chip of PCI device id `device`: the desktop ranges and the APUs
/// with RDNA 2 / RDNA 3 graphics (Rembrandt, Raphael, Phoenix, Hawk Point, Strix).
fn amd_arch(device: u32) -> AmdArch {
    match device {
        0x7310..=0x736F => AmdArch::Rdna1,
        0x73A0..=0x743F | 0x163F | 0x164E | 0x1681 => AmdArch::Rdna2,
        0x7440..=0x74FF | 0x150E | 0x15BF | 0x15C8 | 0x1586 | 0x1900 | 0x1901 => AmdArch::Rdna3,
        0x7540..=0x75FF => AmdArch::Rdna4,
        0x6600..=0x69FF => AmdArch::Gcn,
        _ => AmdArch::Unknown,
    }
}

/// The defaults on a card of PCI `vendor` and `device`: `[barriers, isolation]`.
fn by_card(vendor: u32, device: u32) -> [bool; 2] {
    match vendor {
        INTEL => [true, true],
        AMD => match amd_arch(device) {
            AmdArch::Rdna2 | AmdArch::Rdna3 => [true, true],
            AmdArch::Rdna4 => [true, device == NAVI_48],
            AmdArch::Gcn | AmdArch::Rdna1 | AmdArch::Unknown => [false, false],
        },
        _ => [false, false],
    }
}

/// A switch's value: `1`/`on` on, `0`/`off` off, anything else (or unset) the default.
fn asked(value: Option<&str>) -> Option<bool> {
    match value.map(str::trim) {
        Some(v) if v == "1" || v.eq_ignore_ascii_case("on") => Some(true),
        Some(v) if v == "0" || v.eq_ignore_ascii_case("off") => Some(false),
        _ => None,
    }
}

/// `[barriers, isolation]` on a card of `vendor` / `device` with the two switches' values. The
/// isolation's default follows the barriers': switching the barriers off switches it off too
/// unless it is asked for itself.
fn decide(vendor: u32, device: u32, gather: Option<&str>, primary: Option<&str>) -> [bool; 2] {
    let [card_gather, card_isolate] = by_card(vendor, device);
    let regular = asked(gather).unwrap_or(card_gather);
    [regular, asked(primary).unwrap_or(regular && card_isolate)]
}

/// The host card's `[barriers, isolation]`, read once (said then).
fn decided() -> [bool; 2] {
    static ON: OnceLock<[bool; 2]> = OnceLock::new();
    *ON.get_or_init(|| {
        let (vendor, device) = crate::host::host().and_then(|h| h.adapter_ids()).unwrap_or((0, 0));
        let gather = std::env::var("PALMLINE_RT_GATHER_BARRIER").ok();
        let primary = std::env::var("PALMLINE_RT_PRIMARY_ISOLATE").ok();
        let [regular, isolate] = decide(vendor, device, gather.as_deref(), primary.as_deref());
        tracing::info!(
            on = regular,
            "ray tracing gathers: full barriers before the indirect far-field gathers on card {vendor:04x}:{device:04x} \
             ({}; PALMLINE_RT_GATHER_BARRIER=0/1)",
            if asked(gather.as_deref()).is_some() { "asked" } else { "by card" },
        );
        tracing::info!(
            on = isolate,
            "ray tracing gathers: primary gather isolated by a full barrier on both sides on card {vendor:04x}:{device:04x} \
             ({}; PALMLINE_RT_PRIMARY_ISOLATE=0/1)",
            if asked(primary.as_deref()).is_some() { "asked" } else { "by card" },
        );
        [regular, isolate]
    })
}

/// The barriers a dispatch of program `hash` gets: `(before, after)`. `traces`: the program
/// traces a host structure. `on` gives `[barriers, isolation]` and is asked only for a live
/// gather.
fn order(hash: &str, traces: bool, on: impl FnOnce() -> [bool; 2]) -> (bool, bool) {
    if !traces || !matches!(hash, PRIMARY_WITH_FAR | GATHER_WITH_FAR) {
        return (false, false);
    }
    let [regular, isolate] = on();
    if hash == PRIMARY_WITH_FAR && isolate {
        return (true, true);
    }
    if !regular {
        return (false, false);
    }
    (true, hash == GATHER_WITH_FAR)
}

/// What [`before`] decided for the dispatch, for [`after`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct After(bool);

/// Before an indirect dispatch with compute pipeline `p` bound on `list`, after its bind: the
/// barrier before it, if its program is a live gather and the card or switch wants one. What to
/// record after the execution comes back for [`after`].
pub(crate) fn before(list: &HostList, p: &HostPipeline) -> After {
    let Some(stage) = p.stages.first() else { return After::default() };
    let (first, last) = order(stage.shader.hash.as_str(), stage.plan.structures, decided);
    if first {
        crate::barriers::full_order(list, "before a ray-traced gather");
        said(stage.shader.hash.as_str());
    }
    After(last)
}

/// After the indirect execution [`before`] was asked for: the barrier after it, if wanted.
pub(crate) fn after(list: &HostList, after: After) {
    if after.0 {
        crate::barriers::full_order(list, "after a ray-traced gather");
    }
}

/// The first barrier for each of the two programs is said.
fn said(hash: &str) {
    static PRIMARY: std::sync::Once = std::sync::Once::new();
    static GATHER: std::sync::Once = std::sync::Once::new();
    let once = if hash == PRIMARY_WITH_FAR { &PRIMARY } else { &GATHER };
    once.call_once(|| {
        tracing::info!(program = hash, "ray tracing gathers: first full barrier recorded around an indirect gather of {hash}")
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const NVIDIA: u32 = 0x10de;

    #[test]
    fn defaults_follow_the_card() {
        // RX 6800 XT (Navi 21), RX 7900 XT (Navi 31), RX 7600 (Navi 33): both.
        assert_eq!(by_card(AMD, 0x73bf), [true, true]);
        assert_eq!(by_card(AMD, 0x744c), [true, true]);
        assert_eq!(by_card(AMD, 0x7480), [true, true]);
        // RDNA 4: the barriers; isolation on Navi 48 only.
        assert_eq!(by_card(AMD, 0x7550), [true, true]);
        assert_eq!(by_card(AMD, 0x7590), [true, false]);
        // RX 5700 XT (RDNA 1), Vega and Polaris: none.
        assert_eq!(by_card(AMD, 0x731f), [false, false]);
        assert_eq!(by_card(AMD, 0x67df), [false, false]);
        // Intel always, NVIDIA never.
        assert_eq!(by_card(INTEL, 0xe20b), [true, true]);
        assert_eq!(by_card(INTEL, 0x56a0), [true, true]);
        assert_eq!(by_card(NVIDIA, 0x2684), [false, false]);
        assert_eq!(by_card(0, 0), [false, false]);
    }

    #[test]
    fn switches_override_the_card() {
        assert_eq!(decide(NVIDIA, 0x2684, Some("1"), None), [true, false]);
        assert_eq!(decide(NVIDIA, 0x2684, Some("1"), Some("1")), [true, true]);
        assert_eq!(decide(NVIDIA, 0x2684, None, Some("on")), [false, true]);
        assert_eq!(decide(AMD, 0x744c, Some("0"), None), [false, false]);
        assert_eq!(decide(AMD, 0x744c, Some(" off "), Some("1")), [false, true]);
        assert_eq!(decide(AMD, 0x744c, None, Some("0")), [true, false]);
        // Unreadable values keep the card's default.
        assert_eq!(decide(AMD, 0x744c, Some("yes"), Some("")), [true, true]);
    }

    #[test]
    fn only_live_gathers_get_barriers() {
        let all = || [true, true];
        // Not tracing (ray tracing off): nothing, and the switch is not asked.
        assert_eq!(order(PRIMARY_WITH_FAR, false, || panic!("asked")), (false, false));
        // Another program, even one the clamp guards: nothing, not asked.
        assert_eq!(order("aeb93e0888250bd3", true, || panic!("asked")), (false, false));
        assert_eq!(order(PRIMARY_WITH_FAR, true, all), (true, true));
        assert_eq!(order(GATHER_WITH_FAR, true, all), (true, true));
    }

    #[test]
    fn primary_is_isolated_only_with_the_isolation() {
        // Barriers alone: the primary gets one before, the cache gather one on each side.
        assert_eq!(order(PRIMARY_WITH_FAR, true, || [true, false]), (true, false));
        assert_eq!(order(GATHER_WITH_FAR, true, || [true, false]), (true, true));
        // Isolation alone: the primary is isolated, the cache gather gets nothing.
        assert_eq!(order(PRIMARY_WITH_FAR, true, || [false, true]), (true, true));
        assert_eq!(order(GATHER_WITH_FAR, true, || [false, true]), (false, false));
        assert_eq!(order(PRIMARY_WITH_FAR, true, || [false, false]), (false, false));
    }

    /// The indirect path asks [`before`] after the bind and before the execution, and
    /// [`after`] after it.
    #[test]
    fn the_indirect_path_records_them_around_the_execution() {
        let text = include_str!("draw/indirect.rs");
        let first = text.find("crate::gather_order::before(list, p)").expect("before is called");
        let bind = text.find("if self.bind(list, p, true)").expect("bind");
        let run = text.find("list.list.ExecuteIndirect(").expect("execution");
        let last = text.find("crate::gather_order::after(list, ").expect("after is called");
        assert!(bind < first && first < run && run < last);
    }
}
