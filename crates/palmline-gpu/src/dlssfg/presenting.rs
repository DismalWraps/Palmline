//! The presenting side under one lock ([`Presenting`]): our lists and their
//! runs, the pictures a frame goes through, and the pacer's wake event.

use crate::dlssfg::PROXY_UI_REST;
use crate::dlssfg::pacing::let_go_of;
use std::sync::atomic::Ordering::Release;
use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
use windows::Win32::System::Threading::ResetEvent;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_FENCE_FLAG_NONE, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET, ID3D12CommandAllocator,
    ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::dlss::{Params, result_text, succeeded};
use crate::host::{Host, transition};

use super::{DROPPED, Generator, LATE, OVER_REST, Over, PICTURE_REST, PRESENTED};
use super::camera::View;
use super::inputs::{describe, texture};
use super::midframe::{Midframe, disarm};
use super::pacing::{ShownMeter, pace_from_made};
use crate::dlssfg::pacing::anchor_wait_cap;

/// A list of ours and its allocator, our fence's value behind its last
/// run, and that run's marks for the card's time.
pub(super) struct OwnList {
    allocator: ID3D12CommandAllocator,
    pub(super) list: ID3D12GraphicsCommandList,
    pub(super) sent: u64,
    zones: crate::cardzones::OwnerLanded,
    /// The picture its last run put into the window ([`Presenting::show`]);
    /// none for its other work.
    shown: Option<Shown>,
}

/// What the card's time goes under (`crate::cardzones`) in the list that
/// generates, before the generation; and in a list that shows a picture.
pub(super) const CARD_KEPT: &str = "layer: frame generation's copies of the title's picture";

const CARD_SHOWN: &str = "layer: frame generation's pictures into the window";

/// Of lists whose last runs our fence was signalled `sent` behind (0: never
/// run), the places of those that have run by the fence's value `finished`,
/// in the order they ran.
fn ran_in_order(sent: impl Iterator<Item = u64>, finished: u64) -> Vec<usize> {
    let mut ran: Vec<(u64, usize)> = sent
        .enumerate()
        .filter(|&(_, sent)| sent != 0 && sent <= finished)
        .map(|(place, sent)| (sent, place))
        .collect();
    ran.sort_unstable();
    ran.into_iter().map(|(_, place)| place).collect()
}

/// The pictures of ours a frame goes through: the title's own, kept until
/// it is shown, and the generated ones; and our copies of the planes the
/// title lays over its picture, each with the format it is read in.
pub(super) struct Pictures {
    pub(super) kept: ID3D12Resource,
    pub(super) generated: Vec<ID3D12Resource>,
    pub(super) over: Vec<(ID3D12Resource, DXGI_FORMAT)>,
    pub(super) made_for: (u32, u32, i32),
    /// Width, height and format of each of the title's planes over it.
    over_for: Vec<(u64, u32, i32)>,
}

/// What a generator's feature is made for: one is made again when any of
/// it changes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Made {
    pub(super) generator: Generator,
    /// The pictures' width, height and format.
    pub(super) picture: (u32, u32, i32),
    pub(super) render: [u32; 2],
    /// FSR's creation flags ([`crate::fsrfg::flags`]); 0 for DLSS.
    pub(super) flags: u32,
}

/// A generator's feature: NGX's, or AMD's context.
pub(super) struct Feature {
    pub(super) of: Of,
    pub(super) made_for: Made,
}

pub(super) enum Of {
    Ngx(NgxFeature),
    Fsr(crate::fsrfg::Context),
    Mvfg(crate::mvfg::Context),
}

/// NGX's feature and the map it is evaluated with.
pub(super) struct NgxFeature {
    pub(super) handle: usize,
    pub(super) params: usize,
}

impl Drop for NgxFeature {
    fn drop(&mut self) {
        let Some(ngx) = crate::dlss::ngx() else { return };
        let _held = crate::dlss::lock();
        // SAFETY: a handle and a map from the core; every list of ours that
        // evaluated the feature has run ([`Presenting::retire`], or waited
        // for when frame generation goes off: [`switch`]).
        unsafe {
            let result = (ngx.release)(self.handle as *mut c_void);
            if !succeeded(result) {
                tracing::warn!(result = %result_text(result), "DLSS frame generation: the feature could not be released");
            }
            (ngx.destroy)(self.params as *mut Params);
        }
    }
}

/// One of our pictures to show.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shown {
    Generated(usize),
    Kept,
}

/// A late pacer cannot display pictures at deadlines already passed.
/// Keep the newest one due, but never skip the title's own picture.
pub(super) fn take_due(waiting: &mut VecDeque<(Instant, Shown)>, now: Instant) -> Option<(Shown, u64)> {
    let mut skipped = 0;
    while let Some(&(at, shown)) = waiting.front() {
        if at > now { break; }
        waiting.pop_front();
        if shown == Shown::Kept || waiting.front().is_none_or(|&(next, _)| next > now) {
            return Some((shown, skipped));
        }
        skipped += 1;
    }
    None
}

/// From 4× up (three or more pictures waiting), shifting every pending
/// deadline can consume the entire gap before the next render. Fit them
/// between the first generated frame and the original title-frame deadline
/// instead. The title frame never moves later: when the first generated frame
/// is ready only after its deadline, the generated ones are clamped to it and
/// `take_due` skips them. 2× and 3× keep the uniform shift.
pub(crate) fn anchor_deadlines(waiting: &mut VecDeque<(Instant, Shown)>, start: Instant, shift: Duration) {
    let n = waiting.len() as u32;
    if n >= 3 {
        let last = waiting.back().unwrap().0;
        let first = (start + shift).min(last);
        let span = last.saturating_duration_since(first);
        for (i, (at, _)) in waiting.iter_mut().enumerate() {
            *at = first + span * (i as u32 + 1) / n;
        }
    } else {
        for (at, _) in waiting {
            *at += shift;
        }
    }
}

