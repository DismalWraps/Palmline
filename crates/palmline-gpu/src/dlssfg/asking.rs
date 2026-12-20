//! The count of frames and the generator asked for, what each generator
//! offers, and what the settings menu says of them.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, MutexGuard, OnceLock};

use super::{
    ASKED, ASKED_GENERATOR, FSR_RUNS, FSR_VERSIONS, GAVE_UP, Generator, MOST_GENERATED,
    NO_UPSCALER, OFFERED,
};

/// Why `generator` has no answer of [`prepare`](super::prepare)'s: the layer
/// does not answer the title's upscaler. Where that is because the
/// generator's own runtime is not there (no `fsr\` or `dlss\` folder, as
/// with an UPDATE package extracted alone), that is what is said: it is what
/// the user can mend (#4191).
fn not_prepared(generator: Generator) -> String {
    let upscaler = match generator {
        Generator::Dlss => Some(crate::dlss::DLSS),
        Generator::Fsr => Some(crate::dlss::FSR),
        Generator::Ditto => Some(crate::dlss::DITTO),
        Generator::Mvfg => None,
    };
    no_upscaler(upscaler.and_then(crate::dlss::why_missing))
}

/// [`not_prepared`]'s words, by why the generator's runtime is not there.
fn no_upscaler(runtime: Option<&str>) -> String {
    match runtime {
        Some(why) => format!("its runtime is not there ({why}), so the layer does not answer the title's upscaler"),
        None => NO_UPSCALER.to_owned(),
    }
}

/// `generator` can generate in this run.
fn can(generator: Generator) -> bool {
    GAVE_UP[generator.index()].get().is_none() && matches!(OFFERED[generator.index()].get(), Some(Ok(_)))
}

/// The most frames `generator` can generate to one of the title's, or why
/// it cannot in this run.
pub(super) fn offered_by(generator: Generator) -> Result<u32, String> {
    if let Some(why) = GAVE_UP[generator.index()].get() {
        return Err(format!("given up for the rest of the run: {why}"));
    }
    let raw = OFFERED[generator.index()].get().cloned().unwrap_or_else(|| Err(not_prepared(generator)))?;
    Ok(match generator {
        Generator::Dlss => crate::mfg::effective_max_generated(raw).clamp(1, MOST_GENERATED),
        _ => raw,
    })
}

/// The generator [`ask_generator`] named; unless it named one, DLSS where it
/// can generate, else FSR where it can.
fn chosen() -> Generator {
    match ASKED_GENERATOR.load(Relaxed) {
        1 => Generator::Dlss,
        2 => Generator::Fsr,
        3 => Generator::Mvfg,
        4 => Generator::Ditto,
        _ if !can(Generator::Dlss) && can(Generator::Fsr) => Generator::Fsr,
        _ => Generator::Dlss,
    }
}

/// For the settings menu: why no generator can generate in this run, each
/// one's reason; `None` while one can.
pub fn unavailable() -> Option<String> {
    let mut reasons = Vec::new();
    for g in Generator::ALL {
        match offered_by(g) {
            Ok(_) => return None,
            Err(why) => reasons.push(format!("{}: {why}", g.name())),
        }
    }
    Some(reasons.join("; "))
}

/// The generator that generates when frames are asked for, and the most
/// frames it can generate to one of the title's (DLSS 1 to 3, FSR 1); or
/// why there is no frame generation in this run (no upscaler of the
/// layer's, no camera hook, an old driver, no AMD runtime, given up after
/// failures, ...).
pub fn offered() -> Result<(Generator, u32), String> {
    let generator = chosen();
    offered_by(generator).map(|most| (generator, most)).map_err(|why| {
        if ASKED_GENERATOR.load(Relaxed) == 0 {
            let fsr = offered_by(Generator::Fsr).err().unwrap_or_default();
            format!("DLSS: {why}; FSR: {fsr}")
        } else {
            format!("{}: {why}", generator.name())
        }
    })
}

/// Asks for `count` frames generated to each of the title's (0: off), from
/// any thread at any time; taken at the title's next present. What will be
/// generated: `count` within what [`offered`] says, 0 where it offers none.
pub fn ask(count: u32) -> u32 {
    ASKED.store(count.min(MOST_GENERATED), Relaxed);
    wanted().1
}

