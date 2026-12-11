// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md.

use crate::build::{BUILDS, Build};
use crate::mem::read;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery};
use windows_sys::Win32::System::ProcessStatus::EnumProcessModules;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

#[derive(Clone, Copy)]
pub struct Game {
    pub base: u64,
    pub build: &'static Build,
}

fn identify(base: u64) -> Option<&'static Build> {
    if read::<u16>(base)? != 0x5a4d {
        return None;
    }
    let pe = base + u64::from(read::<u32>(base + 0x3c)?);
    if read::<u32>(pe)? != 0x0000_4550 || read::<u16>(pe + 0x18)? != 0x20b {
        return None;
    }
    let opt = pe + 0x18;
    let size_of_image: u32 = read(opt + 56)?;
    let (dbg_rva, dbg_size): (u32, u32) = (read(opt + 112 + 6 * 8)?, read(opt + 112 + 6 * 8 + 4)?);
    for k in 0..(dbg_size / 28).min(16) {
        let entry = base + u64::from(dbg_rva) + u64::from(k) * 28;
        if read::<u32>(entry + 12)? != 2 {
            continue;
        }
        let cv = base + u64::from(read::<u32>(entry + 20)?);
        if read::<u32>(cv)? != 0x5344_5352 {
            continue;
        }
        let guid: [u8; 16] = read(cv + 4)?;
        let age: u32 = read(cv + 20)?;
        return BUILDS.iter().find(|b| {
            b.codeview_guid == guid && b.codeview_age == age && b.size_of_image == size_of_image
        });
    }
    None
}

fn modules() -> Vec<u64> {
    let mut mods = [std::ptr::null_mut(); 2048];
    let mut need = 0u32;
    let proc = unsafe { GetCurrentProcess() };
    if unsafe { EnumProcessModules(proc, mods.as_mut_ptr(), size_of_val(&mods) as u32, &mut need) } == 0 {
        return Vec::new();
    }
    mods[..(need as usize / size_of::<usize>()).min(mods.len())].iter().map(|&m| m as u64).collect()
}

fn regions() -> Vec<u64> {
    let mut out = Vec::new();
    let mut at = 0x1_0000u64;
    while at < 0x7fff_ffff_0000 {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { VirtualQuery(at as *const _, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            break;
        }
        let base = mbi.BaseAddress as u64;
        if mbi.State == MEM_COMMIT && mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD) == 0 && base % 0x1_0000 == 0 {
            out.push(base);
        }
        at = base + (mbi.RegionSize as u64).max(0x1000);
    }
    out
}

pub fn find_game() -> Option<Game> {
    modules()
        .into_iter()
        .chain(regions())
        .find_map(|base| identify(base).map(|build| Game { base, build }))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW};

    #[test]
    fn identifies_mapped_game_image() {
        let Some(exe) = std::env::var_os("PALMLINE_GAME_EXE") else { return };
        let wide: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(exe.as_os_str()).chain([0]).collect();
        let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_AS_IMAGE_RESOURCE) };
        assert!(!h.is_null(), "could not map the exe");
        let base = h as u64 & !3;
        assert_eq!(super::identify(base).map(|b| b.name), Some("1.0.2.1"));
        assert_eq!(super::identify(base + 0x1_0000).map(|b| b.name), None);
        let g = super::find_game().expect("find_game");
        assert_eq!(g.base, base);
    }
}
