//! The title's depth of field switched while it runs: the settings'
//! `depth_of_field` (`PALMLINE_DOF`, on the Mod settings page), on by
//! default, and off whatever that says while the layer's own depth of field
//! is on (`dof_custom`, `palmline_gpu::custom_dof`; [`ask_ours`]), so that the
//! two never stack.
//!
//! On is the title's own depth of field: its five functions that the hooks
//! sit in front of (`palmline_game::hooks::DepthOfField`) run as they were,
//! and the hooks only read [`SWITCH`]. Off, each takes the title's own way
//! to no depth of field: the effect's update finds its active mode cleared
//! ([`updating`]), the focus range comes out empty, the focus planes are
//! reset, and the two gates the post-processing asks answer no. Switched on
//! again, the update gets its configured mode back once, and from then on
//! the title has it as before. The hooks: `apps/palmline` `hooks/dof.rs`.
//!
//! Ported from Nesyth's ReVictory-RT (GPL-3.0), Nesyth/ReVictory-RT at
//! 75cc47a, `crates/victory-loader/src/postfx.rs` (its depth of field;
//! credited in NOTICE.md): the five hooks and what each does when off.
//! There the update writes the active mode on every call; here only on the
//! way back on.
//!
//! Shader programs of the effect were tried first and do not switch it:
//! the composite swapped for the title's `CS_SkipComposite` with the
//! prefilter and blur passes ended left black tiles, and ending only the
//! blur passes left stale, smeared ones (the blur writes the out-of-focus
//! tiles itself). `palmline_gpu::dof` lists those programs.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use palmline_game::hooks::DepthOfField;

/// Depth of field off.
pub const OFF: u8 = 0;
/// Depth of field on: the title's own.
pub const ON: u8 = 1;
/// Switched on again after off: on, and the effect's update has not had
/// its configured mode back yet.
pub const BACK_ON: u8 = 2;

/// [`OFF`], [`ON`] or [`BACK_ON`]. The hooks' own code reads the byte:
/// anything but [`OFF`] is on, and only [`ON`] lets the update run
/// without a look at its object.
pub static SWITCH: AtomicU8 = AtomicU8::new(ON);

/// Where the effect's object keeps its modes, for this build.
static TABLE: OnceLock<&'static DepthOfField> = OnceLock::new();

/// The title's option (`depth_of_field`) and whether the layer's own depth
/// of field is on; the switch is on when the first is and the second is not.
static TITLE_ASKED: AtomicBool = AtomicBool::new(true);
static OURS: AtomicBool = AtomicBool::new(false);

/// The option's value (`crate::settings`): in effect from the title's next
/// call of each function.
pub fn ask(on: bool) {
    TITLE_ASKED.store(on, Ordering::Release);
    take_asked();
}

/// Whether the layer's own depth of field is on (`crate::settings`): while
/// it is, the title's is off, and the option's value is in effect again
/// once it is off.
pub fn ask_ours(on: bool) {
    if OURS.swap(on, Ordering::AcqRel) != on {
        tracing::info!(
            "depth of field: the title's own {} ({})",
            if on { "off while ours is on" } else { "as its option says" },
            if on { "dof_custom" } else { "dof_custom off" }
        );
    }
    take_asked();
}

/// The switch as the title's option and ours ask it.
fn take_asked() {
    let on = TITLE_ASKED.load(Ordering::Acquire) && !OURS.load(Ordering::Acquire);
    ask_in(&SWITCH, on);
}

/// Whether the title's depth of field is asked for by its option (the
/// layer's own may keep it off: [`switched_on`]).
pub fn asked() -> bool {
    TITLE_ASKED.load(Ordering::Acquire)
}

/// Whether the title's depth of field is on now.
pub fn switched_on() -> bool {
    SWITCH.load(Ordering::Acquire) != OFF
}

fn ask_in(switch: &AtomicU8, on: bool) {
    let was = if on {
        // From off only: on stays on, and a pending give-back stays pending.
        match switch.compare_exchange(OFF, BACK_ON, Ordering::AcqRel, Ordering::Acquire) {
            Ok(was) | Err(was) => was,
        }
    } else {
        switch.swap(OFF, Ordering::AcqRel)
    };
    if (was != OFF) != on {
        tracing::info!("depth of field: {}", if on { "on" } else { "off" });
    }
}

