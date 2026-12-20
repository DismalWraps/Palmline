//! Start switches the VIctory Launcher sends that act on the title's code
//! or on the environment before the title runs: which of the title's two
//! upscalers runs and the render scale of its own (`PALMLINE_TITLE_UPSCALER`,
//! `PALMLINE_RENDER_SCALE`), the game clock's least step when the frame-rate
//! cap is "uncapped", and safe mode (`PALMLINE_SAFE`).
//!
//! The title's places are ported from VIctory-RT (GPL-3.0-or-later):
//! `victory-loader`'s `resolution` (the upscaler pick and the own
//! upscaler's scale, pull request #53 there) and `frame_rate` (the game
//! clock's rate). They are the same in build 1.0.2.1, the only build they
//! are written in; each place's bytes are compared first and a place that
//! holds others is left as it is, said in the log.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::hooks::RETAIL_BUILD;

// ------------------------------------------------------------ safe mode

/// The speed paths `PALMLINE_SAFE=1` turns off, each one's variable not
/// set already: the variable, the value that turns it off, and its name for
/// the log. Each is on by default and has an off switch of its own; none
/// changes the picture. Not among them: the translation's passes
/// (`PALMLINE_SHADER_OPT`, a new translation of every shader) and buffer
/// views by byte offset (`PALMLINE_BYTE_VIEWS`, by element they may read
/// other bytes), nor the fixes that are on by default
/// (`PALMLINE_RANGE_ALLOCATOR_FIX`).
const SAFE: &[(&str, &str, &str)] = &[
    ("PALMLINE_FAST_HEAP_TABLES", "0", "the fast heap table cache"),
    ("PALMLINE_OPT_COPY_BATCH", "0", "copy-upload batching"),
    ("PALMLINE_OPT_VIEW_MIRROR", "0", "the descriptor view mirror"),
    ("PALMLINE_OPT_LIST_REUSE", "0", "the command-list reuse fast path"),
    ("PALMLINE_OPT_RELEASE_HELD", "0", "the non-blocking release and its reaper thread"),
    // The title's own five recording threads, none added.
    ("PALMLINE_SUBRENDER_WORKERS", "5", "the added recording threads"),
    // Nothing bound: the host's scheduler places every thread.
    ("PALMLINE_CORES", "free", "the title's threads bound to the better cores"),
];

/// Whether `PALMLINE_SAFE`'s value asks for safe mode.
fn safe_asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
}

/// The entries of [`SAFE`] safe mode sets, and the variables it leaves as
/// the environment has them (`set` says whether a variable is set).
fn safe_split(set: impl Fn(&str) -> bool) -> (Vec<&'static (&'static str, &'static str, &'static str)>, Vec<&'static str>) {
    let (kept, off): (Vec<_>, Vec<_>) = SAFE.iter().partition(|(var, _, _)| set(var));
    (off, kept.into_iter().map(|(var, _, _)| *var).collect())
}

/// `PALMLINE_SAFE=1`: the speed paths of [`SAFE`] off, each whose variable
/// the environment does not set; one line in the log says which. Call at
/// the start of the run, before anything reads them.
pub fn safe_mode() {
    if !safe_asked(std::env::var("PALMLINE_SAFE").ok().as_deref()) {
        return;
    }
    let (off, kept) = safe_split(|var| std::env::var_os(var).is_some());
    for &&(var, to, _) in &off {
        // SAFETY: at the start of the run, before any thread of ours reads
        // the environment (as `menu_choices` sets its variables).
        unsafe { std::env::set_var(var, to) };
        // A restart from the menu leaves them out and sets them again.
        palmline_hle::settings::set_by_menu(var);
    }
    let list = |entries: &[&(&str, &str, &str)]| {
        entries.iter().map(|(var, to, what)| format!("{what} ({var}={to})")).collect::<Vec<_>>().join(", ")
    };
    println!(
        "safe mode      PALMLINE_SAFE=1: turned off {}{}",
        if off.is_empty() { "nothing".to_owned() } else { list(&off) },
        if kept.is_empty() { String::new() } else { format!("; left as the environment sets them: {}", kept.join(", ")) }
    );
}

// --------------------------------------------- the title's own upscaler