#[cfg(test)]
#[test]
fn four_x_anchor_preserves_the_title_deadline() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let times = |q: &VecDeque<(Instant, Shown)>| q.iter().map(|(at, _)| *at).collect::<Vec<_>>();
    let mut pending = VecDeque::from([
        (at(8), Shown::Generated(1)),
        (at(16), Shown::Generated(2)),
        (at(24), Shown::Kept),
    ]);
    anchor_deadlines(&mut pending, start, Duration::from_millis(6));
    assert_eq!(times(&pending), [at(12), at(18), at(24)]);

    // 5× and 6×: the title's own deadline stays, the generated ones are fitted before it.
    let mut five_x = VecDeque::from([
        (at(10), Shown::Generated(1)),
        (at(20), Shown::Generated(2)),
        (at(30), Shown::Generated(3)),
        (at(40), Shown::Kept),
    ]);
    anchor_deadlines(&mut five_x, start, Duration::from_millis(8));
    assert_eq!(times(&five_x), [at(16), at(24), at(32), at(40)]);
    let mut six_x = VecDeque::from([
        (at(8), Shown::Generated(1)),
        (at(16), Shown::Generated(2)),
        (at(24), Shown::Generated(3)),
        (at(32), Shown::Generated(4)),
        (at(40), Shown::Kept),
    ]);
    anchor_deadlines(&mut six_x, start, Duration::from_millis(5));
    assert_eq!(times(&six_x), [at(12), at(19), at(26), at(33), at(40)]);

    // 2× and 3× keep the uniform shift.
    let mut two_x = VecDeque::from([(at(16), Shown::Kept)]);
    anchor_deadlines(&mut two_x, start, Duration::from_millis(6));
    assert_eq!(times(&two_x), [at(22)]);
    let mut three_x = VecDeque::from([(at(10), Shown::Generated(1)), (at(20), Shown::Kept)]);
    anchor_deadlines(&mut three_x, start, Duration::from_millis(6));
    assert_eq!(times(&three_x), [at(16), at(26)]);

    // A first frame made after the title's deadline keeps the title at 24 ms;
    // the late generated frames are clamped to it and skipped.
    let mut late = VecDeque::from([
        (at(8), Shown::Generated(1)),
        (at(16), Shown::Generated(2)),
        (at(24), Shown::Kept),
    ]);
    anchor_deadlines(&mut late, start, Duration::from_millis(30));
    assert_eq!(times(&late), [at(24), at(24), at(24)]);
    assert!(take_due(&mut late, at(24)) == Some((Shown::Kept, 2)));
    assert!(late.is_empty());
}

#[cfg(test)]
#[test]
fn four_x_wake_past_the_cap_keeps_the_title_deadline() {
    // The pacer's own path at 4x: a 32 ms title interval, a fence wake at
    // 25 ms, the shift capped by `anchor_wait_cap` (7 ms).
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let most = anchor_wait_cap(Duration::from_millis(32), 3);
    assert_eq!(most, Duration::from_millis(7));
    let took = Duration::from_millis(25);
    let mut pending = VecDeque::from([
        (at(8), Shown::Generated(1)),
        (at(16), Shown::Generated(2)),
        (at(24), Shown::Kept),
    ]);
    anchor_deadlines(&mut pending, start, took.min(most));
    assert_eq!(pending.back().map(|&(at, _)| at), Some(at(24)));
    // A uniform shift would leave `Kept` due at 31 ms and show `Generated(2)` at 25.
    assert!(take_due(&mut pending, start + took) == Some((Shown::Kept, 2)));
    assert!(pending.is_empty());
}

#[cfg(test)]
#[test]
fn late_pacer_skips_only_superseded_generated_pictures() {
    let t = Instant::now();
    let at = |ms| t + Duration::from_millis(ms);
    let batch = || VecDeque::from([(at(8), Shown::Generated(1)), (at(16), Shown::Generated(2)), (at(24), Shown::Kept)]);
    let mut q = batch();
    assert!(take_due(&mut q, at(7)).is_none());
    for (ms, want) in [(8, Shown::Generated(1)), (16, Shown::Generated(2)), (24, Shown::Kept)] {
        assert!(take_due(&mut q, at(ms)) == Some((want, 0)));
    }
    let mut q = batch();
    assert!(take_due(&mut q, at(17)) == Some((Shown::Generated(2), 1)));
    assert!(take_due(&mut q, at(24)) == Some((Shown::Kept, 0)));
    let mut q = batch();
    assert!(take_due(&mut q, at(40)) == Some((Shown::Kept, 2)));
    assert!(q.is_empty());
}

/// Everything the presenting side has, under one lock: the thread that
/// presents the title's frames and [`pacer`] take turns.
pub(super) struct Presenting {
    pub(super) swap_chain: IDXGISwapChain3,
    /// The size and format of the swap chain's buffers.
    pub(super) window: ([u32; 2], DXGI_FORMAT),
    pub(super) fence: ID3D12Fence,
    /// The value last signalled behind a list of ours.
    pub(super) sent: u64,
    /// Auto-reset Win32 event signalled when `fence` reaches `sent`.
    event: HANDLE,
    /// A drain that did not see `sent` reached: that submission is only
    /// read again at later presents, with no other event registered and no
    /// other 2 s spent on it.
    deferred: Option<(u64, crate::completion::Drained)>,
    lists: Vec<OwnList>,
    pub(super) pictures: Option<Arc<Pictures>>,
    /// Window-sized premultiplied-alpha UI target registered with AMD's proxy
    /// swap chain (`PROXY_UI_REST` between uses) when separate UI planes are present.
    proxy_ui: Option<(ID3D12Resource, [u32; 2], i32)>,
    pub(super) feature: Option<Arc<Feature>>,
    /// What a feature that could not be made was asked for: not asked again.
    pub(super) refused: Option<Made>,
    /// Things lists of ours name, each until our fence passes its value.
    retiring: Vec<(u64, Box<dyn std::any::Any + Send>)>,
    /// The pictures still to show of the title's last frame, with their times.
    pub(super) waiting: VecDeque<(Instant, Shown)>,
    /// The title's last present, and the time between its presents.
    pub(super) last: Option<Instant>,
    /// When a generated picture was last successfully shown.
    #[cfg(feature = "diagnostics")]
    last_generated_shown: Option<Instant>,
    /// Whether the current gap in shown generated pictures has been logged.
    #[cfg(feature = "diagnostics")]
    generated_gap_reported: bool,
    /// Whether the current long-present interval has been logged.
    #[cfg(feature = "diagnostics")]
    long_interval_reported: bool,
    pub(super) interval: Duration,
    /// The last frame's camera, if the frame before this one was generated to.
    pub(super) earlier: Option<View>,
    /// The next evaluation starts anew: the frame before it was not given
    /// to the feature.
    pub(super) anew: bool,
    /// The time between the title's last two presents.
    pub(super) step: Duration,
    pub(super) failures: u32,
    /// The first generated picture of the title's last frame, until the card
    /// has made it: our fence's value behind it, the title's present, and
    /// when it was sent ([`super::pacing::Anchor`]).
    /// The pictures that wait are shown at their steps from when it is made
    /// ([`pacer`]), not from the present: it is shown the moment it is made,
    /// a generation's time after the present, and the title's own picture,
    /// ready long before its time, would otherwise follow it by that much
    /// less than a step (short and long steps in turn).
    pub(super) anchor: Option<super::pacing::Anchor>,
    /// Every picture [`Self::show`] presents, from the title's present (the first generated
    /// one, and the title's own when generation fails) and from [`pacer`] (the rest).
    pub(super) meter: ShownMeter,
    /// The midframe pacer at 2x on one graphics queue (`PALMLINE_FG_MIDFRAME`).
    pub(super) mid: Midframe,
    /// The picture the next [`Self::run`] puts into the window, set by [`Self::show`].
    showing: Option<Shown>,
}

