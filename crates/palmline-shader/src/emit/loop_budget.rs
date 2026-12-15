//! The loop budget (`PALMLINE_SHADER_LOOP_BUDGET`): one count of the loop passes of an
//! invocation of a compute program, shared by all of its counted loops, on top of each loop's
//! own limit (`lower::LOOP_LIMIT`: 4,096 passes per entry into a compute loop).
//!
//! Why: a loop limit is per entry, so nested loops multiply it. A loop that never meets its
//! exit (a count read from data the host has not got yet, at the entry into the world) then
//! runs 4,096 x 4,096 passes and more per lane, and the card's watchdog resets the device
//! (`DXGI_ERROR_DEVICE_HUNG` / `REMOVED`, `0x887A0006`, NVIDIA Xid 109). The programs seen doing
//! it are the world lighting's `Gather_Classified_*` compute programs (indirect dispatches);
//! a budget of 65,536 passes is reported to have let eleven world entries that had hung run
//! clean (not yet measured on this build).
//!
//! What: each counted back edge of a compute program also counts into one invocation-private
//! counter (`bitcode::Module::loop_budget_global`, a mutable internal `i32` global, HLSL's
//! `static`). A pass is taken only while the passes before it are under the budget; the count
//! stops at the budget, so a pass past it leaves the loop as a pass past the loop's own limit
//! does: by the loop's exit at a conditional back edge, out of the program at an
//! unconditional one. The loop limits stay as they were. On by default with 65,536; `0` turns
//! it off, another number (decimal or `0x` hex) sets it. Part of the translation: the shader
//! cache keys on the variable (`crate::SWITCHES`).
//!
//! Lane pairs (`bitcode::pairs`, a console wave64 compute program run two console lanes to a
//! host thread): the counter is carried, the two lanes of a thread sharing it, only where the
//! whole console wave takes the store with one value (outside every per-lane region, and of a
//! value that does not differ between the lanes); the thread then stores it once, so each lane
//! gets the budget as set. Anything else still refuses the pairing.
//!
//! Scope (group barriers): the budget makes a lane leave a loop, or the program, earlier than
//! the rest of its group, which is harmless unless a group barrier follows: the others would
//! wait there for a lane that left. So the budget stays only in a program where no group
//! barrier stands in a block a lane can reach from a back edge that spends from it
//! (`bitcode::Module::barrier_after`, in the lowered module, so the barriers the lowering makes
//! itself count as the console's do). Any other program is lowered again without it
//! (`lower::lower`), as it was before; so is a program whose lowering with the budget fails for
//! any other reason, so the budget never makes a lowering fail that succeeds without it.

use crate::ShaderError;
use crate::native::HwStage;

/// The budget's default: 2^16 loop passes per invocation.
pub const DEFAULT: u32 = 1 << 16;

/// The switch.
pub const SWITCH: &str = "PALMLINE_SHADER_LOOP_BUDGET";

/// The budget as `PALMLINE_SHADER_LOOP_BUDGET` sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// On, with this many loop passes per invocation (unset: [`DEFAULT`]).
    On(u32),
    /// `0` (or `off`): off, every translation as before.
    Off,
    /// A value that is no number: the default kept.
    Unreadable,
}

impl Setting {
    /// The budget, if any.
    pub fn budget(self) -> Option<u32> {
        match self {
            Setting::On(n) => Some(n),
            Setting::Off => None,
            Setting::Unreadable => Some(DEFAULT),
        }
    }
}

/// `PALMLINE_SHADER_LOOP_BUDGET`'s value: a decimal or `0x` hex number, `0` (or `off`) off;
/// unset or empty, the default.
pub fn parse(value: Option<&str>) -> Setting {
    let Some(value) = value.map(|v| v.trim().trim_matches('"').trim()).filter(|v| !v.is_empty()) else {
        return Setting::On(DEFAULT);
    };
    if value.eq_ignore_ascii_case("off") {
        return Setting::Off;
    }
    let parsed = match value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => value.parse().ok(),
    };
    match parsed {
        Some(0) => Setting::Off,
        Some(n) => Setting::On(n),
        None => Setting::Unreadable,
    }
}