/// Asks for a generator (1 DLSS, 2 FSR, 3 MVFG, 4 DittoSR; `None`: the
/// default, DLSS where it can generate, else FSR), from any thread at any
/// time; taken at the title's next present.
pub fn ask_generator(which: Option<u32>) {
    ASKED_GENERATOR.store(
        match which {
            Some(n @ (1..=4)) => n,
            _ => 0,
        },
        Relaxed,
    );
}

/// For the settings menu: how frame generation stands against what was
/// asked for, and which generator generates; empty while none is asked for.
pub fn status() -> String {
    // Intel's frame generation, asked for the run, stands in for the others.
    if let Some(said) = crate::xefg::status() {
        return said;
    }
    let asked = asked();
    if asked == 0 {
        return String::new();
    }
    if let Some(said) = crate::slfg::status() {
        return said;
    }
    let (generator, most) = match offered() {
        Ok(found) => found,
        Err(why) => return palmline_core::i18n::format("status.not_there", &[&why]),
    };
    // The layer's upscaler, whose dispatch gives the inputs: as the title
    // was last told, without fixing what it is told first.
    if !crate::dlss::on() {
        return palmline_core::i18n::text("status.fg_needs_upscaler").to_owned();
    }
    // (held to what the display shows, as [`wanted`] does)
    let most = most.min(display_most());
    let count = asked.min(most);
    let mut said = if (running(), generated_each()) != (Some(generator), count) {
        palmline_core::i18n::format("status.fg_next_present", &[&generator.name()])
    } else {
        match generator {
            Generator::Dlss => palmline_core::i18n::format("status.fg_dlss_active", &[&count, &(count + 1)]),
            Generator::Fsr => palmline_core::i18n::format("status.fg_fsr_active", &[&count, &(count + 1), &fsr_version()]),
            Generator::Mvfg => palmline_core::i18n::format("status.fg_mvfg_active", &[&count, &(count + 1)]),
            Generator::Ditto => palmline_core::i18n::format("status.fg_ditto_active", &[&count, &(count + 1)]),
        }
    };
    if asked > most {
        said.push(' ');
        said.push_str(&palmline_core::i18n::format("status.fg_most", &[&(most + 1)]));
    }
    if generator == Generator::Dlss
        && let Some(note) = crate::mfg::status_note()
    {
        said.push(' ');
        said.push_str(&note);
    }
    said
}

/// The version of FSR frame generation that runs: the one AMD's runtime
/// named for the last context made, else the newest it offers, which it
/// makes unless told otherwise.
fn fsr_version() -> String {
    held(&FSR_RUNS).clone().unwrap_or_else(|| {
        FSR_VERSIONS.get().and_then(|v| v.first()).map_or_else(|| "?".to_owned(), |v| format!("{v} (offered)"))
    })
}

/// What was asked for.
pub(super) fn asked() -> u32 {
    ASKED.load(Relaxed)
}

/// The generator asked for, and the count asked for within what it offers
/// and what the display shows ([`display_most`]).
pub(super) fn wanted() -> (Generator, u32) {
    let generator = chosen();
    match offered_by(generator) {
        Ok(most) if can(generator) => (generator, asked().min(most).min(display_most())),
        _ => (generator, 0),
    }
}

/// The switch that lifts [`display_most`]'s hold.
const ANY_RATE: &str = "PALMLINE_FG_ANY_RATE";

/// The most frames generated to each of the title's that the display can
/// show while the title keeps 30 frames a second. A picture past the
/// display's refresh is not shown, but it still takes one of the title's
/// frames: on a 60 Hz display 3x left the title 15 frames a second (an RTX
/// 5070 Ti: 45 shown, 15 played, against 43 played without generation). At
/// least 1 (2x, when asked). For every generator that picks a count: NGX's,
/// AMD's, the layer's own and DittoSR's here, Streamline's in
/// `crate::slfg`, Intel's XeSS in `crate::xefg`.
/// `PALMLINE_FG_ANY_RATE=1`, or a refresh Windows does not say, leaves the
/// count as asked.
pub(crate) fn display_most() -> u32 {
    static MOST: OnceLock<u32> = OnceLock::new();
    *MOST.get_or_init(|| {
        if any_rate() {
            return u32::MAX;
        }
        display_refresh().map_or(u32::MAX, generated_for_refresh)
    })
}