/// The title's upscaler pick, `frame_upscaler_pick_mode` (+0x7e93f0), to
/// its first `ret`: 6, its own (TAA2), except on Series S with a flag of
/// its caps, 7, AMD FidelityFX.
const PICK_AT: usize = 0x7e_93f0;
const PICK: [u8; 62] = [
    0x48, 0x83, 0xec, 0x28, 0x80, 0x3d, 0x6d, 0xf0, 0x3a, 0x07, 0x00, 0x75, 0x09, 0x83, 0x3d, 0x68, 0xf0, 0x3a, 0x07, 0x00, 0x74,
    0x28, 0xe8, 0x35, 0xbd, 0x88, 0xff, 0x8a, 0x0d, 0x5b, 0xf0, 0x3a, 0x07, 0x80, 0xe1, 0x40, 0x80, 0xf9, 0x01, 0xb9, 0x07, 0x00,
    0x00, 0x00, 0x83, 0xd9, 0x00, 0x84, 0xc0, 0xb8, 0x06, 0x00, 0x00, 0x00, 0x0f, 0x45, 0xc1, 0x48, 0x83, 0xc4, 0x28, 0xc3,
];

/// The output FidelityFX's tables in the title are for. Asked for another
/// size it says so ("maxUpscaleSize must be 1920x1080") and gives 0 jitter
/// phases, and the title divides by that on entering the world
/// (+0x28f03e8; VIctory-RT, Series S at 2560x1440).
const FFX_OUTPUT: (u32, u32) = (1920, 1080);

/// What goes at [`PICK_AT`]: `mov eax, kind ; ret`, the rest `int3`.
fn pick_code(kind: u32) -> [u8; 62] {
    let mut code = [0xcc; 62];
    code[0] = 0xb8;
    code[1..5].copy_from_slice(&kind.to_le_bytes());
    code[5] = 0xc3;
    code
}

/// `PALMLINE_TITLE_UPSCALER`: 6 (the title's own) or 7 (FidelityFX).
fn parse_title_upscaler(text: &str) -> Option<u32> {
    text.trim().parse::<u32>().ok().filter(|k| matches!(k, 6 | 7))
}

/// The upscaler the pick is made to return, and whether the guard chose
/// it: as Series S with an output other than [`FFX_OUTPUT`], FidelityFX
/// (asked for, or the pick's own there) gives way to the title's own.
fn title_upscaler_kind(asked: Option<u32>, series_s: bool, output: Option<(u32, u32)>) -> (Option<u32>, bool) {
    let ffx_unfit = series_s && output.is_some_and(|size| size != FFX_OUTPUT);
    if ffx_unfit && asked != Some(6) { (Some(6), true) } else { (asked, false) }
}

fn upscaler_name(kind: u32) -> &'static str {
    if kind == 7 { "AMD FidelityFX, the Series S path" } else { "its own, TAA2" }
}

/// `PALMLINE_TITLE_UPSCALER=6|7`, with `PALMLINE_UPSCALER=off`: the title's
/// upscaler pick returns the one asked for, in the image at `base`; as
/// Series S with an output other than 1920x1080 the title's own (said).
/// With DLSS, FSR or DittoSR answering the pick (`PALMLINE_UPSCALER` not
/// off) it is left to them. Call before the title runs.
pub fn title_upscaler(hash: &str, base: usize, series_s: bool) {
    let text = std::env::var("PALMLINE_TITLE_UPSCALER").ok();
    let asked = text.as_deref().and_then(|t| {
        let kind = parse_title_upscaler(t);
        if kind.is_none() {
            println!("upscaler       PALMLINE_TITLE_UPSCALER={t}: expected 6 (the title's own) or 7 (FidelityFX); the title picks");
        }
        kind
    });
    if palmline_hle::dlss::wanted() {
        if let Some(t) = &text {
            println!(
                "upscaler       PALMLINE_TITLE_UPSCALER={t} not used: DLSS, FSR or DittoSR answer the title's upscaler (PALMLINE_UPSCALER=off leaves the title's own two)"
            );
        }
        return;
    }
    let output = palmline_hle::settings::requested_resolution();
    let (kind, guarded) = title_upscaler_kind(asked, series_s, output);
    if guarded && let Some((w, h)) = output {
        println!(
            "upscaler       as Series S with an output of {w}x{h} the title's own upscaler (6) is taken: its FidelityFX (7) has tables for 1920x1080 alone and stops the title on entering the world"
        );
    }
    let Some(kind) = kind else { return };
    if hash != RETAIL_BUILD {
        println!("upscaler       the title's upscaler pick is left as it is: not build 1.0.2.1");
        return;
    }
    // SAFETY: build 1.0.2.1's image (its hash), mapped at `base`; no title
    // code runs yet; the bytes compared are the function to its `ret`,
    // whole instructions, and the code put there is as long.
    match unsafe { palmline_loader::patch(base + PICK_AT, &PICK, &pick_code(kind)) } {
        Ok(()) => println!("upscaler       the title's upscaler is {kind} ({}): its pick returns it", upscaler_name(kind)),
        Err(e) => println!("upscaler       the title's upscaler pick at title+{PICK_AT:#x} is left as it is ({e}); the title picks"),
    }
}