// SAFETY: host objects that are free-threaded (a swap chain, a fence, lists
// used by whoever holds the lock), an event handle (usable from any thread),
// and plain values.
unsafe impl Send for Presenting {}

// SAFETY: two integers that name NGX objects, used under `crate::dlss::lock`.
unsafe impl Send for NgxFeature {}

// SAFETY: as above.
unsafe impl Sync for NgxFeature {}

pub(super) static PRESENTING: Mutex<Option<Presenting>> = Mutex::new(None);

/// Takes the owner out of `slot` for a drain (`wait`) run without the
/// slot's lock; the pacer finds the slot empty meanwhile. A drain that does
/// not reach the fence puts the whole owner back, so neither a new
/// presenting side nor a resize goes past its fence; `Err` then.
pub(super) fn take_drained<T>(
    slot: &Mutex<Option<T>>,
    wait: impl FnOnce(&mut T) -> crate::completion::Drained,
) -> Result<Option<T>, ()> {
    let Some(mut owner) = super::asking::held(slot).take() else { return Ok(None) };
    if wait(&mut owner) != crate::completion::Drained::Reached {
        *super::asking::held(slot) = Some(owner);
        return Err(());
    }
    Ok(Some(owner))
}

/// A drain of our lists up to `sent`: the fence's reading alone says they
/// ran (a wake may be left from an earlier registration), also at the
/// timeout. A drain that ended without it is kept in `deferred`, and the
/// same submission is then only read again, not waited for. `wait` sets up
/// the event and waits it for the milliseconds given; None where it could
/// not be set up.
fn wait_for_lists(
    sent: u64,
    deferred: &mut Option<(u64, crate::completion::Drained)>,
    mut completed: impl FnMut() -> u64,
    wait: impl FnOnce(u32) -> Option<windows::Win32::Foundation::WAIT_EVENT>,
) -> crate::completion::Drained {
    use crate::completion::{Drained, LOST, reached};
    use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    const LIMIT_MS: u32 = 2_000;
    let mut check = || {
        let done = completed();
        if done == LOST {
            Some(Drained::DeviceRemoved)
        } else {
            reached(done, sent).then_some(Drained::Reached)
        }
    };
    if let Some(outcome) = check() {
        *deferred = None;
        return outcome;
    }
    if let Some((target, outcome)) = *deferred
        && target == sent
    {
        return outcome;
    }
    let until = Instant::now() + Duration::from_millis(u64::from(LIMIT_MS));
    let result = wait(LIMIT_MS);
    let outcome = loop {
        if let Some(outcome) = check() {
            *deferred = None;
            return outcome;
        }
        match result {
            Some(status) if status == WAIT_OBJECT_0 && Instant::now() < until => {
                std::thread::sleep(Duration::from_micros(200));
            }
            Some(status) if status == WAIT_OBJECT_0 || status == WAIT_TIMEOUT => break Drained::TimedOut,
            _ => break Drained::Failed,
        }
    };
    *deferred = Some((sent, outcome));
    outcome
}

#[cfg(test)]
mod drain_tests {
    use super::{take_drained, wait_for_lists};
    use crate::completion::Drained;
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};

    #[test]
    fn only_a_real_fence_value_releases_the_presenter() {
        for (result, expected) in [(Some(WAIT_TIMEOUT), Drained::TimedOut), (Some(WAIT_FAILED), Drained::Failed), (None, Drained::Failed)] {
            let resource = Arc::new(());
            let live = Arc::downgrade(&resource);
            let slot = Mutex::new(Some((resource, None)));
            let drain = |done| {
                take_drained(&slot, |(_, deferred)| {
                    assert!(slot.try_lock().is_ok(), "wait outside the presenter lock");
                    wait_for_lists(7, deferred, || done, |_| panic!("do not set the same wait up again"))
                })
            };
            let first = take_drained(&slot, |(_, deferred)| {
                let outcome = wait_for_lists(7, deferred, || 5, |ms| {
                    assert_eq!(ms, 2_000);
                    result
                });
                assert_eq!(outcome, expected);
                outcome
            });
            assert!(first.is_err());
            assert!(drain(6).is_err());
            assert!(live.upgrade().is_some(), "still in flight after {expected:?}");
            drop(drain(7).expect("fence reached").expect("presenter kept"));
            assert!(live.upgrade().is_none(), "let go at completion");
        }
    }

    #[test]
    fn removed_device_never_retires_even_after_a_wake() {
        let slot = Mutex::new(Some(42));
        let result = take_drained(&slot, |_| {
            let mut reads = [4, u64::MAX].into_iter();
            let outcome = wait_for_lists(5, &mut None, || reads.next().unwrap(), |_| Some(WAIT_OBJECT_0));
            assert_eq!(outcome, Drained::DeviceRemoved);
            outcome
        });
        assert_eq!(result, Err(()));
        assert_eq!(*slot.lock().unwrap(), Some(42));
        assert_eq!(wait_for_lists(0, &mut None, || u64::MAX, |_| unreachable!()), Drained::DeviceRemoved);
        assert_eq!(wait_for_lists(5, &mut None, || 6, |_| unreachable!()), Drained::Reached);
    }

    #[test]
    fn completion_is_read_again_after_the_wait_and_before_a_retry() {
        for result in [WAIT_OBJECT_0, WAIT_TIMEOUT] {
            let mut reads = [2, 3].into_iter();
            let mut deferred = Some((2, Drained::TimedOut));
            assert_eq!(wait_for_lists(3, &mut deferred, || reads.next().unwrap(), |_| Some(result)), Drained::Reached);
            assert_eq!(deferred, None);
        }
    }
}

