//! Lists of ours opened before they are needed, so that a submission's sends
//! find one to record into and the resets are made on the lander
//! (`super::landing`), which no frame waits for. Each has an allocator of its own,
//! which backs no other list: so it may stay open while the threads' shared
//! allocators (`crate::allocators`) come and go, and keeps to the one list
//! an allocator that some cards ask for. With none open the caller opens a
//! list the other way.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use windows::Win32::Graphics::Direct3D12::*;

use super::copies::SentFor;
use crate::allocators::{COPY, DIRECT};

/// The most lists of each kind (`crate::allocators`' places): a few
/// submissions' worth, as those sent wait here for the card.
const MOST: [usize; 2] = [6, 8];
const KINDS: [D3D12_COMMAND_LIST_TYPE; 2] = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COPY];

static READY_DIRECT: Mutex<Pool<Slot>> = Mutex::new(Pool::new());
static READY_COPY: Mutex<Pool<Slot>> = Mutex::new(Pool::new());

/// Lists asked for since the last report: taken here, and none open.
static ASKED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Never held over a host call, a drop of a slot or of what it holds.
fn pool(kind: usize) -> MutexGuard<'static, Pool<Slot>> {
    let pool = if kind == COPY { &READY_COPY } else { &READY_DIRECT };
    pool.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the lists of one kind are.
struct Pool<T> {
    /// Open, with nothing recorded.
    open: Vec<T>,
    /// Closed and sent, with what has to be done before they are opened
    /// again.
    resting: Vec<(SentFor, T)>,
    /// All there are: these, those out with a sender, and those being
    /// made or opened.
    made: usize,
}

impl<T> Pool<T> {
    const fn new() -> Self {
        Self { open: Vec::new(), resting: Vec::new(), made: 0 }
    }

    /// Takes out the ones resting that the card is done with.
    fn due(&mut self, finished: u64, copied: u64) -> Vec<T> {
        self.resting.extract_if(.., |(sent, _)| sent.done(finished, copied)).map(|(_, item)| item).collect()
    }

    /// How many are to be made for there to be `most`, counted as made
    /// from here on ([`Pool::lost`] for one that could not be).
    fn reserve(&mut self, most: usize) -> usize {
        let missing = most.saturating_sub(self.made);
        self.made += missing;
        missing
    }

    /// `count` of them are no more.
    fn lost(&mut self, count: usize) {
        self.made = self.made.saturating_sub(count);
    }
}

/// One list and its allocator.
pub(super) struct Slot {
    kind: usize,
    allocator: ID3D12CommandAllocator,
    pub(super) list: ID3D12GraphicsCommandList,
    /// The copies its recording names, held until it has run.
    held: Vec<Arc<crate::shadow::Shadow>>,
}

impl Drop for Slot {
    /// Dropped, as any list, only with nothing of it left for the card
    /// to run: another may be made in its place.
    fn drop(&mut self) {
        pool(self.kind).lost(1);
    }
}

impl Slot {
    /// A new one, open. Its place is counted already ([`Pool::reserve`]).
    fn make(device: &ID3D12Device, kind: usize) -> windows::core::Result<Self> {
        crate::made::at(if kind == COPY { "copy list opened ahead" } else { "list opened ahead" }, 0);
        // SAFETY: plain object creation; a new list is open on the
        // allocator it is made with.
        let (allocator, list) = unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(KINDS[kind])?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, KINDS[kind], &allocator, None)?;
            (allocator, list)
        };
        Ok(Self { kind, allocator, list, held: Vec::new() })
    }

    /// Opens it again, closed and with the card done with it.
    fn reopen(&self) -> windows::core::Result<()> {
        // SAFETY: what it was sent for is done ([`SentFor::done`]), so
        // the card runs nothing recorded from the allocator, which backs
        // this list alone; the list is closed, and only the lander has it.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)
        }
    }

    /// Closed and sent: kept with `held`, the copies it names, until
    /// `sent` is done.
    pub(super) fn rest(mut self, sent: SentFor, held: Vec<Arc<crate::shadow::Shadow>>) {
        self.held = held;
        pool(self.kind).resting.push((sent, self));
    }
}