// ------------------------------------------------------- render scale

/// The title's own upscaler, its method +0x28f1e70: `mov dword [rcx+90h],
/// 2/3`, the scale its render size is of the output's (+0x7e9440
/// multiplies by it; +0x94, the largest render size, is the larger of it
/// and another). The native ultrawide output writes 1.0 there
/// (`crate::hooks::ultrawide_output`).
const OWN_SCALE_AT: usize = 0x28f_1e78;
const OWN_SCALE: [u8; 10] = [0xc7, 0x81, 0x90, 0x00, 0x00, 0x00, 0xab, 0xaa, 0x2a, 0x3f];

/// `PALMLINE_RENDER_SCALE`: 0.5 to 1.0 of the output's width and height.
fn parse_render_scale(text: &str) -> Option<f32> {
    text.trim().parse::<f32>().ok().filter(|s| (0.5..=1.0).contains(s))
}

/// What goes at [`OWN_SCALE_AT`] for `scale`: the same store, of `scale`.
fn own_scale_code(scale: f32) -> [u8; 10] {
    let mut code = OWN_SCALE;
    code[6..].copy_from_slice(&scale.to_le_bytes());
    code
}

/// `PALMLINE_RENDER_SCALE=<0.5..1.0>`: the title's own upscaler renders
/// at that part of the output size in place of its 2/3, in the image at
/// `base`. It acts while the title's own upscaler runs (DLSS, FSR and
/// DittoSR take theirs from `upscaler_mode`). Call before the title runs,
/// after the native ultrawide output (whose 1.0 is kept).
pub fn render_scale(hash: &str, base: usize) {
    let Ok(text) = std::env::var("PALMLINE_RENDER_SCALE") else { return };
    let Some(scale) = parse_render_scale(&text) else {
        println!("render scale   PALMLINE_RENDER_SCALE={text}: expected 0.5 to 1.0; the title's 2/3 is kept");
        return;
    };
    if hash != RETAIL_BUILD {
        println!("render scale   PALMLINE_RENDER_SCALE={text} not used: not build 1.0.2.1; the title's 2/3 is kept");
        return;
    }
    let at = base + OWN_SCALE_AT;
    // SAFETY: build 1.0.2.1's image (its hash), mapped at `base`; no title
    // code runs yet; one whole instruction, of the same length.
    match unsafe { palmline_loader::patch(at, &OWN_SCALE, &own_scale_code(scale)) } {
        Ok(()) => {
            let size = palmline_hle::settings::requested_resolution().map_or(String::new(), |(w, h)| {
                format!(", {}x{} of {w}x{h}", (w as f32 * scale).round() as u32, (h as f32 * scale).round() as u32)
            });
            println!(
                "render scale   the title's own upscaler renders at {scale} of the output{size} (its 2/3 replaced, PALMLINE_RENDER_SCALE){}",
                if palmline_hle::dlss::wanted() {
                    "; it acts only while the title's own upscaler runs: with DLSS, FSR or DittoSR the upscaler mode sets the size"
                } else {
                    ""
                }
            );
        }
        Err(e) => {
            // SAFETY: the same instruction's bytes, read.
            let there = unsafe { std::slice::from_raw_parts(at as *const u8, OWN_SCALE.len()) };
            if there == own_scale_code(1.0) {
                println!("render scale   PALMLINE_RENDER_SCALE={text} not used: the native ultrawide output renders at 1.0");
            } else {
                println!("render scale   PALMLINE_RENDER_SCALE={text} not used: title+{OWN_SCALE_AT:#x} not patched ({e})");
            }
        }
    }
}

// ------------------------------------------------ game clock at any frame rate

