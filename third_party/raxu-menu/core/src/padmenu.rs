// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.
// Palmline changes (GPL-3.0-or-later): see NOTICE.md. Changed for palmline integration (the palmline runtime's built-in menu): see UPSTREAM.md.

// The controller drives the menu here; keeping the controller (and the keys) from the game while
// the menu is open is the palmline runtime's (told through `crate::bridge::menu_open`). Upstream's
// input gate, which patched the game's pad update, is not taken: see UPSTREAM.md.

use crate::hotkey::{PAD_A, PAD_B, PAD_DPAD_DOWN, PAD_DPAD_LEFT, PAD_DPAD_RIGHT, PAD_DPAD_UP, PAD_LB, PAD_RB, PAD_Y};
use crate::locate::Game;
use crate::log;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn start(_: &Game) {
    *THREAD.lock().unwrap() = Some(std::thread::spawn(run));
}

pub fn stop() {
    if let Some(t) = THREAD.lock().unwrap().take() {
        let _ = t.join();
    }
    ACTIVE.store(false, Ordering::Relaxed);
    crate::bridge::menu_open(false);
}

const DELAY: Duration = Duration::from_millis(300);
const REPEAT: Duration = Duration::from_millis(100);

/// LB: previous tab when pressed. RB: next tab when let go, unless another button
/// came while it was held (RB + a D-pad direction opens and closes the menu).
fn bumper_tab(prev: u32, held: u32, rb_clean: &mut bool) -> Option<i32> {
    let down = held & !prev;
    if down & PAD_RB != 0 {
        *rb_clean = true;
    } else if held & PAD_RB != 0 && down != 0 {
        *rb_clean = false;
    }
    if down & PAD_LB != 0 {
        return Some(-1);
    }
    (prev & !held & PAD_RB != 0 && std::mem::take(rb_clean)).then_some(1)
}

fn run() {
    let (mut prev, mut repeat_at) = (0u32, Instant::now());
    let mut rb_clean = false;
    while crate::nap(Duration::from_millis(15)) {
        let held = crate::hotkey::pad_buttons();
        let down = held & !prev;
        let tab_step = bumper_tab(prev, held, &mut rb_clean);
        prev = held;
        let now = Instant::now();
        let open = crate::menu::is_open();
        crate::bridge::menu_open(open);
        if crate::hotkey::is_pad_open(held, down) {
            let combo = crate::lang::english(|| crate::hotkey::pad_open_label(crate::hotkey::pad_open_choice()));
            if open && active() {
                crate::menu::remote("close");
                log!("pad: {combo} closes the menu");
            } else {
                if !open {
                    crate::menu::remote("open");
                }
                ACTIVE.store(true, Ordering::Relaxed);
                log!("pad: {combo}: the controller drives the menu");
            }
            continue;
        }
        if active() && !open {
            ACTIVE.store(false, Ordering::Relaxed);
        }
        if !active() {
            continue;
        }
        if let Some(d) = tab_step {
            crate::menu::remote(if d < 0 { "tab-" } else { "tab+" });
        }
        let dirs = [(PAD_DPAD_UP, "up"), (PAD_DPAD_DOWN, "down"), (PAD_DPAD_LEFT, "left"), (PAD_DPAD_RIGHT, "right")];
        if let Some(&(_, k)) = dirs.iter().find(|d| down & d.0 != 0) {
            crate::menu::remote(k);
            repeat_at = now + DELAY;
        } else if let Some(&(_, k)) = dirs.iter().find(|d| held & d.0 != 0)
            && now >= repeat_at
        {
            crate::menu::remote(k);
            repeat_at = now + REPEAT;
        }
        for (bit, k) in [(PAD_A, "enter"), (PAD_Y, "tab")] {
            if down & bit != 0 {
                crate::menu::remote(k);
            }
        }
        if down & PAD_B != 0 {
            crate::menu::pad_back();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bumpers_switch_tabs() {
        use crate::hotkey::{PAD_A, PAD_DPAD_LEFT, PAD_LB, PAD_RB};
        let mut clean = false;
        let mut run = |seq: &[u32]| seq.windows(2).filter_map(|w| super::bumper_tab(w[0], w[1], &mut clean)).collect::<Vec<i32>>();
        assert_eq!(run(&[0, PAD_LB, 0]), [-1], "LB: previous tab on press");
        assert_eq!(run(&[0, PAD_RB, 0]), [1], "RB: next tab on release");
        assert_eq!(run(&[0, PAD_RB, PAD_RB | PAD_DPAD_LEFT, PAD_RB, 0]), [0; 0], "RB + left closes, no tab");
        assert_eq!(run(&[0, PAD_RB, PAD_RB | PAD_A, PAD_RB, 0]), [0; 0]);
        assert_eq!(run(&[0, PAD_RB, 0, PAD_RB, 0]), [1, 1]);
    }
}