/// Told when [`Presenting::waiting`] gains a picture.
pub(super) static WAITING: Condvar = Condvar::new();

/// Auto-reset Win32 event handle stored as `usize`, signalled when a new present arrives
/// so [`pacer`] wakes immediately from fence-event waits too.
pub(super) fn pacer_wake_event() -> Option<HANDLE> {
    static WAKE: OnceLock<Option<usize>> = OnceLock::new();
    (*WAKE.get_or_init(|| {
        // SAFETY: plain auto-reset event creation.
        unsafe { CreateEventW(None, false, false, None) }
            .ok()
            .map(|h| h.0 as usize)
    }))
    .map(|raw| HANDLE(raw as *mut c_void))
}

pub(super) fn wake_pacer() {
    if let Some(wake) = pacer_wake_event() {
        // SAFETY: live Win32 event handle created by `pacer_wake_event`.
        unsafe {
            let _ = SetEvent(wake);
        }
    }
    WAITING.notify_one();
}

impl Drop for Presenting {
    fn drop(&mut self) {
        disarm();
        // Never a handle the fence may still signal: one a wait gave up on
        // is left open, so the fence never signals a closed (or reused)
        // handle value.
        if !self.event.is_invalid() && crate::completion::fence_reached(&self.fence, self.sent) {
            // SAFETY: `self.event` is owned by `Presenting` and unused after drop.
            unsafe {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

/// What frame generation's presenting side could not be made without, and
/// the error that said so.
#[derive(Debug, PartialEq)]
pub(super) enum NotMade<E> {
    /// The fence its pictures signal.
    Fence(E),
    /// The event a wait for its pictures sleeps on.
    Event(E),
}

impl<E: std::fmt::Display> std::fmt::Display for NotMade<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotMade::Fence(e) => write!(f, "no fence for its pictures: {e}"),
            NotMade::Event(e) => write!(f, "no event to wait for its pictures on: {e}"),
        }
    }
}

/// The fence, then the event (made only once there is a fence), or the
/// first of them that could not be made.
fn fence_and_event<F, V, E>(
    fence: Result<F, E>,
    event: impl FnOnce() -> Result<V, E>,
) -> Result<(F, V), NotMade<E>> {
    let fence = fence.map_err(NotMade::Fence)?;
    let event = event().map_err(NotMade::Event)?;
    Ok((fence, event))
}

/// A give-up names the object that could not be made, and the event is not
/// made without a fence.
#[cfg(test)]
#[test]
fn the_presenting_side_names_what_it_could_not_make() {
    let not_asked = || -> Result<(), u32> { panic!("the event is made without a fence") };
    assert_eq!(
        fence_and_event(Err::<(), u32>(1), not_asked),
        Err(NotMade::Fence(1))
    );
    assert_eq!(
        fence_and_event(Ok::<_, u32>('f'), || Err::<(), _>(2)),
        Err(NotMade::Event(2))
    );
    assert_eq!(
        fence_and_event(Ok::<_, u32>('f'), || Ok::<_, u32>('e')),
        Ok(('f', 'e'))
    );
}

impl Presenting {
    /// The presenting side, or what it could not be made without.
    pub(crate) fn new(
        host: &Host,
        swap_chain: &IDXGISwapChain3,
        window: ([u32; 2], DXGI_FORMAT),
    ) -> Result<Presenting, NotMade<windows::core::Error>> {
        let (fence, event) = fence_and_event(
            // SAFETY: plain object creation.
            unsafe {
                host.device
                    .CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE)
            },
            // SAFETY: plain auto-reset event creation.
            || unsafe { CreateEventW(None, false, false, None) },
        )?;
        Ok(Presenting {
            swap_chain: swap_chain.clone(),
            window,
            fence,
            sent: 0,
            event,
            deferred: None,
            lists: Vec::new(),
            pictures: None,
            proxy_ui: None,
            feature: None,
            refused: None,
            retiring: Vec::new(),
            waiting: VecDeque::new(),
            last: None,
            #[cfg(feature = "diagnostics")]
            last_generated_shown: None,
            #[cfg(feature = "diagnostics")]
            generated_gap_reported: false,
            #[cfg(feature = "diagnostics")]
            long_interval_reported: false,
            interval: Duration::from_micros(33_333),
            earlier: None,
            anew: true,
            step: Duration::from_micros(33_333),
            failures: 0,
            anchor: None,
            meter: ShownMeter::new(),
            showing: None,
            mid: Midframe::new(),
        })
    }

    /// With the card's time summed (`crate::cardzones::times`): every list
    /// of ours that has run lands its marks, in the order the lists ran.
    /// (A list landed already lands nothing.)
    pub(super) fn land(&mut self) {
        if !crate::cardzones::times() {
            return;
        }
        // (A removed device's fence lands nothing.)
        let finished = crate::completion::fence_progress(&self.fence);
        for place in ran_in_order(self.lists.iter().map(|l| l.sent), finished) {
            let own = &mut self.lists[place];
            let end = own.zones.landed();
            if let (Some(end), Some(shown)) = (end, own.shown.take()) {
                self.meter.on_card(shown, end);
            }
        }
    }