/// `+0x2241fd0`, the rate the game clock's least step is made of (`1 /
/// rate`, `+0x6849844`, made at `+0x22435de` and `+0x2241190`): the
/// frame-rate cap, or with no cap (0) the display mode's refresh over the
/// sync interval (60 with the title's own modes), else 30. The clock's step
/// (`+0x2226040` and the main one at `+0x2226833`) is the frame's real time,
/// at most 1/15 s and at least that least step, so every frame shorter than
/// 1/rate counted as 1/rate: the game ran faster than real time whenever
/// frames came quicker than the cap, at 40 (whose interval in the title's
/// table is 60's) up to half again, at 30 a little with each early frame,
/// and uncapped at 1/60 s above 60 frames a second. From the cap's read
/// (`cmp dword [rax+210h], 0`) to its `vcvtsi2ss`.
const SIM_RATE_AT: usize = 0x224_1fdb;
const SIM_RATE: [u8; 20] = [
    0x83, 0xb8, 0x10, 0x02, 0x00, 0x00, 0x00, // cmp dword [rax+210h], 0
    0x74, 0x12, // je (no cap)
    0xe8, 0xc7, 0xa1, 0xe0, 0x02, // call (the settings, again)
    0x8b, 0x80, 0x10, 0x02, 0x00, 0x00, // mov eax, [rax+210h]
];

/// What goes at [`SIM_RATE_AT`]: 1000 at every cap, a least step of 1 ms
/// (the title's own frame time for no limit), so the game clock steps by
/// each frame's real time whatever the frame rate; the cap only paces the
/// frames (`palmline_gpu::frame`). The settings' read is left out with the
/// call before it (the code after takes only `eax`).
const SIM_RATE_CODE: [u8; 20] = [
    0xb8, 0xe8, 0x03, 0x00, 0x00, // mov eax, 1000
    0x0f, 0x1f, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00, // nop (8 bytes)
    0x0f, 0x1f, 0x80, 0x00, 0x00, 0x00, 0x00, // nop (7 bytes)
];

/// The game clock steps by each frame's real time at every frame-rate cap
/// ([`SIM_RATE`]), in the image at `base`. Call before the title runs.
pub fn title_frame_rate(hash: &str, base: usize) {
    if hash != RETAIL_BUILD {
        tracing::warn!("frame rate: not build 1.0.2.1; uncapped, the game clock steps at least 1/60 s");
        return;
    }
    // SAFETY: build 1.0.2.1's image (its hash), mapped at `base`; no title
    // code runs yet; whole instructions, replaced by as many bytes of whole
    // instructions without a relative operand.
    match unsafe { palmline_loader::patch(base + SIM_RATE_AT, &SIM_RATE, &SIM_RATE_CODE) } {
        Ok(()) => tracing::info!(
            "frame rate: the game clock steps by each frame's real time at every cap (least step 1 ms, title+{SIM_RATE_AT:#x})"
        ),
        Err(e) => tracing::warn!(
            "frame rate: the game clock's rate at title+{SIM_RATE_AT:#x} not patched ({e}); frames quicker than the cap run the game fast"
        ),
    }
}

// ------------------------------------------------- the game clock's step

/// Where the game clock reads the time, once a tick (`+0x22264d0`, called
/// from the in-game tick): under its lock it takes the time-stamp counter
/// through its import of `QueryPerformanceCounter` ([`CLOCK_COUNTER`]),
/// takes away the count it kept at the tick before ([`CLOCK_LAST`]), turns
/// the difference into seconds by its factor ([`CLOCK_SECONDS`]) and keeps
/// a second reading as the next tick's start. This is the call that lets go
/// of the lock, before the first reading.
const CLOCK_LOCK_LEFT_AT: usize = 0x222_65be;
/// `call +0x4d9dab0` (the lock's release).
const CLOCK_LOCK_LEFT: [u8; 5] = [0xe8, 0xed, 0x74, 0xb7, 0x02];
const CLOCK_LOCK_RELEASE: usize = 0x4d9_dab0;
/// The clock's code after it, compared with the image so the places below
/// are known to be the ones it reads: `mov rdi, [counter import]`, `mov
/// rcx, [last count]`, `vmulss xmm7, xmm0, [seconds a count]` and `mov
/// [last count], rax`.
const CLOCK_READS: [(usize, &[u8]); 4] = [
    (0x222_66a1, &[0x48, 0x8b, 0x3d, 0xa8, 0xce, 0x56, 0x04]),
    (0x222_66bd, &[0x48, 0x8b, 0x0d, 0xac, 0xfb, 0x21, 0x05]),
    (0x222_66d4, &[0xc5, 0xfa, 0x59, 0x3d, 0xe4, 0x8e, 0xc2, 0x07]),
    (0x222_66e1, &[0x48, 0x89, 0x05, 0x88, 0xfb, 0x21, 0x05]),
];
/// The import's slot, the count kept at the last tick (`i64`) and the
/// seconds a count (`f32`, made at the title's start).
const CLOCK_COUNTER: usize = 0x679_3550;
const CLOCK_LAST: usize = 0x744_6270;
const CLOCK_SECONDS: usize = 0x9e4_f5c0;

