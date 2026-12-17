//! Pipelines left out by hash (`PALMLINE_LEAVE_OUT`) or on AMD cards whose
//! driver loses the device or crashes on them.

use std::sync::{Arc, OnceLock};

use crate::pipeline::Shader;

/// Breakable-glass alpha prepass pixel shader that crashes AMD's `amdxc64`
/// shader compiler on RX 9060 XT / 9070 XT (RDNA 3/4). Skipped automatically
/// on AMD GPUs under Windows (not under Wine, where RADV compiles it) unless
/// `PALMLINE_AMD_GLASS_PREPASS=1`; `0` skips it on any card.
const AMD_GLASS_PREPASS: &str = "cad3ecfdcdcf2a7d";

/// Parses `PALMLINE_LEAVE_OUT` hashes (with an optional `0x` prefix) and invalid entries.
fn parse_leave_out(value: Option<&str>) -> (Vec<String>, Vec<String>) {
    let mut hashes = Vec::new();
    let mut invalid = Vec::new();
    for raw in value.unwrap_or_default().split(',') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        let hash = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token)
            .to_ascii_lowercase();
        if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            if !hashes.contains(&hash) {
                hashes.push(hash);
            }
        } else {
            invalid.push(token.to_owned());
        }
    }
    (hashes, invalid)
}

/// Shader hashes whose pipelines are skipped via `PALMLINE_LEAVE_OUT=<hash>[,...]`.
fn leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        let value = std::env::var("PALMLINE_LEAVE_OUT").ok();
        let (hashes, invalid) = parse_leave_out(value.as_deref());
        if !invalid.is_empty() {
            tracing::warn!(
                invalid = ?invalid,
                valid = hashes.len(),
                "PALMLINE_LEAVE_OUT ignored invalid shader hash entries"
            );
        }
        hashes
    })
}

fn amd_glass_left_out(shaders: &[Arc<Shader>]) -> bool {
    static ASKED: OnceLock<Option<bool>> = OnceLock::new();
    let asked = *ASKED.get_or_init(|| palmline_core::switch::asked("PALMLINE_AMD_GLASS_PREPASS"));
    let skip = glass_skipped(asked, || {
        static IS_WINDOWS_AMD: OnceLock<bool> = OnceLock::new();
        *IS_WINDOWS_AMD.get_or_init(|| !crate::host::on_wine() && crate::host::host().is_some_and(|h| h.is_amd()))
    });
    skip && shaders
        .iter()
        .any(|s| s.hash.eq_ignore_ascii_case(AMD_GLASS_PREPASS))
}

/// The alpha prepass pixel program of car lamp lenses (PS_AlphaPrepass): on AMD cards its
/// pipelines are left out by default ([`lens_prepass_left_out`]), which takes away the "TV
/// static" sparkle on head and tail lamp lenses there, by day and night (the lens itself is
/// drawn by other programs and stays). Provisional, until the program's translation is fixed
/// on AMD. From ka1qux/clancy-larp 751ec93 (GPL-3.0-or-later).
const AMD_LENS_PREPASS: &str = "3f1c61d954b46f31";

/// Whether the lamp lens prepass is left out, by `PALMLINE_AMD_SKIP_LENS_PREPASS` (`asked`:
/// an off word draws it): on AMD cards only (`is_amd`), whatever it says elsewhere.
fn lens_prepass_left_out(is_amd: bool, asked: Option<bool>) -> bool {
    is_amd && asked != Some(false)
}

fn amd_lens_left_out(shaders: &[Arc<Shader>]) -> bool {
    static OUT: OnceLock<bool> = OnceLock::new();
    let out = *OUT.get_or_init(|| {
        let is_amd = crate::host::host().is_some_and(|h| h.is_amd());
        let out = lens_prepass_left_out(is_amd, palmline_core::switch::asked("PALMLINE_AMD_SKIP_LENS_PREPASS"));
        if is_amd {
            tracing::info!(left_out = out, "pipelines: the lamp lens prepass on this AMD card (PALMLINE_AMD_SKIP_LENS_PREPASS=0 draws it)");
        }
        out
    });
    out && shaders.iter().any(|s| s.hash.eq_ignore_ascii_case(AMD_LENS_PREPASS))
}

/// Whether the glass prepass is left out, by `PALMLINE_AMD_GLASS_PREPASS`
/// (`asked`: an on word keeps it, an off word leaves it out), else where AMD's
/// Windows compiler runs (`windows_amd`).
pub(super) fn glass_skipped(asked: Option<bool>, windows_amd: impl FnOnce() -> bool) -> bool {
    asked.map_or_else(windows_amd, |keep| !keep)
}

/// Mesh program at whose `DispatchMesh` AMD's RX 9000 driver loses the device
/// (page fault, 0x887A0006): every GPU crash record with breadcrumbs from an
/// RX 9000 card that stopped at one of two programs stopped at this one or at
/// [`AMD_MESH_ASKED`] (larp-amd #65 on an RX 9060 XT, play logs 18 and 20 at the
/// gun shop; wizardslop #10, the zoom-in at the bachelor party). Left out by
/// default on an RX 9000 card under Windows ([`amd_leave_out`]).
/// iceboerg00/larp-amd a8ec6b5 (GPL-3.0).
pub(super) const AMD_MESH_RX9000: &str = "06a8af4c912176a2";

/// The other mesh program such records stopped at (larp-amd #68 on an RX 9070 XT,
/// play log 17). Fewer reports: left out only when `PALMLINE_AMD_LEAVE_OUT` names it.
pub(super) const AMD_MESH_ASKED: &str = "4cc64e0e379e2541";

