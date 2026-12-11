//! The title's depth of field, switched while it runs
//! (`palmline_hle::dof`): five of its functions detoured to small hooks of
//! ours (`palmline_game::hooks::DepthOfField`).
//!
//! Each hook first reads the switch (`palmline_hle::dof::SWITCH`). On, it
//! jumps to the function as it was with every register as the title passed
//! it. Off, it does what the title's own off path does: the update has the
//! effect's object cleared first (`palmline_hle::dof::updating`), the focus
//! range returns empty, the focus planes are called with no input, which
//! resets them, and the two gates return 0.
//!
//! Ported from Nesyth's ReVictory-RT (GPL-3.0), Nesyth/ReVictory-RT at
//! 75cc47a, `crates/victory-loader/src/postfx.rs` (its depth of field
//! stubs); placed here by the loader's detours instead of its own
//! trampolines.

use std::sync::atomic::AtomicUsize;

use palmline_game::hooks::DepthOfField;

/// The five functions as they were, in the order of
/// `DepthOfField::functions`.
static UPDATE: AtomicUsize = AtomicUsize::new(0);
static FOCUS_RANGE: AtomicUsize = AtomicUsize::new(0);
static FOCUS_PLANES: AtomicUsize = AtomicUsize::new(0);
static BOKEH_ENABLED: AtomicUsize = AtomicUsize::new(0);
static FOCUS_PLANES_ENABLED: AtomicUsize = AtomicUsize::new(0);

/// The effect's object, from the update's entry, while the switch is not
/// plainly on.
extern "C" fn updating(dof: *mut u8) {
    // SAFETY: the object the title called its update with, on its thread.
    unsafe { palmline_hle::dof::updating(dof) };
}

/// In place of `DoF::Update(dof, ctx)`: plainly on, the function as it
/// was; else the object goes to [`updating`] first, with the arguments'
/// registers kept (called with its shadow space, the stack on 16 bytes).
#[unsafe(naked)]
extern "C" fn update() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {switch}], {on}",
        "jne 2f",
        "jmp qword ptr [rip + {original}]",
        "2:",
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "sub rsp, 0x68",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "call {updating}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "add rsp, 0x68",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "jmp qword ptr [rip + {original}]",
        switch = sym palmline_hle::dof::SWITCH,
        on = const palmline_hle::dof::ON,
        updating = sym updating,
        original = sym UPDATE,
    )
}

/// In place of `DoF::ComputeFocusRange(in, ctx, near, far, active)`: off,
/// the near and far planes are 0, `active` false, and it returns.
#[unsafe(naked)]
extern "C" fn focus_range() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {switch}], {off}",
        "jne 5f",
        "test r8, r8",
        "jz 2f",
        "mov dword ptr [r8], 0",
        "2:",
        "test r9, r9",
        "jz 3f",
        "mov dword ptr [r9], 0",
        "3:",
        // The fifth argument, above the return address and the shadow space.
        "mov rax, qword ptr [rsp + 0x28]",
        "test rax, rax",
        "jz 4f",
        "mov byte ptr [rax], 0",
        "4:",
        "ret",
        "5:",
        "jmp qword ptr [rip + {original}]",
        switch = sym palmline_hle::dof::SWITCH,
        off = const palmline_hle::dof::OFF,
        original = sym FOCUS_RANGE,
    )
}

/// In place of `DoF::PushFocusPlanes(in, flag, state, ctx)`: off, called
/// with no `in`, its own way to reset the planes and return.
#[unsafe(naked)]
extern "C" fn focus_planes() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {switch}], {off}",
        "jne 2f",
        "xor ecx, ecx",
        "2:",
        "jmp qword ptr [rip + {original}]",
        switch = sym palmline_hle::dof::SWITCH,
        off = const palmline_hle::dof::OFF,
        original = sym FOCUS_PLANES,
    )
}

/// In place of `DoF::IsBokehEnabled()`: off, 0.
#[unsafe(naked)]
extern "C" fn bokeh_enabled() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {switch}], {off}",
        "jne 2f",
        "xor eax, eax",
        "ret",
        "2:",
        "jmp qword ptr [rip + {original}]",
        switch = sym palmline_hle::dof::SWITCH,
        off = const palmline_hle::dof::OFF,
        original = sym BOKEH_ENABLED,
    )
}

/// In place of `DoF::IsFocusPlanesEnabled()`: off, 0.
#[unsafe(naked)]
extern "C" fn focus_planes_enabled() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {switch}], {off}",
        "jne 2f",
        "xor eax, eax",
        "ret",
        "2:",
        "jmp qword ptr [rip + {original}]",
        switch = sym palmline_hle::dof::SWITCH,
        off = const palmline_hle::dof::OFF,
        original = sym FOCUS_PLANES_ENABLED,
    )
}