/// An open list of `kind`, if there is one.
pub(super) fn take(kind: usize) -> Option<Slot> {
    let slot = pool(kind).open.pop();
    ASKED[usize::from(slot.is_none())].fetch_add(1, Ordering::Relaxed);
    slot
}

/// [`ASKED`], taken for the report.
pub(super) fn take_asked() -> [u64; 2] {
    ASKED.each_ref().map(|n| n.swap(0, Ordering::Relaxed))
}

/// On the lander: opens the lists the card is done with, and makes those
/// still missing.
pub(super) fn refill(device: &ID3D12Device, finished: u64, copied: u64) {
    for kind in [COPY, DIRECT] {
        let (due, mut missing) = {
            let mut pool = pool(kind);
            (pool.due(finished, copied), pool.reserve(MOST[kind]))
        };
        let mut open = Vec::with_capacity(due.len() + missing);
        for mut slot in due {
            slot.held.clear();
            match slot.reopen() {
                Ok(()) => open.push(slot),
                // (Dropped: one is made in its place at the next landing.)
                Err(e) => refused(&e),
            }
        }
        while missing > 0 {
            match Slot::make(device, kind) {
                Ok(slot) => open.push(slot),
                Err(e) => {
                    pool(kind).lost(missing);
                    refused(&e);
                    break;
                }
            }
            missing -= 1;
        }
        if !open.is_empty() {
            pool(kind).open.append(&mut open);
        }
    }
}

fn refused(error: &windows::core::Error) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::warn!(%error, "submissions: a list could not be opened ahead; lists are opened as they are needed (said once)");
    });
}

#[cfg(test)]
mod tests {
    use super::{Pool, SentFor};

    fn sent(number: u64, copies: u64) -> SentFor {
        SentFor { number, copies }
    }

    #[test]
    fn a_list_sent_is_due_only_once_the_card_is_done_with_it() {
        let mut pool = Pool::new();
        pool.resting = vec![(sent(5, 0), "five"), (sent(7, 0), "seven"), (sent(5, 3), "five, behind copies")];
        assert!(pool.due(4, 9).is_empty(), "not finished");
        // The submission is finished, but not the copies: a frame that
        // waits for no copy took the number.
        assert_eq!(pool.due(5, 2), ["five"]);
        assert!(pool.due(6, 2).is_empty(), "given out once only");
        assert_eq!(pool.due(6, 3), ["five, behind copies"]);
        assert_eq!(pool.due(7, 3), ["seven"]);
        assert!(pool.resting.is_empty() && pool.open.is_empty(), "opened by the caller, unlocked");
    }

    #[test]
    fn no_more_are_made_than_the_most_wherever_they_are() {
        let mut pool = Pool::new();
        assert_eq!(pool.reserve(3), 3);
        assert_eq!(pool.reserve(3), 0, "those being made count");
        pool.open.extend([1, 2, 3]);
        let out = pool.open.pop().unwrap();
        assert_eq!(pool.reserve(3), 0, "one out with a sender counts");
        pool.resting.push((sent(1, 0), out));
        assert_eq!(pool.reserve(3), 0, "and one on the card");
    }

    #[test]
    fn a_list_lost_is_made_again() {
        let mut pool = Pool::<u32>::new();
        assert_eq!(pool.reserve(4), 4);
        // Two were made, the third was refused: that one and the fourth
        // are not there.
        pool.lost(2);
        assert_eq!(pool.reserve(4), 2);
        pool.lost(99);
        assert_eq!(pool.made, 0);
    }

    #[test]
    fn with_none_open_there_is_none_to_take() {
        let mut pool = Pool::new();
        pool.resting.push((sent(1, 0), ()));
        assert_eq!(pool.open.pop(), None, "one sent is never handed out");
    }
}
