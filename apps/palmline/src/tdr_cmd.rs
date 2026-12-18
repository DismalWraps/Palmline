//! `palmline tdr`: Windows' GPU timeout (`TdrDelay`, `TdrDdiDelay`) for slow frames.
//!
//! Windows resets a GPU that does not answer within `TdrDelay` seconds (2 by
//! default). A heavy frame or a long first build of a pipeline can take
//! longer, and the run ends in `0x887A0005`. `palmline-gpu` (`tdr.rs`) names
//! the values in the log, and after a removal with a short `TdrDelay` it names
//! this command. Nothing here runs unless the user types the command; the
//! runtime and the launcher never call it.
//!
//! - `palmline tdr` shows the values (no rights needed).
//! - `palmline tdr --delay N` raises `TdrDelay` to N and `TdrDdiDelay` to at
//!   least N (never below Windows' 5 s). It only raises: a value already at
//!   or above its target is kept. `TdrLevel` is left alone, so a hung GPU is
//!   still reset, only later. Needs an administrator terminal.
//! - `palmline tdr --remove` deletes both values: Windows' defaults again.
//!
//! Windows reads them at boot: a change takes effect after a restart.
//!
//! Under Wine these values decide nothing (the host's kernel driver resets
//! a hung GPU), so the command refuses there before it reads or writes the
//! registry.
//!
//! From larpcity/larp daf77783 (#4990, Kevin Rojo), GPL-3.0.

use palmline_gpu::tdr::{self, DEFAULT_DDI_DELAY};

/// Refuses the command under Wine, where Windows' `GraphicsDrivers` TDR
/// values do not apply.
fn check_host(wine: bool) -> anyhow::Result<()> {
    if wine {
        anyhow::bail!(
            "Windows' GPU timeout values (TdrLevel, TdrDelay, TdrDdiDelay) do not apply under Wine: \
             the host system's kernel driver decides when a hung GPU is reset"
        );
    }
    Ok(())
}

/// The values `--delay` takes, seconds. Below 5 would leave driver calls
/// less room than Windows' own `TdrDdiDelay` default.
pub const DELAYS: std::ops::RangeInclusive<u32> = DEFAULT_DDI_DELAY..=60;

fn check_delay(delay: u32) -> anyhow::Result<u32> {
    if DELAYS.contains(&delay) {
        Ok(delay)
    } else {
        anyhow::bail!("--delay {delay}: use {} to {} seconds", DELAYS.start(), DELAYS.end())
    }
}

/// What `--delay` writes, given the values the registry has now: the new
/// `TdrDelay` and `TdrDdiDelay`, `None` where the value is kept because it is
/// already at or above the target. A value is never lowered.
fn raises(delay: u32, now_delay: Option<u32>, now_ddi: Option<u32>) -> [Option<u32>; 2] {
    // Values not set are Windows' defaults: 2 s and 5 s.
    let ddi_target = delay.max(DEFAULT_DDI_DELAY);
    [
        (now_delay.unwrap_or(2) < delay).then_some(delay),
        (now_ddi.unwrap_or(DEFAULT_DDI_DELAY) < ddi_target).then_some(ddi_target),
    ]
}

fn shown(value: Option<u32>, default: &str) -> String {
    value.map_or_else(|| format!("not set (Windows' default, {default})"), |v| v.to_string())
}

fn refused(name: &str, status: u32) -> anyhow::Error {
    if status == 5 {
        anyhow::anyhow!("{name}: changing Windows' GPU timeout needs an administrator terminal")
    } else {
        anyhow::anyhow!("{name}: the registry refused the change (error {status})")
    }
}

/// `error`, naming the values that were already `what` before it, so that a
/// failure at the second value does not hide that the first one changed.
fn partly(error: anyhow::Error, done: &[&str], what: &str) -> anyhow::Error {
    if done.is_empty() {
        error
    } else {
        error.context(format!(
            "{} was already {what}; check with `palmline tdr`, undo with `palmline tdr --remove`",
            done.join(" and ")
        ))
    }
}