    /// Records with `record` into a list of ours whose last run has
    /// finished (a new one if none has), runs it on the graphics queue and
    /// signals our fence behind it. False if there was no list or it did
    /// not run. The card's time in the list goes under `name` up to where
    /// `record` marks another (`crate::cardzones::OwnerLanded::mark`).
    pub(super) fn run(
        &mut self,
        host: &Host,
        name: &'static str,
        record: impl FnOnce(&ID3D12GraphicsCommandList, &crate::cardzones::OwnerLanded),
    ) -> bool {
        let finished = crate::completion::read(&self.fence);
        // A removed device: no list of ours counts as run, nothing is reused.
        if finished == crate::completion::LOST {
            return false;
        }
        self.retiring.retain(|(value, _)| *value > finished);
        // (Behind the fence's reading: the list taken below has landed.)
        self.land();
        let index = match self.lists.iter().position(|l| l.sent <= finished) {
            Some(i) => i,
            None => {
                // SAFETY: plain object creation.
                let made = unsafe {
                    (|| -> windows::core::Result<OwnList> {
                        let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                        let list: ID3D12GraphicsCommandList =
                            host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                        list.Close()?;
                        Ok(OwnList {
                            allocator,
                            list,
                            sent: 0,
                            zones: Default::default(),
                            shown: None,
                        })
                    })()
                };
                match made {
                    Ok(list) => {
                        self.lists.push(list);
                        self.lists.len() - 1
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "frame generation: no host list");
                        return false;
                    }
                }
            }
        };
        let own = &mut self.lists[index];
        own.shown = self.showing.take();
        // SAFETY: the list's last run has finished; `record` records into
        // an open list; the list is closed before it runs.
        let ran = unsafe {
            (|| -> windows::core::Result<()> {
                own.allocator.Reset()?;
                own.list.Reset(&own.allocator, None)?;
                own.zones.begin(&own.list, name);
                record(&own.list, &own.zones);
                own.zones.close(host, &own.list);
                own.list.Close()?;
                host.run_own(&own.list, &self.fence, self.sent + 1)
            })()
        };
        match ran {
            Ok(()) => {
                self.sent += 1;
                own.sent = self.sent;
                true
            }
            Err(e) => {
                own.zones.not_sent();
                tracing::warn!(error = %e, "frame generation: a list of ours did not run");
                false
            }
        }
    }

    /// Keeps `thing` until the list of ours run last has finished.
    pub(super) fn retire(&mut self, thing: Box<dyn std::any::Any + Send>) {
        self.retiring.push((self.sent, thing));
    }

    /// Shows one of our pictures: put into the swap chain's buffer on a
    /// list of ours, with the planes over it, then presented. Returns `true`
    /// when `Present()` ran.
    pub(crate) fn show(&mut self, host: &Host, shown: Shown) -> bool {
        let generated = matches!(&shown, Shown::Generated(_));
        let Some(pictures) = self.pictures.clone() else {
            return false;
        };
        let source = match shown {
            Shown::Kept => &pictures.kept,
            Shown::Generated(i) => &pictures.generated[i],
        };
        // SAFETY: our swap chain.
        let back = unsafe {
            let index = self.swap_chain.GetCurrentBackBufferIndex();
            self.swap_chain.GetBuffer::<ID3D12Resource>(index)
        };
        let Ok(back) = back else { return false };
        let (size, format) = self.window;
        // Copied where it has the window's size, drawn stretched where not.
        let whole = [pictures.made_for.0, pictures.made_for.1] == size
            && !crate::planes::exposure_active()
            && crate::planes::aspect_viewport(size).is_none();
        // The layer's panel over the picture, if one shows: its buffer.
        let mut panel = None;
        self.showing = Some(shown);
        let ran = self.run(host, CARD_SHOWN, |list, _| {
            let mut state = D3D12_RESOURCE_STATE_PRESENT;
            let to = |state: &mut D3D12_RESOURCE_STATES, next: D3D12_RESOURCE_STATES| {
                if *state != next {
                    // SAFETY: an open list of ours and the swap chain's
                    // current buffer, in the state the list left it in.
                    unsafe { list.ResourceBarrier(&[transition(&back, *state, next)]) };
                    *state = next;
                }
            };
            // SAFETY: an open list of ours, the swap chain's current buffer
            // and textures of ours in their states of rest.
            unsafe {
                if whole {
                    to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
                    list.CopyResource(&back, source);
                }
                if !whole || !pictures.over.is_empty() {
                    to(&mut state, D3D12_RESOURCE_STATE_RENDER_TARGET);
                    if !whole {
                        crate::planes::record(host, list, &back, size, format, source, DXGI_FORMAT(pictures.made_for.2), false);
                    }
                    for (plane, viewed) in &pictures.over {
                        crate::planes::record(host, list, &back, size, format, plane, *viewed, true);
                    }
                }
                if crate::overlay::shown() {
                    to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
                    panel = crate::overlay::record(host, list, &back, format, size[0], size[1]);
                }
                to(&mut state, D3D12_RESOURCE_STATE_PRESENT);
            }
        });
        if let Some(panel) = panel {
            // Until that list has run (or at once, if it did not).
            self.retire(Box::new(panel));
        }
        if ran {
            self.present(host, generated);
            // The first generated picture is counted when the card has made it
            // (`ShownMeter::anchored`), where the pacer waits for that.
            if !(shown == Shown::Generated(0) && pace_from_made()) {
                self.meter.shown(shown, 0, Instant::now());
            }
        }
        ran
    }

    fn proxy_ui_for(&mut self, size: [u32; 2], format: DXGI_FORMAT) -> Option<ID3D12Resource> {
        if let Some((tex, s, f)) = self.proxy_ui.as_ref() && *s == size && *f == format.0 {
            return Some(tex.clone());
        }
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: u64::from(size[0]), Height: size[1],
            DepthOrArraySize: 1, MipLevels: 1, Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..Default::default()
        };
        let tex = texture(&desc, PROXY_UI_REST)?;
        if let Some((old, _, _)) = self.proxy_ui.replace((tex.clone(), size, format.0)) {
            self.retire(Box::new(old));
        }
        Some(tex)
    }

    /// Presents `Shown::Kept` through AMD's proxy swap chain, compositing separate
    /// overlay planes (+ F9/F10 overlay) via `RegisterUiResource` when enabled.
    ///
    /// Returns [`ProxyShow::Failed`] without calling `Present()` whenever no
    /// presentation ran (`pictures` missing, `GetBuffer` failure, command-list
    /// `run` failure, blended `show()` failure) or when recording an overlay
    /// plane into `ui_tex` fails, so the caller disables the proxy and lets the
    /// host's manual composition path present the complete frame.
    pub(crate) fn show_proxy(&mut self, host: &Host, proxy: &mut crate::fsrfg::Proxy) -> ProxyShow {
        let Some(pictures) = self.pictures.clone() else { return ProxyShow::Failed };
        let (size, format) = self.window;
        let whole = [pictures.made_for.0, pictures.made_for.1] == size
            && !crate::planes::exposure_active()
            && crate::planes::aspect_viewport(size).is_none();
        // Sampled once, so that `register_separate_ui` and `run_separate` agree for this frame.
        let overlay_shown = crate::overlay::shown();
        struct LiveProxyShow<'a> {
            presenting: &'a mut Presenting,
            host: &'a Host,
            proxy: &'a mut crate::fsrfg::Proxy,
            pictures: Arc<Pictures>,
            size: [u32; 2],
            format: DXGI_FORMAT,
            whole: bool,
            overlay_shown: bool,
            ui_tex: Option<ID3D12Resource>,
        }
        impl ProxyShowOps for LiveProxyShow<'_> {
            type BackBuffer = ID3D12Resource;

            fn has_pictures(&self) -> bool {
                true
            }

            fn register_separate_ui(&mut self) -> bool {
                let ui_tex = use_separate_proxy_ui(
                    !self.pictures.over.is_empty(),
                    self.overlay_shown,
                    crate::fsrfg::proxy_ui_enabled(),
                    self.whole,
                )
                .then(|| self.presenting.proxy_ui_for(self.size, self.format))
                    .flatten()
                    .filter(|t| self.proxy.register_ui(Some(t)));
                self.ui_tex = ui_tex;
                self.ui_tex.is_some()
            }

            fn clear_ui(&mut self) {
                self.proxy.register_ui(None);
            }

            fn show_blended(&mut self) -> bool {
                self.presenting.show(self.host, Shown::Kept)
            }

            fn get_buffer(&mut self) -> Option<ID3D12Resource> {
                // SAFETY: our proxy swap chain (`GetBuffer` initializes replacement back buffers).
                unsafe {
                    let idx = self.presenting.swap_chain.GetCurrentBackBufferIndex();
                    self.presenting.swap_chain.GetBuffer::<ID3D12Resource>(idx).ok()
                }
            }

            fn run_separate(&mut self, back: ID3D12Resource) -> Option<bool> {
                let ui_tex = self.ui_tex.as_ref()?.clone();
                let (size, format) = (self.size, self.format);
                let overlay_shown = self.overlay_shown;
                let (mut panel, mut drew_ui) = (None, true);
                let host = self.host;
                let pictures = &self.pictures;
                let ran = self.presenting.run(host, CARD_SHOWN, |list, _| unsafe {
                    // SAFETY: open host list, live textures in their documented resting states.
                    list.ResourceBarrier(&[
                        transition(&back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST),
                        transition(&ui_tex, PROXY_UI_REST, D3D12_RESOURCE_STATE_RENDER_TARGET),
                    ]);
                    list.CopyResource(&back, &pictures.kept);
                    list.ResourceBarrier(&[transition(
                        &back,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PRESENT,
                    )]);
                    if pictures.over.is_empty() {
                        // No title plane overwrites the reused target this frame (the overlay
                        // alone): cleared to transparent, so no earlier frame's HUD stays.
                        let rtv = host.rtv(0, Some(&ui_tex), None);
                        list.ClearRenderTargetView(rtv, &[0.0; 4], None);
                    }
                    for (i, (plane, viewed)) in pictures.over.iter().enumerate() {
                        if !crate::planes::record(host, list, &ui_tex, size, format, plane, *viewed, i > 0) {
                            drew_ui = false;
                            break;
                        }
                    }
                    let mut ui_state = D3D12_RESOURCE_STATE_RENDER_TARGET;
                    if drew_ui && overlay_shown {
                        list.ResourceBarrier(&[transition(&ui_tex, ui_state, D3D12_RESOURCE_STATE_COPY_DEST)]);
                        ui_state = D3D12_RESOURCE_STATE_COPY_DEST;
                        panel = crate::overlay::record(host, list, &ui_tex, format, size[0], size[1]);
                    }
                    list.ResourceBarrier(&[transition(&ui_tex, ui_state, PROXY_UI_REST)]);
                });
                if let Some(panel) = panel {
                    self.presenting.retire(Box::new(panel));
                }
                ran.then_some(drew_ui)
            }

            fn present(&mut self) {
                self.presenting.present(self.host, false);
            }
        }
        drive_proxy_show(&mut LiveProxyShow {
            presenting: self,
            host,
            proxy,
            pictures,
            size,
            format,
            whole,
            overlay_shown,
            ui_tex: None,
        })
    }

    fn present(
        &mut self,
        host: &Host,
        #[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))] generated: bool,
    ) {
        let _zone = palmline_tracy::zone!("frame generation: swap chain Present");
        // Serialize Present against concurrent GRAPHICS queue submissions
        // (`Host::graphics_queue_lock`) to avoid driver-internal queue races
        // (`nvwgf2umx.dll` crash #4785 / #2568).
        if crate::host::presented(host.present_swap_chain(&self.swap_chain)) {
            PRESENTED.fetch_add(1, Relaxed);
            #[cfg(feature = "diagnostics")]
            if generated {
                self.last_generated_shown = Some(Instant::now());
                self.generated_gap_reported = false;
            }
        }
    }

    /// Stops waiting for the first generated picture to be made, if the pacer
    /// still does ([`Self::anchor`]): that picture was presented with the
    /// title's and is counted as shown now ([`ShownMeter`]; [`Self::show`]
    /// leaves it to the anchor). The anchor is `Some` exactly while that
    /// picture is not counted yet; the pacer, which saw the wait end, counts
    /// it itself ([`ShownMeter::anchored`]).
    pub(crate) fn let_go_of_anchor(&mut self) {
        let_go_of(&mut self.anchor, &mut self.meter, Instant::now());
    }

    /// The title's next frame is here: of what still waits, the generated
    /// pictures are let go and the title's own picture is shown now.
    pub(super) fn catch_up(&mut self, host: &Host) {
        disarm();
        self.anchor = None;
        let waiting = std::mem::take(&mut self.waiting);
        for (_, shown) in waiting {
            match shown {
                Shown::Generated(_) => {
                    DROPPED.fetch_add(1, Relaxed);
                }
                Shown::Kept => {
                    LATE.fetch_add(1, Relaxed);
                    self.show(host, Shown::Kept);
                }
            }
        }
    }

    /// Waits, at most 2 s, until every list of ours has run; only a fence
    /// read at `sent` lets what they name go ([`wait_for_lists`]).
    pub(super) fn wait(&mut self) -> crate::completion::Drained {
        let outcome = wait_for_lists(
            self.sent,
            &mut self.deferred,
            || crate::completion::read(&self.fence),
            |ms| {
                if self.event.is_invalid() {
                    return None;
                }
                // SAFETY: our fence and live auto-reset event, which stays
                // with the fence if the registration outlives this bounded
                // wait. The event may still be set by a completion an earlier
                // wait gave up on: cleared first, and the fence read again
                // after the wait, so a stale signal never ends it early.
                unsafe {
                    ResetEvent(self.event).ok()?;
                    self.fence.SetEventOnCompletion(self.sent, self.event).ok()?;
                    Some(WaitForSingleObject(self.event, ms))
                }
            },
        );
        if outcome != crate::completion::Drained::Reached {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                tracing::warn!(
                    ?outcome,
                    target = self.sent,
                    "frame generation: the card did not finish our lists within 2 s; what they name is kept and \
                     the change is tried again at a later present (said once)"
                );
            });
        }
        outcome
    }

    /// Our pictures for a frame of this size and format, with `count`
    /// generated ones, and our copies for the planes `over` it.
    pub(super) fn pictures_for(&mut self, size: [u32; 2], format: DXGI_FORMAT, count: usize, over: &[Over]) -> Option<Arc<Pictures>> {
        let key = (size[0], size[1], format.0);
        let (over_descs, over_for): (Vec<_>, Vec<_>) = over.iter().map(|plane| describe(&plane.0.texture)).unzip();
        if let Some(p) =
            self.pictures.as_ref().filter(|p| p.made_for == key && p.generated.len() == count && p.over_for == over_for)
        {
            return Some(p.clone());
        }
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let kept = texture(&desc, PICTURE_REST)?;
        let generated = (0..count).map(|_| texture(&desc, PICTURE_REST)).collect::<Option<Vec<_>>>()?;
        // As the title's, less what only its own use needs: a copy is
        // written by copies and read by the draw.
        let over = over_descs
            .into_iter()
            .zip(over)
            .map(|(mut desc, plane)| {
                desc.Alignment = 0;
                desc.Flags = D3D12_RESOURCE_FLAG_NONE;
                Some((texture(&desc, OVER_REST)?, plane.1))
            })
            .collect::<Option<Vec<_>>>()?;
        let made = Arc::new(Pictures { kept, generated, over, made_for: key, over_for });
        if let Some(old) = self.pictures.replace(made.clone()) {
            self.retire(Box::new(old));
        }
        Some(made)
    }
}

