//! The processor check at start.
//!
//! A build made for newer processors (the Linux build's default
//! `-C target-cpu=x86-64-v3`: AVX, AVX2, BMI1/2, FMA, F16C, LZCNT, MOVBE; or
//! `target-cpu=native` on another PC) raises an illegal-instruction fault
//! (0xC000001D) at the first such instruction on an older processor,
//! somewhere deep in the program, which reads like a random crash. This
//! check runs first in `main` and names what is missing instead: on stderr
//! (the terminal under Wine, the run's log file on Windows) and in a message
//! box.
//!
//! Only the features this build was compiled to use are asked for, so the
//! default Windows build (plain x86-64) never stops here. `is_x86_feature_detected!`
//! cannot be used: with a feature enabled at compile time it folds to `true`.
//! The check reads CPUID and XCR0 itself. It is best effort: the compiler
//! may use the newer instructions in any code, this check's own included,
//! but it is kept small and runs before anything else.
//!
//! From ByBogdy's victory-bogdy (GPL-3.0-or-later), `apps/bogdy/src/cpu_check.rs`;
//! here the features asked for follow the build's own target features.

/// The process' exit code when the processor lacks a feature the build uses
/// (not 3, `abort()`'s; not 78, an unsupported GPU's).
const EXIT_UNSUPPORTED_CPU: i32 = 79;

#[cfg(target_arch = "x86_64")]
mod imp {
    use core::arch::x86_64::{__cpuid, __cpuid_count, CpuidResult};

    /// The features this build was compiled to use that the processor
    /// lacks, by name (empty: all there, or none asked for).
    #[inline(never)]
    pub fn missing() -> Vec<&'static str> {
        // (CPUID exists on every x86-64 processor.)
        let max = __cpuid(0).eax;
        let l1 = __cpuid(1);
        let l7 = if max >= 7 { __cpuid_count(7, 0) } else { zero() };
        let ext_max = __cpuid(0x8000_0000).eax;
        let e1 = if ext_max >= 0x8000_0001 { __cpuid(0x8000_0001) } else { zero() };
        // The system must save the YMM (XCR0 bits 1 and 2) and, for AVX-512,
        // the ZMM state (bits 5 to 7), or those instructions fault anyway.
        let xcr0 = if l1.ecx & (1 << 27) != 0 {
            let (lo, _hi): (u32, u32);
            // SAFETY: XGETBV with ECX=0 is valid once OSXSAVE is set.
            unsafe {
                core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") lo, out("edx") _hi,
                    options(nomem, nostack, preserves_flags));
            }
            lo
        } else {
            0
        };
        let ymm = xcr0 & 0b110 == 0b110;
        let zmm = ymm && xcr0 & 0b1110_0000 == 0b1110_0000;
        let bit = |reg: u32, n: u32| reg & (1 << n) != 0;
        // (name, used by this build, present)
        let checks: [(&str, bool, bool); 20] = [
            ("SSE3", cfg!(target_feature = "sse3"), bit(l1.ecx, 0)),
            ("SSSE3", cfg!(target_feature = "ssse3"), bit(l1.ecx, 9)),
            ("SSE4.1", cfg!(target_feature = "sse4.1"), bit(l1.ecx, 19)),
            ("SSE4.2", cfg!(target_feature = "sse4.2"), bit(l1.ecx, 20)),
            ("POPCNT", cfg!(target_feature = "popcnt"), bit(l1.ecx, 23)),
            ("CMPXCHG16B", cfg!(target_feature = "cmpxchg16b"), bit(l1.ecx, 13)),
            ("AVX", cfg!(target_feature = "avx"), bit(l1.ecx, 28) && ymm),
            ("AVX2", cfg!(target_feature = "avx2"), bit(l7.ebx, 5) && ymm),
            ("BMI1", cfg!(target_feature = "bmi1"), bit(l7.ebx, 3)),
            ("BMI2", cfg!(target_feature = "bmi2"), bit(l7.ebx, 8)),
            ("FMA", cfg!(target_feature = "fma"), bit(l1.ecx, 12) && ymm),
            ("F16C", cfg!(target_feature = "f16c"), bit(l1.ecx, 29)),
            ("MOVBE", cfg!(target_feature = "movbe"), bit(l1.ecx, 22)),
            ("LZCNT", cfg!(target_feature = "lzcnt"), bit(e1.ecx, 5)),
            ("AVX-512F", cfg!(target_feature = "avx512f"), bit(l7.ebx, 16) && zmm),
            ("AVX-512DQ", cfg!(target_feature = "avx512dq"), bit(l7.ebx, 17) && zmm),
            ("AVX-512CD", cfg!(target_feature = "avx512cd"), bit(l7.ebx, 28) && zmm),
            ("AVX-512BW", cfg!(target_feature = "avx512bw"), bit(l7.ebx, 30) && zmm),
            ("AVX-512VL", cfg!(target_feature = "avx512vl"), bit(l7.ebx, 31) && zmm),
            ("ADX", cfg!(target_feature = "adx"), bit(l7.ebx, 19)),
        ];
        checks.iter().filter(|&&(_, used, have)| used && !have).map(|&(name, ..)| name).collect()
    }

    fn zero() -> CpuidResult {
        CpuidResult { eax: 0, ebx: 0, ecx: 0, edx: 0 }
    }
}

