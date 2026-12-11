// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

use crate::locate::Game;
use crate::log;
use crate::mem::{read, read_bytes};
use std::io::Write;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_READWRITE, PAGE_WRITECOPY, VirtualQuery,
};

const MIN_RUN: usize = 200;
const STRIDES: [usize; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const MAX_REGION: usize = 512 << 20;

pub fn text_range(base: u64) -> Option<(u64, u64)> {
    let pe = u64::from(read::<u32>(base + 0x3c)?);
    let nsec = read::<u16>(base + pe + 6)?;
    let optsz = u64::from(read::<u16>(base + pe + 20)?);
    for i in 0..u64::from(nsec) {
        let o = base + pe + 24 + optsz + i * 40;
        if &read::<[u8; 8]>(o)?[..5] == b".text" {
            let (vsize, rva) = (read::<u32>(o + 8)?, read::<u32>(o + 12)?);
            return Some((base + u64::from(rva), base + u64::from(rva) + u64::from(vsize)));
        }
    }
    None
}

pub fn scan(g: &Game, out: &std::path::Path) {
    let Some((lo, hi)) = text_range(g.base) else {
        return log!("natives: no .text in the image headers");
    };
    let Ok(mut f) = std::fs::File::create(out) else {
        return log!("natives: cannot write {}", out.display());
    };
    let started = std::time::Instant::now();
    let (mut at, mut regions, mut runs, mut ptrs) = (0usize, 0, 0, 0usize);
    loop {
        let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { VirtualQuery(at as *const _, &mut mbi, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
            break;
        }
        let (start, size) = (mbi.BaseAddress as usize, mbi.RegionSize);
        at = start + size;
        let image = mbi.Type == MEM_IMAGE && (start as u64) >= g.base && (start as u64) < g.base + u64::from(g.build.size_of_image);
        let writable = mbi.Protect == PAGE_READWRITE || mbi.Protect == PAGE_WRITECOPY;
        if mbi.State != MEM_COMMIT || !writable || size > MAX_REGION || !(mbi.Type == MEM_PRIVATE || image) {
            continue;
        }
        let Some(buf) = read_bytes(start as u64, size) else { continue };
        regions += 1;
        let q: Vec<u64> = buf.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
        let is_code = |v: u64| (lo..hi).contains(&v);
        let mut taken = vec![false; q.len()];
        for stride in STRIDES {
            for phase in 0..stride {
                let mut i = phase;
                while i < q.len() {
                    if !is_code(q[i]) || taken[i] {
                        i += stride;
                        continue;
                    }
                    let s0 = i;
                    while i < q.len() && is_code(q[i]) && !taken[i] {
                        i += stride;
                    }
                    let n = (i - s0) / stride;
                    if n >= MIN_RUN {
                        runs += 1;
                        ptrs += n;
                        let idx: Vec<usize> = (0..n).map(|k| s0 + k * stride).collect();
                        idx.iter().for_each(|&k| taken[k] = true);
                        let rvas: Vec<String> = idx.iter().map(|&k| format!("{:x}", q[k] - g.base)).collect();
                        let img = if image { " image" } else { "" };
                        let _ = writeln!(f, "{:#x} n={n} stride={}{img} {}", start + s0 * 8, stride * 8, rvas.join(" "));
                    }
                }
            }
        }
    }
    log!(
        "natives: {runs} runs ({ptrs} pointers) in {regions} regions, {:.1} s -> {}",
        started.elapsed().as_secs_f64(),
        out.display()
    );
}