#[cfg(test)]
thread_local! {
    static TEST_SETTING: std::cell::Cell<Option<Setting>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with the budget set to `setting` on this thread (tests).
#[cfg(test)]
pub(crate) fn with_setting<R>(setting: Setting, f: impl FnOnce() -> R) -> R {
    let was = TEST_SETTING.replace(Some(setting));
    let r = f();
    TEST_SETTING.set(was);
    r
}

/// The budget as the environment sets it, read once. Tests run with it off unless they set it
/// ([`with_setting`]): the translations other tests compare stay as they were.
pub fn setting() -> Setting {
    #[cfg(test)]
    {
        TEST_SETTING.get().unwrap_or(Setting::Off)
    }
    #[cfg(not(test))]
    {
        static SETTING: std::sync::OnceLock<Setting> = std::sync::OnceLock::new();
        *SETTING.get_or_init(|| parse(std::env::var(SWITCH).ok().as_deref()))
    }
}

/// The budget, if it is on.
pub fn loop_budget() -> Option<u32> {
    setting().budget()
}

thread_local! {
    /// The budget held back for the program being lowered ([`hold`]).
    static HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A back edge of the program being lowered spent from the budget ([`spent`]).
    static SPENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The budget for a program of `stage` being lowered: compute programs only, and none once it
/// is held back for this program.
pub(super) fn for_program(stage: HwStage) -> Option<u32> {
    if stage != HwStage::Cs || HELD.get() {
        return None;
    }
    loop_budget()
}

/// What the lowering stops with when a group barrier can follow a back edge that spends from
/// the budget (never returned by a translation: `lower::lower` lowers the program again).
pub(super) const REACHES_BARRIER: ShaderError = ShaderError::Unsupported {
    offset: 0,
    what: "the loop budget where a group barrier can follow it",
};

/// One program's lowering (`lower::lower`): the budget neither held back nor spent at its start,
/// and both as they were once it is done.
pub(super) struct Lowering(bool, bool);

pub(super) fn lowering() -> Lowering {
    Lowering(HELD.replace(false), SPENT.replace(false))
}

impl Drop for Lowering {
    fn drop(&mut self) {
        HELD.set(self.0);
        SPENT.set(self.1);
    }
}

/// A back edge of the program being lowered spends from the budget.
pub(super) fn note_spent() {
    SPENT.set(true);
}

/// Whether a back edge of the program being lowered spent from the budget, which is not held
/// back yet. A lowering that did and stopped ([`REACHES_BARRIER`], or anything else, as lane
/// pairs that could not carry it) is done again without it.
pub(super) fn spent() -> bool {
    SPENT.get() && !HELD.get()
}

/// Holds the budget back for the rest of this program's lowering; whether it was not yet.
pub(super) fn hold() -> bool {
    !HELD.replace(true)
}

#[cfg(test)]
pub(super) mod fixtures {
    use super::super::{HostShader, ShaderError};
    use crate::native::{ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
    use crate::{io, ir, resource, structure};

    pub const S_ENDPGM: u32 = 0xBF81_0000;
    pub const S_NOP: u32 = 0xBF80_0000;
    pub const S_BARRIER: u32 = 0xBF8A_0000;
    /// `s_cmp_eq_u32 s0, s1`: two root constants, a condition the code cannot know.
    pub const S_CMP_S0_S1: u32 = 0xBF06_0100;
    /// `v_mov_b32 v0, s0`.
    pub const V_MOV_V0_S0: u32 = 0x7E00_0200;
    /// `v_mbcnt_lo_u32_b32 v7, -1, 0`: code that reads other lanes (a wave64 program then
    /// keeps 64 lanes, the form lane pairs start from).
    pub const V_MBCNT: [u32; 2] = [0xD765_0007, 0x0001_00C1];

    /// `s_branch` by `rel` dwords from the next instruction.
    pub const fn s_branch(rel: i16) -> u32 {
        0xBF82_0000 | rel as u16 as u32
    }
    pub const fn s_cbranch_scc0(rel: i16) -> u32 {
        0xBF84_0000 | rel as u16 as u32
    }
    pub const fn s_cbranch_scc1(rel: i16) -> u32 {
        0xBF85_0000 | rel as u16 as u32
    }

    /// No loop.
    pub fn plain() -> Vec<u32> {
        vec![V_MOV_V0_S0]
    }

    /// One loop, left by its back edge's own test (`s_cbranch_scc1` back).
    pub fn one_loop() -> Vec<u32> {
        vec![V_MOV_V0_S0, S_NOP, S_CMP_S0_S1, s_cbranch_scc1(-2)]
    }

    /// Two nested loops whose back edges are unconditional (`s_branch` back): a lane over a
    /// limit leaves the program there.
    pub fn nested_jump() -> Vec<u32> {
        vec![
            V_MOV_V0_S0,
            S_NOP,
            S_CMP_S0_S1, // outer header (word 2)
            S_CMP_S0_S1, // inner header (word 3)
            s_cbranch_scc0(1),
            s_branch(-3), // inner back edge to word 3
            S_CMP_S0_S1,
            s_cbranch_scc0(1),
            s_branch(-7), // outer back edge to word 2
        ]
    }

    /// Two nested loops whose back edges are conditional (`s_cbranch_scc1` back): a lane over
    /// a limit leaves each loop by its exit, so the outer loop enters the inner one again and
    /// the limits multiply (4,096 x 4,096 passes for a compute program).
    pub fn nested_branch() -> Vec<u32> {
        vec![
            V_MOV_V0_S0,
            S_NOP,
            S_CMP_S0_S1,        // outer header (word 2)
            S_CMP_S0_S1,        // inner header (word 3)
            s_cbranch_scc1(-2), // inner back edge to word 3
            S_CMP_S0_S1,
            s_cbranch_scc1(-5), // outer back edge to word 2
        ]
    }

    /// [`nested_branch`] with a group barrier after the loops.
    pub fn barrier_after() -> Vec<u32> {
        let mut body = nested_branch();
        body.push(S_BARRIER);
        body
    }

    /// [`nested_branch`] with a group barrier before the loops.
    pub fn barrier_before() -> Vec<u32> {
        let mut body = vec![S_BARRIER];
        body.extend(nested_branch());
        body
    }

    /// [`nested_jump`] after code that reads other lanes (for a wave64 program).
    pub fn wave64_nested() -> Vec<u32> {
        let mut body = V_MBCNT.to_vec();
        body.extend(nested_jump());
        body
    }

    /// A console compute program in a group of `threads` (wave64 with `wave64`): `s0..s3` root
    /// constants, a raw buffer view at `s[8:11]` from the table at `s4`, then `body`, then every
    /// lane stores `v0`.
    pub fn compute(body: &[u32], threads: u32, wave64: bool) -> NativeProgram {
        let mut words = vec![0xBE80_0000 | 5 << 16 | 0x03 << 8 | 0x80];
        words.extend([0x3D << 26 | 0x02 << 18 | 8 << 6 | (4 >> 1), 125 << 25]);
        words.extend_from_slice(body);
        words.extend([0x38 << 26 | 0x1C << 18, 0x80 << 24 | (8 >> 2) << 16]);
        words.push(S_ENDPGM);
        NativeProgram {
            stage: HwStage::Cs,
            wave64,
            vgprs: 8,
            layout: vec![
                RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 4, base_register: 0, user_data: 0, slot: 0 },
                RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
            ],
            used: vec![UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 4,
                slot: 1,
            }],
            io: StageIo::Cs(ComputeIo { rsrc2: 5 << 1, threads: [threads, 1, 1] }),
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        }
    }

    /// A console pixel program that runs `body` and exports nothing.
    pub fn pixel(body: &[u32]) -> NativeProgram {
        let mut words = body.to_vec();
        words.push(S_ENDPGM);
        NativeProgram {
            stage: HwStage::Ps,
            wave64: false,
            vgprs: 8,
            layout: vec![RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            }],
            used: Vec::new(),
            io: StageIo::Ps { inputs: Vec::new(), input_addr: 0, db_shader_control: 0, cb_shader_mask: 0, patches: Vec::new() },
            code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
        }
    }

    /// `native` translated as [`super::super::emit`] does (its retries included), with
    /// `paired`: as `lane_pairs` does on a host of 32-lane waves; and the wave size it asks of
    /// the host.
    pub fn translated(native: &NativeProgram, paired: bool) -> Result<(HostShader, Option<u32>), ShaderError> {
        let p = ir::build(&native.code, native.wave64, native.vgprs)?;
        let c = crate::dxbc::Container { digest: [0; 16], version: (0, 0), size: 0, parts: Vec::new(), raw: &[] };
        if paired {
            let was = super::super::lower::TEST_HOST_WAVE32.replace(Some(true));
            let r = super::super::lane_pairs(&c, super::super::by_hash::hash(&c), native, &p);
            super::super::lower::TEST_HOST_WAVE32.set(was);
            return r;
        }
        let st = structure::structure(&p)?;
        let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
        let io = io::raise(&p, native)?;
        super::super::emit(&c, native, &p, &st, &io, &res).map(|s| (s, None))
    }

    /// The fixtures by name: the program, whether it is lowered as lane pairs, and the BLAKE3
    /// of its translation by the translator before the budget (taken there).
    pub fn all() -> Vec<(&'static str, NativeProgram, bool, &'static str)> {
        vec![
            ("plain", compute(&plain(), 32, false), false, "c068d87996a97a4d47bcb9e24658d386b3e99fedcdd121d9f3c981da43549482"),
            ("one_loop", compute(&one_loop(), 32, false), false, "a75be1ded2a75d1959848f6904f9341015a912f5711e08934827b679986551c6"),
            ("nested_jump", compute(&nested_jump(), 32, false), false, "0aeb353cec3263bf1cef193bbbe082c4a48a188f5583930ddc6e7fe1f1d620c4"),
            ("nested_branch", compute(&nested_branch(), 32, false), false, "0993da00231cdb7d1b918d55fbee7bda33c26f492c6f8e05c182e70b84c6b468"),
            ("barrier_after", compute(&barrier_after(), 64, false), false, "8d1a6f62540152b71a7f302c531ecbd5cd4af8b5defbc945e232e3796086a1e8"),
            ("barrier_before", compute(&barrier_before(), 64, false), false, "5ef1a9a6fa648476ff1b5f4ccae372ed8eb73d7c47e393c1466e424b4017d515"),
            ("wave64_paired", compute(&wave64_nested(), 64, true), true, "4b28991c1ee59b4ca705fae2e2142db068f67025d9989f98de190929e008f917"),
            ("pixel_nested", pixel(&nested_branch()[1..]), false, "35e8beae0dc600fec983624a55f6c5744ea9f150ec100744d82943acf7fc62c7"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::super::bitcode::loop_budget::{Seen, watch};
    use super::fixtures::{self, compute, translated};
    use super::{Setting, with_setting};

    /// Steps the interpreter runs an invocation for: enough for a budget of 1,000 passes, far
    /// too few for the 4,096 x 4,096 passes of two nested loops without it.
    const STEPS: u64 = 400_000;

    /// `native` translated with `setting` (lane pairs with `paired`), its DXIL checked by the
    /// validator where the SDK has one, and what the interpreter saw of the module written.
    fn lowered(native: &crate::native::NativeProgram, paired: bool, setting: Setting) -> (Vec<u8>, Option<u32>, Seen) {
        let (r, mut seen) = watch(STEPS, || with_setting(setting, || translated(native, paired)));
        let (shader, wave) = r.expect("translates");
        let last = seen.pop().expect("a module written");
        if let Ok(mut v) = super::super::validator::Validator::load(super::super::validator::Validator::default_path().as_deref()) {
            let mut copy = shader.dxil.clone();
            v.validate(&mut copy).expect("DXIL validation failed");
        }
        (shader.dxil, wave, last)
    }

    #[test]
    fn the_budget_is_on_by_default_and_0_turns_it_off() {
        assert_eq!(super::parse(None), Setting::On(65_536));
        assert_eq!(super::parse(Some("")), Setting::On(65_536));
        assert_eq!(super::parse(Some(" 1000 ")), Setting::On(1000));
        assert_eq!(super::parse(Some("0x10000")), Setting::On(65_536));
        assert_eq!(super::parse(Some("0")), Setting::Off);
        assert_eq!(super::parse(Some("0 ")), Setting::Off);
        assert_eq!(super::parse(Some("\"0\"")), Setting::Off);
        assert_eq!(super::parse(Some("0x0")), Setting::Off);
        assert_eq!(super::parse(Some("OFF")), Setting::Off);
        assert_eq!(super::parse(Some("no")), Setting::Unreadable);
        assert_eq!(Setting::Unreadable.budget(), Some(65_536));
        assert_eq!(Setting::Off.budget(), None);
    }

    /// Two nested loops whose limits multiply (each left by its exit at its own limit): with
    /// the budget they share one counter, and the invocation ends at the budget; without it,
    /// it runs past what the interpreter allows (4,096 x 4,096 passes). Both kinds of back edge.
    #[test]
    fn nested_loops_share_one_budget_and_end_at_it() {
        let budget = 1000;
        for (name, body) in [("nested_branch", fixtures::nested_branch()), ("nested_jump", fixtures::nested_jump())] {
            let native = compute(&body, 32, false);
            let (_, _, on) = lowered(&native, false, Setting::On(budget));
            assert_eq!(on.budgets, 1, "{name}: one counter for both loops");
            assert!(on.budget_stores >= 1, "{name}: the live back edges spend from it");
            assert!(on.run.ended, "{name}: {:?}", on.run);
            assert!(
                (u64::from(budget)..=u64::from(budget) + 2).contains(&on.run.budget_passes),
                "{name}: the invocation ends at the budget: {:?}",
                on.run
            );
        }
        let native = compute(&fixtures::nested_branch(), 32, false);
        let (_, _, off) = lowered(&native, false, Setting::Off);
        assert_eq!(off.budgets, 0);
        assert!(!off.run.ended, "without the budget the nested limits multiply: {:?}", off.run);
    }

    /// A console wave64 program lowered as lane pairs (two console lanes per host thread) keeps
    /// its form with the budget: the pairing carries the counter, one store per back edge, not
    /// one per console lane, and the host waves are of 32 lanes.
    #[test]
    fn lane_pairs_carry_the_budget_with_one_store_per_back_edge() {
        let mut body = fixtures::V_MBCNT.to_vec();
        body.extend(fixtures::nested_branch());
        let native = compute(&body, 64, true);
        let (_, wave, on) = lowered(&native, true, Setting::On(1000));
        assert_ne!(wave, Some(64), "still paired");
        assert_eq!(on.budgets, 1);
        assert_eq!(on.budget_stores, 2, "one store per back edge and host thread");
        // (1,000 passes taken, then each loop's back edge refused once)
        assert!(on.run.ended && (1000..=1002).contains(&on.run.budget_passes), "{:?}", on.run);
    }

    /// The budget off: every fixture translates byte for byte as the translator before it did.
    #[test]
    fn budget_off_translates_as_before() {
        for (name, native, paired, golden) in fixtures::all() {
            let (dxil, _, seen) = lowered(&native, paired, Setting::Off);
            assert_eq!(seen.budgets, 0, "{name}");
            assert_eq!(blake3::hash(&dxil).to_hex().as_str(), golden, "{name}");
        }
    }

    /// The budget on (its default): only compute programs that loop and have no group barrier
    /// a lane can reach after a counted back edge change; the others translate byte for byte as
    /// before.
    #[test]
    fn budget_on_changes_only_compute_loops_without_a_barrier_after_them() {
        for (name, native, paired, golden) in fixtures::all() {
            let (dxil, _, seen) = lowered(&native, paired, Setting::On(super::DEFAULT));
            let changed = blake3::hash(&dxil).to_hex().as_str() != golden;
            let expected = matches!(name, "one_loop" | "nested_jump" | "nested_branch" | "barrier_before" | "wave64_paired");
            assert_eq!(changed, expected, "{name}");
            assert_eq!(seen.budgets, usize::from(expected), "{name}");
        }
    }

    /// The scope: a group barrier after the loops (a lane the budget stops would not meet it)
    /// keeps the program without the budget; one before them only does not.
    #[test]
    fn a_group_barrier_after_the_loops_keeps_the_program_without_budget() {
        let after = compute(&fixtures::barrier_after(), 64, false);
        let (_, _, seen) = lowered(&after, false, Setting::On(1000));
        assert_eq!(seen.budgets, 0);
        let before = compute(&fixtures::barrier_before(), 64, false);
        let (_, _, seen) = lowered(&before, false, Setting::On(1000));
        assert_eq!(seen.budgets, 1);
        assert!(seen.run.ended && seen.run.budget_passes <= 1002, "{:?}", seen.run);
    }

    /// A lowering that spent from the budget and stopped is done again without it, once; one
    /// that did not spend is not; and each program's lowering starts afresh.
    #[test]
    fn a_lowering_that_spent_and_stopped_is_done_again_without_the_budget() {
        use crate::native::HwStage;
        with_setting(Setting::On(super::DEFAULT), || {
            let _outer = super::lowering();
            assert_eq!(super::for_program(HwStage::Cs), Some(super::DEFAULT));
            assert_eq!(super::for_program(HwStage::Ps), None);
            assert!(!super::spent(), "nothing spent: a failure stands");
            super::note_spent();
            assert!(super::spent());
            assert!(super::hold(), "held back once");
            assert!(!super::spent() && !super::hold(), "not twice");
            assert_eq!(super::for_program(HwStage::Cs), None, "the next attempt has no budget");
            {
                let _next = super::lowering();
                assert_eq!(super::for_program(HwStage::Cs), Some(super::DEFAULT), "the next program has it");
                assert!(!super::spent());
            }
            assert_eq!(super::for_program(HwStage::Cs), None, "restored after it");
        });
    }
}