/// Whether an AMD card's PCI device id is an RX 9000 card (RDNA 4: Navi 48
/// 0x7550, Navi 44 0x7590), by the id and not by its driver.
pub(super) fn amd_rx9000(device_id: u32) -> bool {
    device_id & 0xff00 == 0x7500
}

/// The programs `PALMLINE_AMD_LEAVE_OUT` leaves out on an AMD card: unset or
/// `default`, [`AMD_MESH_RX9000`] on an RX 9000 card (`rx9000`: under Windows
/// only, the crash records are amdxc64's) and none on others; `off` (or `0`,
/// `none`), none; else a list of `default`, `on` (or `1`: that program on any
/// AMD card, an RX 7000 too) and 16-digit hashes, as
/// `default,4cc64e0e379e2541`. A list without `default` replaces it.
pub(super) fn amd_leave_out_list(value: Option<&str>, rx9000: bool) -> Vec<String> {
    let value = value.map(str::trim).filter(|v| !v.is_empty()).unwrap_or("default");
    if matches!(value.to_ascii_lowercase().as_str(), "off" | "0" | "none") {
        return Vec::new();
    }
    let mut list = Vec::new();
    for token in value.split(',').map(|t| t.trim().to_ascii_lowercase()) {
        let add = match token.as_str() {
            "default" if rx9000 => AMD_MESH_RX9000.to_owned(),
            "default" => continue,
            "on" | "1" => AMD_MESH_RX9000.to_owned(),
            h if h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()) => token,
            _ => continue,
        };
        if !list.contains(&add) {
            list.push(add);
        }
    }
    list
}

/// [`amd_leave_out_list`] for this host: none on a card that is not AMD's.
fn amd_leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        let ids = crate::host::host().and_then(|h| h.adapter_ids());
        match ids {
            Some((0x1002, device)) => amd_leave_out_list(
                std::env::var("PALMLINE_AMD_LEAVE_OUT").ok().as_deref(),
                amd_rx9000(device) && !crate::host::on_wine(),
            ),
            _ => Vec::new(),
        }
    })
}

/// Why [`amd_leave_out`] leaves `hash` out, for the log.
fn amd_leave_out_why(hash: &str) -> &'static str {
    match hash {
        AMD_MESH_RX9000 => {
            "AMD RX 9000: the driver loses the device at this mesh program's dispatch (PALMLINE_AMD_LEAVE_OUT=off draws it)"
        }
        AMD_MESH_ASKED => "AMD: named in PALMLINE_AMD_LEAVE_OUT (mesh program of a second crash record)",
        _ => "AMD: named in PALMLINE_AMD_LEAVE_OUT",
    }
}

/// Says once, at the first pipeline the host makes (at the start), which
/// programs' pipelines this run leaves out by name and why.
fn say_left_out() {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        let mut out: Vec<String> = Vec::new();
        for h in leave_out() {
            out.push(format!("{h} (named in PALMLINE_LEAVE_OUT)"));
        }
        for h in amd_leave_out() {
            if !leave_out().contains(h) {
                out.push(format!("{h} ({})", amd_leave_out_why(h)));
            }
        }
        if !out.is_empty() {
            tracing::info!(
                count = out.len(),
                "pipelines left out (their draws and dispatches are skipped): {}",
                out.join("; ")
            );
        }
    });
}

pub(crate) fn left_out(shaders: &[Arc<Shader>]) -> Option<&'static str> {
    say_left_out();
    if !leave_out().is_empty() && shaders.iter().any(|s| leave_out().contains(&s.hash)) {
        return Some("named in PALMLINE_LEAVE_OUT");
    }
    if let Some(s) = shaders.iter().find(|s| amd_leave_out().iter().any(|h| s.hash.eq_ignore_ascii_case(h))) {
        return Some(amd_leave_out_why(&s.hash.to_ascii_lowercase()));
    }
    if amd_glass_left_out(shaders) {
        return Some("AMD amdxc64 breakable-glass prepass crash workaround (PALMLINE_AMD_GLASS_PREPASS=1 keeps it)");
    }
    if amd_lens_left_out(shaders) {
        return Some("the lamp lens prepass on AMD (PALMLINE_AMD_SKIP_LENS_PREPASS=0 draws it)");
    }
    None
}

#[cfg(test)]
mod leave_out_tests {
    use super::{lens_prepass_left_out, parse_leave_out};

    #[test]
    fn the_lens_prepass_is_left_out_on_amd_only_unless_kept() {
        assert!(lens_prepass_left_out(true, None));
        assert!(lens_prepass_left_out(true, Some(true)));
        assert!(!lens_prepass_left_out(true, Some(false)));
        assert!(!lens_prepass_left_out(false, None));
        assert!(!lens_prepass_left_out(false, Some(true)));
    }

    #[test]
    fn parses_prefixed_and_unprefixed_hashes_case_insensitively() {
        let (hashes, invalid) = parse_leave_out(Some(
            " 0xC10E7D95D8266D2A, 0X43FC2AF1F70920F1, c10e7d95d8266d2a, ",
        ));
        assert_eq!(hashes, [
            "c10e7d95d8266d2a",
            "43fc2af1f70920f1",
        ]);
        assert!(invalid.is_empty());
    }

    #[test]
    fn reports_non_hash_tokens_and_ignores_empty_entries() {
        let (hashes, invalid) = parse_leave_out(Some(" , all,not-a-hash,0x,1234, "));
        assert!(hashes.is_empty());
        assert_eq!(invalid, ["all", "not-a-hash", "0x", "1234"]);
        assert_eq!(parse_leave_out(None), (Vec::new(), Vec::new()));
        assert_eq!(parse_leave_out(Some(" , ")), (Vec::new(), Vec::new()));
    }
}
