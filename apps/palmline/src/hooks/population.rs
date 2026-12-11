//! Fewer people and cars, switched while the title runs
//! (`palmline_hle::population`): the title's five population density
//! functions detoured to small hooks of ours
//! (`palmline_game::hooks::Population`).
//!
//! Each hook first compares its factor (`palmline_hle::population::PEOPLE`
//! or `CARS`) with 1.0. At 1.0 (the option off) it jumps to the function as
//! it was with every register as the title passed it. Otherwise it calls the
//! function and multiplies the float it returns in `xmm0` by the factor. None
//! of the five takes arguments or anything on the stack, so the call through
//! the hook's own frame sees what the title's would.
//!
//! Ported from ByBogdy's victory-bogdy (GPL-3.0-or-later), the population
//! density detours of `apps/bogdy/src/hooks.rs`; here they pass straight
//! through while off, and the five are placed all or none.

use std::sync::atomic::AtomicUsize;

use palmline_game::hooks::Population;

/// The five functions as they were, in the order of `Population::functions`.
static PEOPLE_ACTIVE: AtomicUsize = AtomicUsize::new(0);
static PEOPLE_DENSITY: AtomicUsize = AtomicUsize::new(0);
static PEOPLE_SCENARIO_DENSITY: AtomicUsize = AtomicUsize::new(0);
static CARS_DENSITY: AtomicUsize = AtomicUsize::new(0);
static CARS_PARKED_DENSITY: AtomicUsize = AtomicUsize::new(0);

/// A hook in place of a density function: at a factor of 1.0, the function
/// as it was; else the function called (its shadow space and the stack on 16
/// bytes) and its `xmm0` multiplied by the factor.
macro_rules! scaled {
    ($name:ident, $original:ident, $factor:path) => {
        #[unsafe(naked)]
        extern "C" fn $name() {
            core::arch::naked_asm!(
                "cmp dword ptr [rip + {factor}], {one}",
                "jne 2f",
                "jmp qword ptr [rip + {original}]",
                "2:",
                "sub rsp, 0x28",
                "call qword ptr [rip + {original}]",
                "vmulss xmm0, xmm0, dword ptr [rip + {factor}]",
                "add rsp, 0x28",
                "ret",
                factor = sym $factor,
                one = const palmline_hle::population::ONE,
                original = sym $original,
            )
        }
    };
}

scaled!(people_active, PEOPLE_ACTIVE, palmline_hle::population::PEOPLE);
scaled!(people_density, PEOPLE_DENSITY, palmline_hle::population::PEOPLE);
scaled!(people_scenario_density, PEOPLE_SCENARIO_DENSITY, palmline_hle::population::PEOPLE);
scaled!(cars_density, CARS_DENSITY, palmline_hle::population::CARS);
scaled!(cars_parked_density, CARS_PARKED_DENSITY, palmline_hle::population::CARS);

/// Detours the five population density functions in the image at `base`,
/// if it is a build we have them for: the `fps_mode` option (the settings
/// file, `PALMLINE_FPS_MODE`, the Mod settings page) then thins the people
/// and cars at once. Call before the title runs.
pub fn population(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the FPS mode option does nothing";
    let Some(p) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.population.as_ref()) else {
        tracing::warn!("hook: none for this build (population density): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe { place(base, p) } {
        Ok(()) => tracing::debug!(
            "hook: the population density at title+{:#x} and four more of its functions (switched live)",
            p.people_active.rva
        ),
        Err(e) => tracing::warn!("hook: population density not placed: {e}; {WITHOUT}"),
    }
}