/// Outcome of [`Presenting::show_proxy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProxyShow {
    /// Proxy `Present()` ran; `ui_separate` tells whether separate overlay
    /// planes were composited via `RegisterUiResource` (`true`) or blended
    /// onto the back buffer (`false`).
    Presented { ui_separate: bool },
    /// No `Present()` ran (missing `pictures`, `GetBuffer` failure, command
    /// list `run` failure, blended `show()` failure, or failed overlay plane
    /// recording); caller must disable the proxy and fall back to manual
    /// presentation so the title frame and overlays are not dropped.
    Failed,
}

trait ProxyShowOps {
    type BackBuffer;
    fn has_pictures(&self) -> bool;
    fn register_separate_ui(&mut self) -> bool;
    fn clear_ui(&mut self);
    fn show_blended(&mut self) -> bool;
    fn get_buffer(&mut self) -> Option<Self::BackBuffer>;
    /// Records and submits the copy + separate UI passes. Returns `None` if the
    /// command list did not run, `Some(false)` if an overlay plane failed to
    /// record, or `Some(true)` if all overlay planes recorded cleanly.
    fn run_separate(&mut self, back: Self::BackBuffer) -> Option<bool>;
    fn present(&mut self);
}

/// Whether AMD's separate proxy UI surface (`RegisterUiResource`) is used this frame: the
/// scene copied whole to the swap chain (`whole`), `PALMLINE_FSR_PROXY_UI` on, and the title's
/// HUD planes (`has_over_planes`) or the layer's own overlay (`overlay_shown`) to show on it.
/// Without the overlay here, a frame with no HUD planes (a menu of ours over the plain
/// picture) left the overlay out of the proxy's frame.
fn use_separate_proxy_ui(has_over_planes: bool, overlay_shown: bool, proxy_ui_enabled: bool, whole: bool) -> bool {
    (has_over_planes || overlay_shown) && proxy_ui_enabled && whole
}

