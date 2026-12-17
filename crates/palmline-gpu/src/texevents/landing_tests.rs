//! The handles a drain sends as a batch, and the held slots a landing lets go.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use crate::descriptor::View;
use crate::descriptor::host::By;

use super::*;
use super::holds::{HOLDS_TEST_LOCK, any_held, held_copied, test_hold};
/// A 2D texture, 256x256, one slice, one level, RGBA8.
const KEY: [u32; 14] = [3, 0, 0, 0, 256, 0, 256, 0x1_0001, 28, 1, 0, 0, 0, 0];

/// A mip handle of an index and generation no other test uses.
fn handle(n: u64) -> u64 {
    crate::mips::HANDLE | 0xfff1 << 24 | n
}

fn shows(handle: u64, hosted: &Arc<Hosted>) {
    handle_shows(handle, KEY, 0, handle_shape(&KEY, 0).expect("a plain texture has a layout"), hosted.clone());
}

/// The whole-level view of the handle's texture.
fn view(handle: u64) -> View {
    let mut desc = [0; 16];
    desc[..8].copy_from_slice(&[28, 4, 0x1688, 0, 0, 1, 0, 0]);
    (desc[10], desc[11]) = (handle as u32, (handle >> 32) as u32);
    View::Placed(false, KEY, desc)
}

/// Five handles from `first` on, whose sent textures `send` is told of, and
/// what the registry has for each then: which of its textures is the entry,
/// which wait, and which have left.
fn sent(first: u64, send: impl Fn(&[(u64, &Arc<Hosted>)])) -> Vec<(Option<usize>, Vec<usize>, Vec<bool>)> {
    let handles: Vec<u64> = (first..first + 5).map(handle).collect();
    // Each its entry, then those that wait behind it.
    let textures: Vec<Vec<Arc<Hosted>>> =
        [4, 2, 2, 1, 2].iter().map(|&n| (0..n).map(|_| Hosted::never_made()).collect()).collect();
    for (&handle, textures) in handles.iter().zip(&textures) {
        textures.iter().for_each(|hosted| shows(handle, hosted));
    }
    // The fifth is released before the drain sends its texture.
    handle_released(handles[4]);
    let stranger = Hosted::never_made();
    send(&[
        // The second that waits (the first is passed over), told twice, and
        // one passed over already; the third goes on waiting.
        (handles[0], &textures[0][2]),
        (handles[0], &textures[0][2]),
        (handles[0], &textures[0][1]),
        // No texture of the handle's, then the one that waits.
        (handles[1], &stranger),
        (handles[1], &textures[1][1]),
        // Another handle's texture; nothing waits; released; not known.
        (handles[2], &textures[1][1]),
        (handles[3], &textures[3][0]),
        (handles[4], &textures[4][1]),
        (handle(first + 5), &stranger),
    ]);
    let found = with_registry(|r| {
        let seen = |handle: &u64, textures: &Vec<Arc<Hosted>>| {
            let which = |e: &Entry| textures.iter().position(|t| Arc::ptr_eq(t, &e.hosted)).expect("one of the handle's");
            (
                r.entries.get(handle).map(which),
                r.waiting.get(handle).map_or_else(Vec::new, |waiting| waiting.iter().map(which).collect()),
                textures.iter().map(|t| t.left.load(Relaxed)).collect(),
            )
        };
        handles.iter().zip(&textures).map(|(handle, textures)| seen(handle, textures)).collect()
    });
    handles.iter().for_each(|&handle| handle_released(handle));
    found
}

/// A drain's handles told as one batch leave the registry as told one by
/// one.
#[test]
fn handles_sent_as_a_batch_are_as_sent_one_by_one() {
    let one_by_one = sent(0x10, |entries| entries.iter().for_each(|&(handle, hosted)| handle_sent(handle, hosted)));
    let batch = sent(0x20, handle_sent_batch);
    let in_parts = sent(0x30, |entries| entries.chunks(2).for_each(handle_sent_batch));
    assert_eq!(batch, one_by_one);
    assert_eq!(in_parts, one_by_one);
    // Worked out by hand.
    assert_eq!(
        one_by_one,
        [
            (Some(2), vec![3], vec![true, true, false, false]),
            (Some(1), vec![], vec![true, false]),
            (Some(0), vec![1], vec![false, false]),
            (Some(0), vec![], vec![false]),
            (None, vec![], vec![true, true]),
        ]
    );
    handle_sent_batch(&[]);
}

/// Of the held slots the worker gets those whose copy is sent and run
/// before any reader, whose texture is in the registry still; it marks
/// none, and the drain's look has those and the ones whose texture left.
#[test]
fn a_landing_lists_the_held_slots_whose_texture_is_copied() {
    if view_age() {
        eprintln!("view ages are held here, and these textures have no views; skipped");
        return;
    }
    let _holds = HOLDS_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(!any_held());
    // (Slots of no heap: a hold looks at none.)
    let slots = [0x7e57_1000u64, 0x7e57_1020, 0x7e57_1040];
    let [copied, left, uncopied] = slots;
    let textures: Vec<Arc<Hosted>> = slots.iter().map(|_| Hosted::never_made()).collect();
    for (n, (&slot, hosted)) in slots.iter().zip(&textures).enumerate() {
        let handle = handle(0x40 + n as u64);
        shows(handle, hosted);
        assert!(matches!(hold(slot, 1 + n as u64, &view(handle), By::Drain), Hold::Keep));
    }
    assert!(any_held());
    let mut listed = vec![7];
    held_copied(&mut listed);
    assert!(listed.is_empty(), "none is copied: {listed:x?}");

    textures[0].set_sent(1);
    textures[1].set_sent(1);
    handle_released(handle(0x41));
    held_copied(&mut listed);
    assert_eq!(listed, [copied]);
    assert_eq!(slots.map(test_hold), [Some(false); 3], "the worker marks none");
    assert_eq!(due(), [copied, left]);
    assert_eq!(slots.map(test_hold), [Some(true), Some(true), Some(false)]);

    slots.iter().for_each(|&slot| not_held(slot));
    for n in [0x40, 0x42] {
        handle_released(handle(n));
    }
    assert!(!any_held());
    assert_eq!(test_hold(uncopied), None);
}