/// Detours the five depth of field functions in the image at `base`, if it
/// is a build we have them for: the `depth_of_field` option (the settings
/// file, `PALMLINE_DOF`, the Mod settings page) then switches the title's
/// depth of field at once. Call before the title runs, after the settings
/// are loaded.
pub fn depth_of_field(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the depth of field option does nothing";
    let Some(d) = palmline_game::hooks::hooks(blake3_hex).and_then(|h| h.depth_of_field.as_ref()) else {
        tracing::warn!("hook: none for this build (depth of field): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe { place(base, d) } {
        Ok(()) => tracing::debug!(
            "hook: the depth of field's update at title+{:#x} and four more of its functions (switched live)",
            d.update.rva
        ),
        Err(e) => tracing::warn!("hook: depth of field not placed: {e}; {WITHOUT}"),
    }
}

/// Compares the five functions' first bytes with the image at `base` and,
/// when all are the table's, detours each to its hook.
///
/// # Safety
/// `base` is a mapped image whose code at the table's offsets is readable
/// as far as the table's bytes, and no thread runs those functions yet.
unsafe fn place(base: usize, d: &'static DepthOfField) -> Result<(), String> {
    for (f, head) in d.functions().iter().zip(d.heads) {
        // SAFETY: inside the image, by contract.
        if unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, head.len()) } != head {
            return Err(format!("title+{:#x} is not the code the table names (another build?)", f.rva));
        }
    }
    palmline_hle::dof::hooked(d);
    let hooks: [(extern "C" fn(), &AtomicUsize); 5] = [
        (update, &UPDATE),
        (focus_range, &FOCUS_RANGE),
        (focus_planes, &FOCUS_PLANES),
        (bokeh_enabled, &BOKEH_ENABLED),
        (focus_planes_enabled, &FOCUS_PLANES_ENABLED),
    ];
    for (f, (hook, original)) in d.functions().iter().zip(hooks) {
        // SAFETY: compared above; each hook keeps what its function is called with and
        // jumps to it as it was, or returns as its off path does; no title code runs yet.
        if let Err(e) = unsafe { palmline_loader::detour(base + f.rva, f.entry, f.rip_relative, hook as usize, original) } {
            // The ones before it stay placed: off then takes their off paths only.
            return Err(format!("title+{:#x}: {e}", f.rva));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use palmline_game::hooks::Function;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree,
    };

    const UPDATE_AT: usize = 0x100;
    const RANGE_AT: usize = 0x200;
    const PLANES_AT: usize = 0x300;
    const BOKEH_AT: usize = 0x400;
    const PLANES_GATE_AT: usize = 0x480;
    /// Where the gates' pointer lies.
    const RENDERER_AT: usize = 0x500;

    /// Stand-ins for the five, with the build's entries: the update writes
    /// the active mode to `ctx`, the range 11, 22 and true, the planes
    /// whether `in` was given to `flag`, the gates the renderer's bytes.
    fn functions() -> [(usize, Vec<u8>); 5] {
        let gate = |at: usize, field: u8| {
            let disp = (RENDERER_AT as i32 - (at as i32 + 7)).to_le_bytes();
            vec![0x48, 0x8B, 0x05, disp[0], disp[1], disp[2], disp[3], 0x0F, 0xB6, 0x80, field, 0x01, 0x00, 0x00, 0xC3]
        };
        [
            (UPDATE_AT, vec![
                0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x20, // the entry
                0x8B, 0x81, 0xB8, 0x01, 0x00, 0x00, // mov eax, [rcx+1B8h]
                0x89, 0x02, // mov [rdx], eax
                0x48, 0x83, 0xC4, 0x20, 0x5B, 0x5F, 0x5E, 0xC3,
            ]),
            (RANGE_AT, vec![
                0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x53, // the entry
                0x41, 0xC7, 0x00, 11, 0, 0, 0, // mov dword [r8], 11
                0x41, 0xC7, 0x01, 22, 0, 0, 0, // mov dword [r9], 22
                0x48, 0x8B, 0x44, 0x24, 0x50, // mov rax, [rsp+50h]: the fifth argument
                0xC6, 0x00, 0x01, // mov byte [rax], 1
                0x5B, 0x5F, 0x5E, 0x41, 0x5E, 0x41, 0x5F, 0xC3,
            ]),
            (PLANES_AT, vec![
                0x41, 0x56, 0x56, 0x57, 0x53, // the entry
                0x31, 0xC0, 0x48, 0x85, 0xC9, 0x0F, 0x95, 0xC0, // eax = rcx != 0
                0x88, 0x02, // mov [rdx], al
                0x5B, 0x5F, 0x5E, 0x41, 0x5E, 0xC3,
            ]),
            (BOKEH_AT, gate(BOKEH_AT, 0x79)),
            (PLANES_GATE_AT, gate(PLANES_GATE_AT, 0x7A)),
        ]
    }

    /// The five placed on stand-ins in a page of the test's: plainly on,
    /// each answers as it was; off, each takes its off path; on again, the
    /// update has its configured mode back. One test, the only one that
    /// switches.
    #[test]
    fn the_hooks_switch_the_functions_off_and_back() {
        let fakes = functions();
        // SAFETY: (whole block) a page of the test's own, executable, with the stand-ins
        // written in, detoured once and freed after their last call.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as usize;
            assert_ne!(page, 0);
            for (at, code) in &fakes {
                std::ptr::copy_nonoverlapping(code.as_ptr(), (page + at) as *mut u8, code.len());
            }
            let mut renderer = [0u8; 0x200];
            renderer[0x179] = 1;
            renderer[0x17A] = 1;
            ((page + RENDERER_AT) as *mut usize).write(renderer.as_ptr() as usize);

            let function = |i: usize, rip_relative: &'static [usize]| {
                let (rva, code) = &fakes[i];
                let entry: &'static [u8] = Box::leak(code[..if i == 2 { 5 } else { 7 }].to_vec().into_boxed_slice());
                Function { rva: *rva, entry, rip_relative }
            };
            let heads = fakes.clone().map(|(_, code)| &*Box::leak(code.into_boxed_slice()));
            let table: &'static DepthOfField = Box::leak(Box::new(DepthOfField {
                update: function(0, &[]),
                focus_range: function(1, &[]),
                focus_planes: function(2, &[]),
                bokeh_enabled: function(3, &[3]),
                focus_planes_enabled: function(4, &[3]),
                heads,
                configured_mode_at: 0xA4,
                active_mode_at: 0x1B8,
                prepared_at: 0x278,
            }));

            // Another build: one function's bytes differ, and nothing is written.
            let mut other = *table;
            let mut changed = fakes[3].1.clone();
            changed[3] ^= 1;
            other.heads[3] = Box::leak(changed.into_boxed_slice());
            assert!(place(page, Box::leak(Box::new(other))).is_err());
            for (at, code) in &fakes {
                assert_eq!(std::slice::from_raw_parts((page + at) as *const u8, code.len()), &code[..]);
            }

            palmline_hle::dof::ask(true);
            place(page, table).expect("placed on the stand-ins");

            let update: extern "system" fn(*mut u8, *mut u32) = std::mem::transmute(page + UPDATE_AT);
            let range: extern "system" fn(usize, usize, *mut u32, *mut u32, *mut u8) =
                std::mem::transmute(page + RANGE_AT);
            let planes: extern "system" fn(usize, *mut u8) = std::mem::transmute(page + PLANES_AT);
            let bokeh: extern "system" fn() -> u8 = std::mem::transmute(page + BOKEH_AT);
            let planes_gate: extern "system" fn() -> u8 = std::mem::transmute(page + PLANES_GATE_AT);

            let mut object = [0u8; 0x280];
            object[0xA4..0xA8].copy_from_slice(&2u32.to_le_bytes());
            object[0x1B8..0x1BC].copy_from_slice(&2u32.to_le_bytes());
            object[0x278] = 1;
            let (mut seen, mut near, mut far, mut active, mut pushed) = (99u32, 0u32, 0u32, 0u8, 99u8);
            let mut all = |object: &mut [u8; 0x280]| {
                update(object.as_mut_ptr(), &mut seen);
                range(1, 2, &mut near, &mut far, &mut active);
                planes(0x1234, &mut pushed);
                (seen, object[0x278], near, far, active, pushed, bokeh(), planes_gate())
            };

            assert_eq!(all(&mut object), (2, 1, 11, 22, 1, 1, 1, 1));
            palmline_hle::dof::ask(false);
            assert_eq!(all(&mut object), (0, 0, 0, 0, 0, 0, 0, 0));
            palmline_hle::dof::ask(true);
            assert_eq!(all(&mut object), (2, 0, 11, 22, 1, 1, 1, 1));
            assert_eq!(palmline_hle::dof::SWITCH.load(Ordering::Relaxed), palmline_hle::dof::ON);
            // Plainly on, the object is the title's.
            object[0x1B8..0x1BC].copy_from_slice(&3u32.to_le_bytes());
            assert_eq!(all(&mut object).0, 3);

            assert_ne!(VirtualFree(page as *mut _, 0, MEM_RELEASE), 0);
        }
    }
}