fn drive_proxy_show<O: ProxyShowOps>(ops: &mut O) -> ProxyShow {
    if !ops.has_pictures() {
        return ProxyShow::Failed;
    }
    if !ops.register_separate_ui() {
        ops.clear_ui();
        return if ops.show_blended() {
            ProxyShow::Presented { ui_separate: false }
        } else {
            ProxyShow::Failed
        };
    }
    let Some(back) = ops.get_buffer() else {
        ops.clear_ui();
        return ProxyShow::Failed;
    };
    match ops.run_separate(back) {
        Some(true) => {
            ops.present();
            ProxyShow::Presented { ui_separate: true }
        }
        Some(false) | None => {
            // Pre-present `run` failure or failed overlay plane recording:
            // never call `present()` with a UI-less frame; unregister UI and
            // let the caller disable the proxy and fall back to manual
            // composition.
            ops.clear_ui();
            ProxyShow::Failed
        }
    }
}

/// Applies the caller's post-[`Presenting::show_proxy`] contract: returns
/// `true` only when the proxy presented the frame, or runs `on_failed` and
/// returns `false` so the host presents manually.
pub(crate) fn finish_proxy_show<S>(
    outcome: ProxyShow,
    state: &mut S,
    on_presented: impl FnOnce(&mut S, bool),
    on_failed: impl FnOnce(&mut S),
) -> bool {
    match outcome {
        ProxyShow::Presented { ui_separate } => {
            on_presented(state, ui_separate);
            true
        }
        ProxyShow::Failed => {
            on_failed(state);
            false
        }
    }
}


#[cfg(test)]
mod card_time_tests {
    use super::{CARD_KEPT, CARD_SHOWN, Generator, ran_in_order};

    /// The card's time is summed by a mark's name: two kinds of work under
    /// one name are one row, and a name changed changes the rows a report
    /// is read by.
    #[test]
    fn each_generator_and_each_list_of_ours_has_a_card_name_of_its_own() {
        let mut names: Vec<&str> = Generator::ALL.iter().map(|g| g.card_name()).collect();
        names.extend([CARD_KEPT, CARD_SHOWN]);
        let wanted = [
            "layer: DLSS frame generation",
            "layer: FSR frame generation",
            "layer: MVFG frame generation",
            "layer: DittoSR frame generation",
            "layer: frame generation's copies of the title's picture",
            "layer: frame generation's pictures into the window",
        ];
        assert_eq!(names, wanted);
    }

