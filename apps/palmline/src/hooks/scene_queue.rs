//! The title's scene queue, moved out of its `.data` with room behind it.
//!
//! The queue (title+0x940BFF0) holds 0x20-byte entries that an append
//! (+0x25E6310) adds with a locked add on its cursor. The cursor lies right
//! behind the queue's last entry (+0x957F170, 47,500 entries on), and
//! nothing checks the count: a scene with more entries writes an object's
//! address over the cursor, and the periodic compactor (+0xD31110) then
//! takes that address as the queue's end and rewrites entries far into the
//! title's `.data`, until the run faults somewhere unrelated.
//!
//! The queue moves to a block of ours with [`ENTRIES`] entries' room
//! ([`palmline_loader::move_data`]); the cursor stays where it is. The
//! loader finds every instruction that addresses the queue by its own
//! address (30 in build 1.0.2.1) and refuses to move it with another count.
//! What it cannot find are the places that reach the queue from the pool
//! just before it (+0x93F6820, 0x157D0 bytes earlier), with an index
//! register and a displacement, or that go back from an entry to that pool
//! (`[pointer - 0x157D0]`, `add reg, -0x157D0`): those are named here, each
//! with the value it has, and move with the queue.
//!
//! One more instruction names the distance, an immediate of the title's
//! start-up that zeroes the second half of every entry before anything runs
//! (+0x1F8CDE4). It is left: our block is zeroes already.
//!
//! `PALMLINE_SCENE_QUEUE_ROOM=0` leaves the queue where it is.

use crate::hooks::RETAIL_BUILD;

const SWITCH: &str = "PALMLINE_SCENE_QUEUE_ROOM";

/// The queue's first byte in the image.
const QUEUE: u32 = 0x940_BFF0;
/// The cursor, right behind the last entry the title has room for.
const CURSOR: u32 = 0x957_F170;
/// An entry's size.
const ENTRY: u32 = 0x20;
/// The pool just before the queue, and its distance to the queue as the
/// title's code encodes it.
const BEFORE: u32 = 0x93F_6820;
const GAP: i32 = 0x1_57D0;
/// The instructions that address the queue by its own address.
const SITES: u32 = 30;

const _: () = assert!(QUEUE - BEFORE == GAP as u32);
const _: () = assert!(CURSOR - QUEUE == 47_500 * ENTRY);

/// Four million entries, 128 MiB: 88 times the title's room.
const ENTRIES: u32 = 4 << 20;
const ROOM: u32 = ENTRIES * ENTRY;

/// Displacements that reach the queue from the pool before it: the offset
/// in the image of each 32-bit field and its value. `queue + index * n`
/// (0x157D0), an entry's `+0xC` field (0x157DC) and its `+0x18` field
/// (0x157E8), from which the code reads the entry backwards.
const FIELDS: [(u32, i32); 10] = [
    (0x10E_0D32 + 4, GAP),
    (0x10E_0D3A + 4, GAP),
    (0x25F_550E + 4, GAP),
    (0x25F_5516 + 4, GAP),
    (0x3D7_58FD + 4, GAP),
    (0x3D7_7272 + 4, GAP),
    (0x547_C0BB + 4, GAP),
    (0x220_117A + 4, GAP + 0x18),
    (0x266_B925 + 4, GAP + 0x18),
    (0x547_BFF3 + 4, GAP + 0xC),
];

/// Fields that go back from the queue to the pool before it, to make an
/// index, a page count or a length: `lea reg, [pointer + x - 0x157D0]` (the
/// first two) and `add reg, -0x157D0`.
const NEGATED: [(u32, i32); 7] = [
    (0x266_B8B0 + 4, -GAP),
    (0x3D7_71D7 + 4, -GAP),
    (0x220_0F2F + 3, -GAP),
    (0x3D7_58BD + 3, -GAP),
    (0x3D7_58EA + 3, -GAP),
    (0x546_C604 + 3, -GAP),
    (0x547_BF84 + 3, -GAP),
];