/// The hooks are about to be placed for this build. Call before them.
pub fn hooked(table: &'static DepthOfField) {
    let _ = TABLE.set(table);
}

/// At the entry of the effect's update, while the switch is not [`ON`]: the
/// object's active mode and prepared flag are cleared while off, and the
/// active mode is the configured one again on the first call after the
/// switch came back on.
///
/// # Safety
/// `dof` is the effect's object the update was called with, readable and
/// writable at the table's offsets, on the thread that runs the update.
pub unsafe fn updating(dof: *mut u8) {
    let Some(table) = TABLE.get() else { return };
    // SAFETY: the caller's object.
    unsafe { update_in(&SWITCH, table, dof) };
}

/// [`updating`] with its switch.
///
/// # Safety
/// As [`updating`].
unsafe fn update_in(switch: &AtomicU8, table: &DepthOfField, dof: *mut u8) {
    if dof.is_null() {
        return;
    }
    // SAFETY: (whole block) fields of the caller's object at the table's
    // offsets: two u32 modes and a byte.
    unsafe {
        match switch.load(Ordering::Acquire) {
            OFF => {
                dof.add(table.prepared_at).write(0);
                dof.add(table.active_mode_at).cast::<u32>().write_unaligned(0);
            }
            BACK_ON => {
                let configured = dof.add(table.configured_mode_at).cast::<u32>().read_unaligned();
                dof.add(table.active_mode_at).cast::<u32>().write_unaligned(configured);
                // Unless it was switched off again meanwhile.
                let _ = switch.compare_exchange(BACK_ON, ON, Ordering::AcqRel, Ordering::Acquire);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use palmline_game::hooks::Function;

    const NONE: Function = Function { rva: 0, entry: &[], rip_relative: &[] };
    const TABLE: DepthOfField = DepthOfField {
        update: NONE,
        focus_range: NONE,
        focus_planes: NONE,
        bokeh_enabled: NONE,
        focus_planes_enabled: NONE,
        heads: [&[]; 5],
        configured_mode_at: 0xA4,
        active_mode_at: 0x1B8,
        prepared_at: 0x278,
    };

    fn mode(object: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(object[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn off_clears_the_mode_and_back_on_gives_the_configured_one_back_once() {
        let switch = AtomicU8::new(ON);
        let mut object = vec![0u8; 0x280];
        object[0xA4..0xA8].copy_from_slice(&2u32.to_le_bytes());
        object[0x1B8..0x1BC].copy_from_slice(&3u32.to_le_bytes());
        object[0x278] = 1;
        // SAFETY: (each call) a buffer of the test's own, long enough.
        let update = |object: &mut Vec<u8>| unsafe { update_in(&switch, &TABLE, object.as_mut_ptr()) };

        // On: the title's own, even an active mode that is not the configured one.
        update(&mut object);
        assert_eq!((mode(&object, 0x1B8), object[0x278]), (3, 1));

        ask_in(&switch, false);
        update(&mut object);
        assert_eq!((mode(&object, 0x1B8), object[0x278]), (0, 0));

        ask_in(&switch, true);
        assert_eq!(switch.load(Ordering::Relaxed), BACK_ON);
        object[0x278] = 1;
        update(&mut object);
        assert_eq!((mode(&object, 0x1B8), object[0x278]), (2, 1));
        assert_eq!(switch.load(Ordering::Relaxed), ON);

        // Once: what the title does with the mode afterwards is its own.
        object[0x1B8..0x1BC].copy_from_slice(&5u32.to_le_bytes());
        update(&mut object);
        assert_eq!(mode(&object, 0x1B8), 5);
    }

    #[test]
    fn on_while_on_takes_nothing_back() {
        let switch = AtomicU8::new(ON);
        ask_in(&switch, true);
        assert_eq!(switch.load(Ordering::Relaxed), ON);
        ask_in(&switch, false);
        ask_in(&switch, true);
        ask_in(&switch, true);
        assert_eq!(switch.load(Ordering::Relaxed), BACK_ON);
        ask_in(&switch, false);
        assert_eq!(switch.load(Ordering::Relaxed), OFF);
    }
}