/// Stops the program with a plain message when the processor lacks a
/// feature this build uses. Call first in `main`, once its output has a
/// place (`crate::console::place_output`).
pub fn require() {
    #[cfg(target_arch = "x86_64")]
    {
        let missing = imp::missing();
        if missing.is_empty() {
            return;
        }
        // Before the command line is read: the language the start names,
        // else the environment's or the system's.
        palmline_core::i18n::initialize(language_asked(std::env::args().skip(1)).as_deref());
        let text = palmline_core::i18n::format("cpu.missing_features", &[&missing.join(", ")]);
        eprintln!("{text}");
        show(&text);
        std::process::exit(EXIT_UNSUPPORTED_CPU);
    }
}

/// The value of `--lang` (`--lang X` or `--lang=X`) among the program's
/// arguments, as `Cli` reads it later.
fn language_asked(mut args: impl Iterator<Item = String>) -> Option<String> {
    while let Some(arg) = args.next() {
        if arg == "--lang" {
            return args.next();
        }
        if let Some(tag) = arg.strip_prefix("--lang=") {
            return Some(tag.to_owned());
        }
    }
    None
}

/// The message in a box of its own: a run started from Explorer or the
/// launcher has no console to show stderr in. Wine shows it too.
#[cfg(windows)]
fn show(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let body = wide(text);
    let title = wide("Palmline");
    // SAFETY: both strings are NUL-terminated UTF-16 that live across the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
}

#[cfg(not(windows))]
fn show(_text: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_processor_that_runs_the_tests_has_what_the_build_uses() {
        // The tests run on the machine they are built for.
        #[cfg(target_arch = "x86_64")]
        assert!(imp::missing().is_empty(), "{:?}", imp::missing());
    }

    #[test]
    fn the_language_is_read_as_the_command_line_names_it() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>().into_iter();
        assert_eq!(language_asked(args(&["run", "--lang", "de", "x"])).as_deref(), Some("de"));
        assert_eq!(language_asked(args(&["--lang=pt-BR", "run"])).as_deref(), Some("pt-BR"));
        assert_eq!(language_asked(args(&["run", "--lang"])), None);
        assert_eq!(language_asked(args(&["run"])), None);
    }

    #[test]
    fn the_message_names_what_is_missing_in_every_language() {
        for tag in ["en", "de", "fr", "es", "it", "pl", "pt-BR", "ru", "tr", "zh-CN", "zh-TW"] {
            let text = palmline_core::i18n::lookup_exact(tag, "cpu.missing_features").expect(tag);
            assert!(text.contains("{0}"), "{tag}: {text}");
            assert!(text.contains("0xC000001D"), "{tag}: {text}");
        }
    }
}