fn queue() -> palmline_loader::Moved {
    palmline_loader::Moved { rva: QUEUE, len: CURSOR - QUEUE, room: ROOM, sites: SITES, extra: &[], fields: &FIELDS, negated: &NEGATED }
}

/// Moves the scene queue of the image at `base` (`image_size` bytes, the
/// build `blake3_hex`) to a block of ours with room for [`ENTRIES`]
/// entries. Call before the title runs and before any hook is placed.
pub fn scene_queue(blake3_hex: &str, base: usize, image_size: usize) {
    const WHAT: &str = "the scene queue has room for 4,194,304 entries";
    if blake3_hex != RETAIL_BUILD {
        tracing::debug!("title fix: none for this build ({WHAT})");
        return;
    }
    if palmline_core::switch::asked(SWITCH) == Some(false) {
        tracing::info!("title fix: left out ({SWITCH}=0): {WHAT}");
        return;
    }
    if (CURSOR as usize) > image_size {
        tracing::warn!("title fix: the scene queue lies outside the image; {WHAT}: left out");
        return;
    }
    // SAFETY: the retail build (its hash), mapped at `base`; nothing of the
    // title has run, and no hook is placed yet (the caller's word).
    match unsafe { palmline_loader::move_data(base, &[queue()]) } {
        Ok(homes) => tracing::info!(
            from = format_args!("{:#x}", base + QUEUE as usize),
            to = format_args!("{:#x}", homes[0]),
            "title fix: {WHAT} (title+{QUEUE:#x}; {SWITCH}=0 leaves it out)"
        ),
        Err(e) => tracing::warn!("title fix: {WHAT}: the queue stays where it is ({e})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_ends_at_its_cursor_and_the_room_is_larger() {
        assert_eq!(CURSOR - QUEUE, 47_500 * ENTRY);
        assert_eq!(ROOM, 128 << 20);
        assert!(ROOM > CURSOR - QUEUE);
        // The loader keeps the queue's address modulo 64: its entries stay
        // on 16 bytes, as the title's aligned stores to them need.
        assert_eq!(QUEUE % 16, 0);
    }

    /// Build 1.0.2.1's executable as `PALMLINE_TEST_GAME_EXE` names it (read
    /// only), laid out as it is mapped and with its relocations applied for
    /// where it lies; `None` without the variable.
    fn mapped() -> Option<(usize, usize)> {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let path = std::env::var_os("PALMLINE_TEST_GAME_EXE")?;
        let file = std::fs::read(path).expect("the executable reads");
        let u16_at = |at: usize| u16::from_le_bytes([file[at], file[at + 1]]) as usize;
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3C);
        let optional = pe + 24;
        let size = u32_at(optional + 56);
        let headers = u32_at(optional + 60);
        let preferred = u64::from_le_bytes(file[optional + 24..optional + 32].try_into().unwrap());
        // SAFETY: a new block of the image's size, kept for the test
        // process's life.
        let base = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        // SAFETY: the block above, `size` bytes.
        let image = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, size) };
        image[..headers].copy_from_slice(&file[..headers]);
        let sections = optional + u16_at(pe + 20);
        for i in 0..u16_at(pe + 6) {
            let s = sections + i * 40;
            let (va, raw_size, raw) = (u32_at(s + 12), u32_at(s + 16), u32_at(s + 20));
            let n = raw_size.min(size - va).min(file.len() - raw);
            image[va..va + n].copy_from_slice(&file[raw..raw + n]);
        }
        // The base relocations (directory 5), for where the copy lies.
        let (reloc, reloc_size) = (u32_at(optional + 112 + 40), u32_at(optional + 112 + 44));
        let delta = (base as u64).wrapping_sub(preferred);
        let mut at = reloc;
        while at + 8 <= reloc + reloc_size {
            let page = u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize;
            let block = u32::from_le_bytes(image[at + 4..at + 8].try_into().unwrap()) as usize;
            if block < 8 {
                break;
            }
            for e in (at + 8..at + block).step_by(2) {
                let entry = u16::from_le_bytes([image[e], image[e + 1]]) as usize;
                if entry >> 12 == 10 {
                    let slot = page + (entry & 0xFFF);
                    let value = u64::from_le_bytes(image[slot..slot + 8].try_into().unwrap()).wrapping_add(delta);
                    image[slot..slot + 8].copy_from_slice(&value.to_le_bytes());
                }
            }
            at += block;
        }
        Some((base, size))
    }

    /// With the executable: the loader finds exactly the queue's own
    /// references, every named field holds its value, and once moved each
    /// reference lands in the block of ours as it did in the queue.
    #[test]
    fn the_queue_moves_in_the_executable_when_one_is_given() {
        let Some((base, _)) = mapped() else { return };
        let read = |field: u32| {
            // SAFETY: four bytes of the copy above.
            unsafe { ((base + field as usize) as *const i32).read_unaligned() }
        };
        let rip_sites = rip_sites(base);
        assert_eq!(rip_sites.len() as u32, SITES);
        // SAFETY: the copy above stands for the title's image; nothing runs it.
        let homes = unsafe { palmline_loader::move_data(base, &[queue()]) }.expect("the queue moves");
        let home = homes[0];
        assert_eq!(home % 64, QUEUE as usize % 64);
        let before = (base + BEFORE as usize) as i64;
        for (field, old) in FIELDS {
            assert_eq!(read(field) as i64, home as i64 - before + (old - GAP) as i64, "{field:#x}");
        }
        for (field, _) in NEGATED {
            assert_eq!(read(field) as i64, before - home as i64, "{field:#x}");
        }
        for (field, landed) in rip_sites {
            // The displacement is the last field of these instructions.
            let next = base as i64 + field as i64 + 4;
            assert_eq!(next + read(field) as i64, home as i64 + landed as i64, "{field:#x}");
        }
    }

    /// The instructions that address the queue by its own address, each a
    /// `lea` or `mov` with a RIP-relative operand: the field of each and
    /// where in the queue it lands. The loader's search finds these itself;
    /// they are named here to check where they land once moved.
    fn rip_sites(base: usize) -> Vec<(u32, i32)> {
        const AT: [u32; 30] = [
            0x80_D5D1, 0xD3_1124, 0xD3_11BF, 0xD3_11CE, 0xD3_1220, 0xE4_9D18, 0x25F_54CA, 0x25F_79E3, 0x25F_AE6F, 0x25F_C412,
            0x25F_D432, 0x25F_DC55, 0x25F_EA4C, 0x260_0186, 0x260_098F, 0x260_15F3, 0x260_1863, 0x260_1B7E, 0x260_263C,
            0x260_2B1D, 0x267_86E7, 0x32A_EE16, 0x32A_EE47, 0x3D7_5839, 0x3D7_7249, 0x544_CB67, 0x546_C69D, 0x547_BEA4,
            0x547_BEB7, 0x547_BF6C,
        ];
        AT.iter()
            .map(|&at| {
                // SAFETY: seven bytes of the copy's code.
                let code = unsafe { std::slice::from_raw_parts((base + at as usize) as *const u8, 7) };
                // `lea r64, [rip + disp32]` or `mov r32, [rip + disp32]`: the
                // displacement is the instruction's last four bytes.
                assert!(matches!(code[1], 0x8D | 0x8B) && code[2] & 0xC7 == 0x05, "{at:#x}");
                let disp = i32::from_le_bytes(code[3..7].try_into().unwrap());
                let landed = (at as i64 + 7 + disp as i64 - QUEUE as i64) as i32;
                assert!((0..(CURSOR - QUEUE) as i32).contains(&landed), "{at:#x}");
                (at + 3, landed)
            })
            .collect()
    }
}
