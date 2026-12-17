//! NVIDIA's shader heap for this executable, as the app read it from the
//! driver profile at the start, kept for the device-removal report: a heap
//! set away from the driver's 512 MiB is named there, with the way back. On
//! our testers' RTX 40 cards a heap raised to 2048 MiB lost the device in 3 of
//! 3 runs and the driver's default did not, so raising it is never advised.

use std::sync::OnceLock;

/// NVIDIA's PCI vendor id, as a DXGI adapter's `VendorId`.
const NVIDIA: u32 = 0x10DE;

/// The driver's own shader heap, MiB: what an unset profile gives.
const DRIVER_MB: u32 = 512;

/// Whether `palmline nv-profile --remove`, which takes away palmline's own
/// profile, brings back the driver's default for palmline's executable (as
/// the app found it at the start).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The profile found by the executable's name is the one that applies:
    /// palmline's own (an older launcher's `--mb`), or one set by hand.
    Ours,
    /// The driver matches the executable by its full path to another profile
    /// than its name finds: palmline's commands do not reach it.
    ByPath,
}

/// The heap in MiB as read at the start (`None` inside: the profile sets
/// none, the driver's 512 MiB) and whose profile it is. Not set: nobody read
/// it (no NVIDIA driver).
static HEAP: OnceLock<(Option<u32>, Target)> = OnceLock::new();

/// Told once by the app when it has read the driver profile.
pub fn shader_heap_is(mb: Option<u32>, target: Target) {
    let _ = HEAP.set((mb, target));
}

/// Whether the heap read at the start is the one the host device runs on:
/// the profile is read from NVIDIA's Windows driver, so only an NVIDIA
/// adapter under native Windows (not Wine, where another card or driver may
/// stand behind the same vendor id) has it.
fn heap_applies(vendor: u32, wine: bool) -> bool {
    vendor == NVIDIA && !wine
}

/// The line for a device removal: none when the heap was not read; the
/// driver's default named as such (nothing to change); a size set away from
/// it with the way back. The command names the program, never a path.
fn note(heap: Option<&(Option<u32>, Target)>) -> Option<String> {
    let (mb, target) = heap?;
    let Some(mb) = mb.filter(|&mb| mb != DRIVER_MB) else {
        return Some(format!(
            "device removal with NVIDIA's shader heap at the driver's default {DRIVER_MB} MiB, the \
             size to keep (a raised heap lost the device on RTX 40 cards)"
        ));
    };
    let fix = match target {
        Target::Ours => "go back to the driver's default with `palmline.exe nv-profile --remove`, run \
             as Administrator in palmline's folder (takes palmline's NVIDIA profile away; takes effect \
             at the next start)",
        Target::ByPath => "the driver matches palmline's executable by its full path to a profile palmline \
             nv-profile does not write; set that profile's shader heap back to the driver's default in \
             NVIDIA Profile Inspector",
    };
    Some(format!(
        "device removal with NVIDIA's shader heap set to {mb} MiB, away from the driver's default \
         {DRIVER_MB} MiB: on RTX 40 cards a heap raised to 2048 MiB lost the device in every test \
         run; {fix}"
    ))
}

/// Called once when the host device is found removed, with the host
/// adapter's vendor id: says [`note`] in the log, if there is one and the
/// heap is the host's ([`heap_applies`]).
pub(crate) fn note_removal(vendor: u32, wine: bool) {
    if !heap_applies(vendor, wine) {
        return;
    }
    if let Some(line) = note(HEAP.get()) {
        tracing::error!("{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heap_nobody_read_says_nothing() {
        assert_eq!(note(None), None);
    }

    /// The driver's default is named, with nothing to change.
    #[test]
    fn the_default_heap_is_named_as_the_one_to_keep() {
        for read in [(None, Target::Ours), (Some(512), Target::Ours), (None, Target::ByPath)] {
            let line = note(Some(&read)).unwrap();
            assert!(line.contains("default 512 MiB") && line.contains("to keep"), "{line}");
            assert!(!line.contains("--mb") && !line.contains("--remove"), "{line}");
        }
    }

    /// A raised heap gets the way back, by the program's name and never a
    /// path; never a larger size.
    #[test]
    fn a_raised_heap_gets_the_way_back() {
        for mb in [1024, 2048, 768] {
            let line = note(Some(&(Some(mb), Target::Ours))).unwrap();
            assert!(line.contains(&format!("set to {mb} MiB")), "{line}");
            assert!(line.contains("`palmline.exe nv-profile --remove`"), "{line}");
            assert!(!line.contains("--mb") && !line.contains(":\\"), "{line}");
        }
    }

    /// A full-path profile: palmline's command does not reach it, so it is
    /// not offered.
    #[test]
    fn a_profile_matched_by_path_gets_no_command() {
        let line = note(Some(&(Some(2048), Target::ByPath))).unwrap();
        assert!(line.contains("set to 2048 MiB") && line.contains("NVIDIA Profile Inspector"), "{line}");
        assert!(!line.contains("--mb") && !line.contains("--remove"), "{line}");
    }

    #[test]
    fn the_heap_is_the_hosts_only_on_nvidia_under_windows() {
        assert!(heap_applies(NVIDIA, false), "the control: NVIDIA on Windows");
        assert!(!heap_applies(NVIDIA, true), "NVIDIA's id under Wine");
        for other in [0x1002, 0x8086, 0] {
            assert!(!heap_applies(other, false), "{other:#06x}");
            assert!(!heap_applies(other, true), "{other:#06x} under Wine");
        }
    }
}