static CLOCK_BASE: AtomicUsize = AtomicUsize::new(0);

/// In place of the lock's release in the game clock: the release, then the
/// count kept at the last tick moved so that the clock's reading right
/// after it gives the step [`palmline_gpu::gameclock::step`] gives for the
/// tick's real time. Nothing is moved before the title made its factor,
/// for a count of none, or where the step is the tick's own time.
extern "system" fn clock_lock_left(lock: usize) -> usize {
    let base = CLOCK_BASE.load(Ordering::Acquire);
    // SAFETY: the title's release ([`title_clock`] checked the call's bytes),
    // with the call's own argument.
    let release: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(base + CLOCK_LOCK_RELEASE) };
    let released = release(lock);
    // SAFETY: the places of build 1.0.2.1's data (its hash, and the reads
    // compared in `title_clock`); the import's slot holds the function the
    // clock calls next, with its signature; only this thread, in the
    // clock, reads or writes the last count.
    unsafe {
        let seconds = f64::from(((base + CLOCK_SECONDS) as *const f32).read());
        let last_at = (base + CLOCK_LAST) as *mut i64;
        let last = last_at.read();
        let counter: extern "system" fn(*mut i64) -> i32 = std::mem::transmute(((base + CLOCK_COUNTER) as *const usize).read());
        let mut now = 0i64;
        if seconds > 0.0 && seconds.is_finite() && last > 0 && counter(&mut now) != 0 && now > last {
            let real = (now - last) as f64 * seconds;
            let given = palmline_gpu::gameclock::step(real);
            if given.is_finite() && given > 0.0 && given != real {
                last_at.write(now - (given / seconds).round() as i64);
            }
        }
    }
    released
}