/// `PALMLINE_FG_ANY_RATE=1`: the count is not held to the display.
fn any_rate() -> bool {
    std::env::var(ANY_RATE).is_ok_and(|v| v.trim() == "1")
}

/// The generated count a display of `hz` leaves the title 30 frames a
/// second at, at least 1.
fn generated_for_refresh(hz: u32) -> u32 {
    (hz / 30).saturating_sub(1).max(1)
}

/// The main display's refresh rate, when Windows says it (read once).
fn display_refresh() -> Option<u32> {
    static HZ: OnceLock<Option<u32>> = OnceLock::new();
    *HZ.get_or_init(|| {
        use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
        // SAFETY: plain data, all zero bits valid.
        let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
        mode.dmSize = size_of::<DEVMODEW>() as u16;
        // SAFETY: a DEVMODEW with its size set, as the call asks; a null
        // device name is the display the calling thread runs on.
        let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
        // (0 and 1 stand for the hardware's default rate)
        (ok != 0 && mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency)
    })
}

/// The start's line on the display's hold, said whatever it is.
pub(super) fn display_line(asked: u32) -> String {
    let most = display_most();
    match display_refresh() {
        Some(hz) if most < asked => format!(
            "frame generation held to {}x at most (asked {}x): the display refreshes {hz} times a second, and \
             pictures past that are not shown but take the title's frames ({ANY_RATE}=1 lifts it)",
            most + 1,
            asked + 1
        ),
        Some(hz) => format!(
            "frame generation: the display refreshes {hz} times a second, up to {}x keeps the title at 30 frames \
             a second{}",
            generated_for_refresh(hz) + 1,
            if most == u32::MAX { format!(" ({ANY_RATE}=1: not held)") } else { String::new() }
        ),
        None => "frame generation: the display's refresh is not known, the count is as asked".to_owned(),
    }
}

/// The frames generated to each of the title's as of its last present (0:
/// off), and the generator (its index and one; 0: off); changed only by
/// [`switch`], under the lock of [`PRESENTING`], which holds a presenting
/// side exactly while they are not 0.
pub(super) static GENERATED_EACH: AtomicU32 = AtomicU32::new(0);

pub(super) static RUNNING: AtomicU32 = AtomicU32::new(0);

/// The frames generated to each of the title's now (0: off).
pub fn generated_each() -> u32 {
    GENERATED_EACH.load(Relaxed)
}

/// The generator that generates now.
pub fn running() -> Option<Generator> {
    Generator::ALL.into_iter().find(|g| g.index() as u32 + 1 == RUNNING.load(Relaxed))
}

pub(super) fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The frames asked to be generated to each of the title's (0 off, up to
/// five), as asked, whether or not a generator can make them: Streamline's
/// frame generation (`crate::slfg`) says itself what the card gives, and
/// the swap chain's back buffers count frame generation that is asked for.
pub(crate) fn asked_count() -> u32 {
    asked()
}

#[cfg(test)]
mod display_tests {
    /// The count a display leaves the title 30 frames a second at.
    #[test]
    fn a_display_keeps_the_title_at_30_frames_a_second() {
        assert_eq!(super::generated_for_refresh(60), 1); // 2x
        assert_eq!(super::generated_for_refresh(50), 1); // 2x, the least
        assert_eq!(super::generated_for_refresh(30), 1);
        assert_eq!(super::generated_for_refresh(120), 3); // 4x
        assert_eq!(super::generated_for_refresh(144), 3);
        assert_eq!(super::generated_for_refresh(165), 4);
        assert_eq!(super::generated_for_refresh(240), 7);
    }
}

#[cfg(test)]
mod tests {
    use super::{NO_UPSCALER, no_upscaler};

    /// #4191: with no `fsr\` folder the menu said only that the layer does
    /// not answer the title's upscaler, not that the runtime is missing.
    #[test]
    fn a_generator_not_prepared_says_why_its_runtime_is_not_there() {
        let said = no_upscaler(Some("no fsr/amd_fidelityfx_loader_dx12.dll"));
        assert!(said.starts_with("its runtime is not there (no fsr/amd_fidelityfx_loader_dx12.dll)"), "{said}");
        assert_eq!(no_upscaler(None), NO_UPSCALER);
    }
}