/// Compares the five functions' first bytes with the image at `base` and,
/// when all are the table's, detours each to its hook.
///
/// # Safety
/// `base` is a mapped image whose code at the table's offsets is readable
/// as far as the table's bytes, and no thread runs those functions yet.
unsafe fn place(base: usize, p: &Population) -> Result<(), String> {
    for (f, head) in p.functions().iter().zip(p.heads) {
        // SAFETY: inside the image, by contract.
        if unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, head.len()) } != head {
            return Err(format!("title+{:#x} is not the code the table names (another build?)", f.rva));
        }
    }
    let hooks: [(extern "C" fn(), &AtomicUsize); 5] = [
        (people_active, &PEOPLE_ACTIVE),
        (people_density, &PEOPLE_DENSITY),
        (people_scenario_density, &PEOPLE_SCENARIO_DENSITY),
        (cars_density, &CARS_DENSITY),
        (cars_parked_density, &CARS_PARKED_DENSITY),
    ];
    for (f, (hook, original)) in p.functions().iter().zip(hooks) {
        // SAFETY: compared above; each hook keeps what its function is called with and
        // either jumps to it as it was or calls it and scales its answer; no title code
        // runs yet.
        if let Err(e) = unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, hook as usize, original) } {
            // The ones before it stay placed: they scale, the rest answer as they were.
            return Err(format!("title+{:#x}: {e}", f.rva));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use palmline_game::hooks::Function;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };

    /// Where the stand-ins lie in the test's page, and where their globals do.
    const AT: [usize; 5] = [0x100, 0x200, 0x280, 0x300, 0x380];
    const GLOBALS: usize = 0x800;

    /// `vmovss xmm0, [rip+disp]` of the global at `GLOBALS + 4 * i`, written at `at`.
    fn load(at: usize, i: usize) -> Vec<u8> {
        let disp = ((GLOBALS + 4 * i) as i32 - (at as i32 + 8)).to_le_bytes();
        vec![0xC5, 0xFA, 0x10, 0x05, disp[0], disp[1], disp[2], disp[3]]
    }

    /// Stand-ins for the five, with the build's kinds of entry: the first
    /// with a frame of its own that keeps xmm7 (as the title's), the leaves
    /// loading a global. Each returns its global: 0.5, 2, 3, 4, 5.
    fn functions() -> [Vec<u8>; 5] {
        let mut first = vec![
            0x48, 0x83, 0xEC, 0x48, // sub rsp, 48h
            0xC5, 0xF8, 0x29, 0x7C, 0x24, 0x30, // vmovaps [rsp+30h], xmm7
        ];
        first.extend(load(AT[0] + first.len(), 0));
        first.extend([0xC5, 0xF8, 0x28, 0x7C, 0x24, 0x30, 0x48, 0x83, 0xC4, 0x48, 0xC3]); // vmovaps xmm7, [rsp+30h]; add rsp, 48h; ret
        let leaf = |i: usize| {
            let mut code = load(AT[i], i);
            code.push(0xC3);
            code
        };
        [first, leaf(1), leaf(2), leaf(3), leaf(4)]
    }

    /// The five placed on stand-ins in a page of the test's: off, each
    /// answers as it was; at each level, the people's three are scaled by
    /// the people's share and the cars' two by the cars'. One test, the only
    /// one in this binary that switches.
    #[test]
    fn the_hooks_scale_the_answers_while_on_and_pass_them_through_while_off() {
        let fakes = functions();
        // SAFETY: (whole block) a page of the test's own, executable, with the stand-ins
        // written in, detoured once and freed after their last call.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
            assert_ne!(page, 0);
            for (at, code) in AT.iter().zip(&fakes) {
                std::ptr::copy_nonoverlapping(code.as_ptr(), (page + at) as *mut u8, code.len());
            }
            for (i, v) in [0.5f32, 2.0, 3.0, 4.0, 5.0].into_iter().enumerate() {
                ((page + GLOBALS + 4 * i) as *mut f32).write(v);
            }
            let function = |i: usize| {
                let (len, rip_relative): (usize, &'static [usize]) = if i == 0 { (10, &[]) } else { (8, &[4]) };
                let entry: &'static [u8] = Box::leak(fakes[i][..len].to_vec().into_boxed_slice());
                Function { rva: AT[i], entry, rip_relative }
            };
            let heads = fakes.clone().map(|code| &*Box::leak(code.into_boxed_slice()));
            let table = Population {
                people_active: function(0),
                people_density: function(1),
                people_scenario_density: function(2),
                cars_density: function(3),
                cars_parked_density: function(4),
                heads,
            };

            // Another build: one function's bytes differ, and nothing is written.
            let mut other = table;
            let mut changed = fakes[3].clone();
            changed[5] ^= 1;
            other.heads[3] = Box::leak(changed.into_boxed_slice());
            assert!(place(page, &other).is_err());
            for (at, code) in AT.iter().zip(&fakes) {
                assert_eq!(std::slice::from_raw_parts((page + at) as *const u8, code.len()), &code[..]);
            }

            place(page, &table).expect("placed on the stand-ins");
            let answers = || {
                AT.map(|at| {
                    let f: extern "system" fn() -> f32 = std::mem::transmute(page + at);
                    f()
                })
            };

            palmline_hle::population::ask(palmline_hle::population::OFF);
            assert_eq!(answers(), [0.5, 2.0, 3.0, 4.0, 5.0]);
            palmline_hle::population::ask(palmline_hle::population::LESS);
            assert_eq!(answers(), [0.5 * 0.6, 2.0 * 0.6, 3.0 * 0.6, 4.0 * 0.6, 5.0 * 0.6]);
            palmline_hle::population::ask(palmline_hle::population::LEAST);
            assert_eq!(answers(), [0.5 * 0.35, 2.0 * 0.35, 3.0 * 0.35, 4.0 * 0.4, 5.0 * 0.4]);
            palmline_hle::population::ask(palmline_hle::population::OFF);
            assert_eq!(answers(), [0.5, 2.0, 3.0, 4.0, 5.0]);

            assert_ne!(VirtualFree(page as *mut _, 0, MEM_RELEASE), 0);
        }
    }
}