/// Each game tick's step from the game clock's smoothing
/// (`palmline_gpu::gameclock`), in the image at `base`; the steps are
/// measured for the meter with `PALMLINE_SMOOTH_CLOCK=0` too. Call before
/// the title runs.
pub fn title_clock(hash: &str, base: usize) {
    if hash != RETAIL_BUILD {
        tracing::debug!("game clock: not build 1.0.2.1, each tick keeps its own time and nothing is measured");
        return;
    }
    // SAFETY: build 1.0.2.1's image (its hash), mapped at `base`; read only.
    let reads_ok = CLOCK_READS.iter().all(|&(rva, bytes)| unsafe { std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) } == bytes);
    if !reads_ok {
        tracing::warn!("game clock: its reads are not those of the table; each tick keeps its own time");
        return;
    }
    CLOCK_BASE.store(base, Ordering::Release);
    palmline_gpu::gameclock::wanted();
    // SAFETY: the bytes are the retail build's (its hash), compared before
    // they are written; `clock_lock_left` has the release's signature and
    // keeps the registers the clock reads after the call (callee-saved);
    // no title code runs yet.
    match unsafe { palmline_loader::call_site(base + CLOCK_LOCK_LEFT_AT, &CLOCK_LOCK_LEFT, clock_lock_left as *const () as usize) } {
        Ok(()) => tracing::info!("game clock: its step goes through the layer (title+{CLOCK_LOCK_LEFT_AT:#x})"),
        Err(e) => tracing::warn!("game clock: not placed at title+{CLOCK_LOCK_LEFT_AT:#x} ({e}); each tick keeps its own time"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_mode_is_asked_by_1_and_sets_only_what_is_unset() {
        assert!(safe_asked(Some("1")));
        assert!(safe_asked(Some(" on ")));
        assert!(!safe_asked(Some("0")));
        assert!(!safe_asked(Some("")));
        assert!(!safe_asked(None));
        let (off, kept) = safe_split(|var| var == "PALMLINE_OPT_COPY_BATCH");
        assert_eq!(kept, ["PALMLINE_OPT_COPY_BATCH"]);
        assert_eq!(off.len(), SAFE.len() - 1);
        assert!(off.iter().all(|(var, _, _)| *var != "PALMLINE_OPT_COPY_BATCH"));
        let (off, kept) = safe_split(|_| false);
        assert_eq!(off.len(), SAFE.len());
        assert!(kept.is_empty());
        for var in ["PALMLINE_FAST_HEAP_TABLES", "PALMLINE_OPT_VIEW_MIRROR", "PALMLINE_OPT_LIST_REUSE", "PALMLINE_OPT_RELEASE_HELD"] {
            assert_eq!(SAFE.iter().find(|(v, _, _)| *v == var).map(|e| e.1), Some("0"), "{var}");
        }
    }

    #[test]
    fn the_switches_parse() {
        for (text, scale) in [("0.5", Some(0.5)), ("0.6", Some(0.6)), ("0.75", Some(0.75)), (" 0.85 ", Some(0.85)), ("1.0", Some(1.0)), ("1", Some(1.0))] {
            assert_eq!(parse_render_scale(text), scale, "{text}");
        }
        for text in ["0.4", "1.5", "", "half"] {
            assert_eq!(parse_render_scale(text), None, "{text}");
        }
        assert_eq!(parse_title_upscaler("6"), Some(6));
        assert_eq!(parse_title_upscaler(" 7 "), Some(7));
        assert_eq!(parse_title_upscaler("5"), None);
        assert_eq!(parse_title_upscaler("fsr"), None);
    }

    /// As Series S, FidelityFX gives way to the title's own upscaler at an
    /// output other than 1920x1080; Series X and 1920x1080 keep what is asked.
    #[test]
    fn the_series_s_guard() {
        let qhd = Some((2560, 1440));
        assert_eq!(title_upscaler_kind(Some(7), true, qhd), (Some(6), true));
        assert_eq!(title_upscaler_kind(None, true, qhd), (Some(6), true));
        assert_eq!(title_upscaler_kind(Some(6), true, qhd), (Some(6), false));
        assert_eq!(title_upscaler_kind(Some(7), true, Some(FFX_OUTPUT)), (Some(7), false));
        assert_eq!(title_upscaler_kind(Some(7), true, None), (Some(7), false));
        assert_eq!(title_upscaler_kind(Some(7), false, qhd), (Some(7), false));
        assert_eq!(title_upscaler_kind(None, false, qhd), (None, false));
    }

    /// The bytes compared are the title's, and the code put there is what
    /// it should be.
    #[test]
    fn the_codes() {
        // The pick: its `ret` last, its two kinds in it.
        assert_eq!(PICK[61], 0xc3);
        assert_eq!(PICK[39..44], [0xb9, 7, 0, 0, 0]);
        assert_eq!(PICK[49..54], [0xb8, 6, 0, 0, 0]);
        assert_eq!(pick_code(7)[..6], [0xb8, 7, 0, 0, 0, 0xc3]);
        assert!(pick_code(6)[6..].iter().all(|&b| b == 0xcc));
        // The own upscaler's scale: 2/3, and only the immediate changes.
        assert_eq!(OWN_SCALE[6..], (2.0f32 / 3.0).to_le_bytes());
        assert_eq!(own_scale_code(0.5)[..6], OWN_SCALE[..6]);
        assert_eq!(own_scale_code(0.5)[6..], 0.5f32.to_le_bytes());
        // The game clock's rate: 1000 in eax, where the cap's read ended,
        // and whole nops to the `vcvtsi2ss` of it.
        assert_eq!(SIM_RATE_CODE.len(), SIM_RATE.len());
        assert_eq!(SIM_RATE[14..16], [0x8b, 0x80]);
        assert_eq!(SIM_RATE_CODE[0], 0xb8);
        assert_eq!(u32::from_le_bytes(SIM_RATE_CODE[1..5].try_into().unwrap()), 1000);
        assert_eq!(SIM_RATE_CODE[5..8], [0x0f, 0x1f, 0x84]);
        assert_eq!(SIM_RATE_CODE[13..16], [0x0f, 0x1f, 0x80]);
    }
}