/// The `palmline tdr` command.
pub fn command(delay: Option<u32>, remove: bool) -> anyhow::Result<()> {
    check_host(palmline_core::wine::on_wine())?;
    let [level, now_delay, now_ddi] = tdr::read_values();
    if remove {
        let mut done: Vec<&str> = Vec::new();
        for name in ["TdrDelay", "TdrDdiDelay"] {
            tdr::delete_value(name).map_err(|s| partly(refused(name, s), &done, "removed"))?;
            done.push(name);
        }
        println!("TdrDelay and TdrDdiDelay removed (Windows' defaults: 2 s and 5 s).");
        println!("Restart Windows for it to take effect.");
        return Ok(());
    }
    let Some(delay) = delay else {
        println!("TdrLevel     {}", shown(level, "3, recover"));
        println!("TdrDelay     {}", shown(now_delay, "2 s"));
        println!("TdrDdiDelay  {}", shown(now_ddi, "5 s"));
        println!(
            "Raise them with `palmline tdr --delay {}` (administrator terminal); undo with `palmline tdr --remove`.",
            tdr::ROOMY_DELAY
        );
        return Ok(());
    };
    let delay = check_delay(delay)?;
    let [new_delay, new_ddi] = raises(delay, now_delay, now_ddi);
    if new_delay.is_none() && new_ddi.is_none() {
        println!(
            "Nothing to change: TdrDelay {} and TdrDdiDelay {} already give at least {delay} s.",
            shown(now_delay, "2 s"),
            shown(now_ddi, "5 s")
        );
        return Ok(());
    }
    let mut done: Vec<&str> = Vec::new();
    for (name, value) in [("TdrDelay", new_delay), ("TdrDdiDelay", new_ddi)] {
        if let Some(value) = value {
            tdr::set_value(name, value).map_err(|s| partly(refused(name, s), &done, "set"))?;
            done.push(name);
        }
    }
    let [_, after_delay, after_ddi] = tdr::read_values();
    println!(
        "TdrDelay {} -> {}, TdrDdiDelay {} -> {} (seconds; a value already high enough was kept).",
        shown(now_delay, "2 s"),
        shown(after_delay, "2 s"),
        shown(now_ddi, "5 s"),
        shown(after_ddi, "5 s")
    );
    println!("Restart Windows for it to take effect. Undo with `palmline tdr --remove`.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_below_windows_ddi_default_or_above_60_are_refused() {
        assert_eq!(check_delay(5).unwrap(), 5);
        assert_eq!(check_delay(10).unwrap(), 10);
        assert_eq!(check_delay(60).unwrap(), 60);
        for bad in [0, 2, 3, 4, 61] {
            assert!(check_delay(bad).is_err(), "--delay {bad}");
        }
    }

    #[test]
    fn values_not_set_are_raised_from_windows_defaults() {
        assert_eq!(raises(10, None, None), [Some(10), Some(10)]);
    }

    #[test]
    fn a_higher_value_is_never_lowered() {
        assert_eq!(raises(10, None, Some(60)), [Some(10), None]);
        assert_eq!(raises(10, Some(30), None), [None, Some(10)]);
        assert_eq!(raises(10, Some(10), Some(10)), [None, None]);
    }

    #[test]
    fn tdr_ddi_delay_never_goes_below_windows_default() {
        assert_eq!(raises(5, None, None), [Some(5), None]);
        assert_eq!(raises(5, None, Some(3)), [Some(5), Some(5)]);
    }

    #[test]
    fn a_failure_after_a_change_names_what_already_changed() {
        let first = partly(anyhow::anyhow!("TdrDelay: refused"), &[], "set");
        assert_eq!(format!("{first:#}"), "TdrDelay: refused");
        let second = partly(anyhow::anyhow!("TdrDdiDelay: refused"), &["TdrDelay"], "set");
        let said = format!("{second:#}");
        assert!(said.contains("TdrDelay was already set"), "{said}");
        assert!(said.contains("TdrDdiDelay: refused"), "{said}");
    }

    #[test]
    fn wine_is_refused_and_windows_is_not() {
        assert!(check_host(false).is_ok());
        let said = format!("{:#}", check_host(true).unwrap_err());
        assert!(said.contains("Wine"), "{said}");
        assert!(said.contains("do not apply"), "{said}");
    }
}