    /// The profiler's row takes zones in the order the card ran them.
    #[test]
    fn lists_that_have_run_land_in_the_order_they_ran() {
        // By place: run fifth, never run, run third, still to run, run fourth.
        let sent = [5, 0, 3, 7, 4];
        assert_eq!(ran_in_order(sent.into_iter(), 6), [2, 4, 0]);
        assert_eq!(ran_in_order(sent.into_iter(), 7), [2, 4, 0, 3]);
        assert_eq!(ran_in_order(sent.into_iter(), 2), [0usize; 0]);
    }
}

#[cfg(test)]
#[test]
fn the_separate_proxy_ui_is_used_for_hud_planes_or_the_overlay() {
    for (planes, overlay, used) in [(false, false, false), (false, true, true), (true, false, true), (true, true, true)] {
        assert_eq!(use_separate_proxy_ui(planes, overlay, true, true), used, "planes {planes}, overlay {overlay}");
        assert!(!use_separate_proxy_ui(planes, overlay, false, true), "proxy UI off");
        assert!(!use_separate_proxy_ui(planes, overlay, true, false), "not whole");
    }
}

#[cfg(test)]
mod proxy_show_tests {
    use super::{ProxyShow, ProxyShowOps, drive_proxy_show, finish_proxy_show};

    struct FakeOps {
        has_pictures: bool,
        separate_ui_ok: bool,
        blended_ok: bool,
        back_buffer_ok: bool,
        run_result: Option<bool>,
        ui_cleared: usize,
        blended_called: usize,
        presented: usize,
    }

    impl FakeOps {
        fn new() -> Self {
            Self {
                has_pictures: true,
                separate_ui_ok: true,
                blended_ok: true,
                back_buffer_ok: true,
                run_result: Some(true),
                ui_cleared: 0,
                blended_called: 0,
                presented: 0,
            }
        }
    }

    impl ProxyShowOps for FakeOps {
        type BackBuffer = ();
        fn has_pictures(&self) -> bool { self.has_pictures }
        fn register_separate_ui(&mut self) -> bool { self.separate_ui_ok }
        fn clear_ui(&mut self) { self.ui_cleared += 1; }
        fn show_blended(&mut self) -> bool {
            self.blended_called += 1;
            self.blended_ok
        }
        fn get_buffer(&mut self) -> Option<()> { self.back_buffer_ok.then_some(()) }
        fn run_separate(&mut self, (): ()) -> Option<bool> { self.run_result }
        fn present(&mut self) { self.presented += 1; }
    }

    fn run_with_caller(ops: &mut FakeOps) -> (ProxyShow, bool, Option<bool>, bool) {
        let outcome = drive_proxy_show(ops);
        let mut state: (Option<bool>, bool) = (None, false);
        let handled = finish_proxy_show(
            outcome,
            &mut state,
            |s, ui_sep| s.0 = Some(ui_sep),
            |s| s.1 = true,
        );
        (outcome, handled, state.0, state.1)
    }

    #[test]
    fn separate_ui_success_presents_and_reports_ui_separate_true() {
        let mut ops = FakeOps::new();
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut ops);
        assert_eq!(outcome, ProxyShow::Presented { ui_separate: true });
        assert!(handled);
        assert_eq!(ui_sep, Some(true));
        assert!(!fell_back);
        assert_eq!((ops.presented, ops.ui_cleared, ops.blended_called), (1, 0, 0));
    }

    #[test]
    fn missing_pictures_fails_and_falls_back() {
        let mut ops = FakeOps::new();
        ops.has_pictures = false;
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut ops);
        assert_eq!(outcome, ProxyShow::Failed);
        assert!(!handled);
        assert_eq!(ui_sep, None);
        assert!(fell_back);
        assert_eq!(ops.presented, 0);
    }

    #[test]
    fn blended_fallback_distinguishes_presented_from_failed() {
        let mut ok_ops = FakeOps::new();
        ok_ops.separate_ui_ok = false;
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut ok_ops);
        assert_eq!(outcome, ProxyShow::Presented { ui_separate: false });
        assert!(handled);
        assert_eq!(ui_sep, Some(false));
        assert!(!fell_back);
        assert_eq!((ok_ops.ui_cleared, ok_ops.blended_called), (1, 1));

        let mut fail_ops = FakeOps::new();
        fail_ops.separate_ui_ok = false;
        fail_ops.blended_ok = false;
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut fail_ops);
        assert_eq!(outcome, ProxyShow::Failed);
        assert!(!handled);
        assert_eq!(ui_sep, None);
        assert!(fell_back);
        assert_eq!((fail_ops.ui_cleared, fail_ops.blended_called), (1, 1));
    }

    #[test]
    fn get_buffer_failure_clears_ui_skips_present_and_falls_back() {
        let mut ops = FakeOps::new();
        ops.back_buffer_ok = false;
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut ops);
        assert_eq!(outcome, ProxyShow::Failed);
        assert!(!handled);
        assert_eq!(ui_sep, None);
        assert!(fell_back);
        assert_eq!((ops.ui_cleared, ops.presented, ops.blended_called), (1, 0, 0));
    }

    #[test]
    fn run_failure_clears_ui_skips_present_and_falls_back() {
        let mut ops = FakeOps::new();
        ops.run_result = None;
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut ops);
        assert_eq!(outcome, ProxyShow::Failed);
        assert!(!handled);
        assert_eq!(ui_sep, None);
        assert!(fell_back);
        assert_eq!((ops.ui_cleared, ops.presented, ops.blended_called), (1, 0, 0));
    }

    #[test]
    fn failed_overlay_plane_does_not_present_ui_less_frame_and_falls_back() {
        let mut ops = FakeOps::new();
        ops.run_result = Some(false);
        let (outcome, handled, ui_sep, fell_back) = run_with_caller(&mut ops);
        assert_eq!(outcome, ProxyShow::Failed);
        assert!(!handled);
        assert_eq!(ui_sep, None);
        assert!(fell_back);
        assert_eq!((ops.ui_cleared, ops.presented, ops.blended_called), (1, 0, 0));
    }
}
