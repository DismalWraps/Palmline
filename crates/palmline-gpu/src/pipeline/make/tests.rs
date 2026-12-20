use super::*;
use crate::pipeline::make::creation::FrameSpent;
use crate::pipeline::make::residency::cached;
use crate::pipeline::make::residency::commit_sample_wanted;
use crate::pipeline::make::residency::drawn_commit_paused;
use crate::pipeline::make::residency::update_drawn_commit_guard_state;
use crate::pipeline::make::residency::retain_built_graphics;
use crate::pipeline::make::waits::DONE;
use crate::pipeline::make::waits::InPlaySplit;
use crate::pipeline::make::waits::parse_quad_variant_wait;
use crate::pipeline::make::waits::prefetch_with;
use crate::pipeline::make::waits::record_budget_miss;
use crate::pipeline::make::waits::run_budgeted_wait;
use crate::pipeline::make::claims::{claim_in, claim_unbounded_in};
use crate::pipeline::make::workers::asked_workers;
use crate::pipeline::make::workers::{Claimed, Lane, PermitLimits, next_in, parse_title_compile_limit};
use std::sync::Condvar;
use crate::pipeline::make::workers::resolve_asked_workers;
use crate::pipeline::make::world_load::take_world_load_place;
use crate::pipeline::make::world_load::world_load_cap;

    /// A cached description gives `key_of_described`'s key at every length
    /// of names and text around the chunk and subtree boundaries, and again
    /// when its kept subtree values are reused.
    #[test]
    pub(super) fn a_cached_description_keys_as_the_plain_hash_does() {
        let hash = "0123456789abcdef";
        let long = "s".repeat(1100);
        let name_sets: [&[(&str, &str)]; 6] = [
            &[],
            &[("compute", hash)],
            &[("vertex", hash), ("pixel", hash)],
            &[("mesh", hash), ("amplification", hash), ("pixel", hash)],
            // Names that end exactly at, and past, the first chunk.
            &[(&long[..1008], hash)],
            &[(&long, hash)],
        ];
        let lengths = [0, 1, 950, 981, 982, 1001, 1023, 1024, 1025, 2000, 2047, 2048, 2049, 3071, 3072, 4095, 4096, 4097, 5000, 8192, 9001];
        for len in lengths {
            let text: String = (0..len).map(|i| char::from(b'!' + (i * 7 % 90) as u8)).collect();
            let described = Described::new(text.clone());
            // Twice over the sets: the second pass reads the kept values.
            for names in name_sets.iter().chain(&name_sets) {
                let plain = key_of_described(names.iter().copied(), &text);
                assert_eq!(described.key(names.iter().copied()), plain, "text of {len} bytes after {names:?}");
            }
        }
    }

    #[test]
    pub(super) fn different_hashes_of_the_same_length_share_only_the_right_subtrees() {
        let text = "s".repeat(4097);
        let described = Described::new(text.clone());
        let first = [("compute", "0123456789abcdef")];
        let second = [("compute", "fedcba9876543210")];

        let first_plain = key_of_described(first.iter().copied(), &text);
        let second_plain = key_of_described(second.iter().copied(), &text);
        assert_ne!(first_plain, second_plain);

        assert_eq!(described.key(first.iter().copied()), first_plain);
        assert_eq!(described.key(second.iter().copied()), second_plain);
        assert_eq!(described.key(first.iter().copied()), first_plain);
    }

    #[test]
    pub(super) fn a_paused_guard_is_sampled_with_every_retention_setting_off() {
        assert!(commit_sample_wanted(false, false, true));
        assert!(!commit_sample_wanted(false, false, false));
        assert!(commit_sample_wanted(true, false, false));
        assert!(commit_sample_wanted(false, true, false));
    }

    #[test]
    pub(super) fn the_page_file_query_runs_once_per_interval_however_often_it_is_asked() {
        let cell = Mutex::new(None);
        let reads = std::cell::Cell::new(0u32);
        let read = || {
            reads.set(reads.get() + 1);
            u64::from(reads.get()) << 30
        };
        let start = Instant::now();
        let every = Duration::from_secs(30);
        // 1,000 stride checks inside one interval: one query.
        for k in 0..1000u64 {
            assert_eq!(
                cached(&cell, start + Duration::from_millis(k * 20), every, read),
                1 << 30
            );
        }
        assert_eq!(reads.get(), 1);
        // Due again at the interval: read once more, then kept.
        assert_eq!(cached(&cell, start + every, every, read), 2 << 30);
        assert_eq!(
            cached(&cell, start + every + Duration::from_secs(1), every, read),
            2 << 30
        );
        assert_eq!(reads.get(), 2);
    }

#[test]
fn rx9000_by_device_id() {
    assert!(amd_rx9000(0x7550)); // RX 9070 XT, 9070 (Navi 48)
    assert!(amd_rx9000(0x7590)); // RX 9060 XT (Navi 44)
    assert!(!amd_rx9000(0x744c)); // RX 7900 XTX (Navi 31)
    assert!(!amd_rx9000(0x747e)); // RX 7800 XT (Navi 32)
    assert!(!amd_rx9000(0x73df)); // RX 6700 XT (Navi 22)
    assert!(!amd_rx9000(0x73bf)); // RX 6800 XT (Navi 21)
}

/// iceboerg00/larp-amd a8ec6b5.
#[test]
fn amd_leave_out_defaults_and_switch() {
    let rx9000 = |v: Option<&str>| amd_leave_out_list(v, true);
    let other = |v: Option<&str>| amd_leave_out_list(v, false);
    // Unset or default: the RX 9000 program on an RX 9000 card, none elsewhere.
    assert_eq!(rx9000(None), vec![AMD_MESH_RX9000]);
    assert_eq!(rx9000(Some("")), vec![AMD_MESH_RX9000]);
    assert_eq!(rx9000(Some("default")), vec![AMD_MESH_RX9000]);
    assert!(other(None).is_empty());
    assert!(other(Some("default")).is_empty());
    // off draws it.
    assert!(rx9000(Some("off")).is_empty());
    assert!(rx9000(Some(" 0 ")).is_empty());
    assert!(rx9000(Some("None")).is_empty());
    // on: the program on any AMD card (an RX 7000 tester).
    assert_eq!(other(Some("on")), vec![AMD_MESH_RX9000]);
    assert_eq!(other(Some("1")), vec![AMD_MESH_RX9000]);
    // The second program only when named, added to the default or alone.
    assert_eq!(rx9000(Some("default,4cc64e0e379e2541")), vec![AMD_MESH_RX9000, AMD_MESH_ASKED]);
    assert_eq!(other(Some("default,4CC64E0E379E2541")), vec![AMD_MESH_ASKED]);
    assert_eq!(rx9000(Some("4cc64e0e379e2541")), vec![AMD_MESH_ASKED]);
    assert_eq!(other(Some("on,4cc64e0e379e2541")), vec![AMD_MESH_RX9000, AMD_MESH_ASKED]);
    // Duplicates once; words and short hashes not understood are passed over.
    assert_eq!(rx9000(Some("default,on,06a8af4c912176a2,xyz,1234")), vec![AMD_MESH_RX9000]);
}

    #[test]
    fn a_full_world_load_stops_reading_the_commit() {
        assert!(world_load_reads_commit(0, 1024));
        assert!(world_load_reads_commit(64, 1024));
        assert!(!world_load_reads_commit(65, 1024));
        assert!(!world_load_reads_commit(1024, 1024));
        assert!(!world_load_reads_commit(256, 256));
        assert!(world_load_reads_commit(192, 256));
    }

    #[test]
    fn the_world_load_marks_at_most_its_cap_and_none_when_commit_is_low() {
        for cap in [256, 512, 1024] {
            let last = u64::try_from(cap).unwrap() - 1;
            assert!(world_load_may_mark(0, cap, false), "cap {cap}");
            assert!(world_load_may_mark(last, cap, false), "cap {cap}: the last one");
            assert!(!world_load_may_mark(last + 1, cap, false), "cap {cap}: past it");
            assert!(!world_load_may_mark(0, cap, true), "cap {cap}: commit low");
        }
        // A larger cap admits what a smaller one refuses.
        assert!(!world_load_may_mark(256, 256, false));
        assert!(world_load_may_mark(256, 512, false));
    }

    #[test]
    pub(super) fn world_load_places_taken_at_once_never_pass_the_cap() {
        // Eight threads ask for a place at the same moment, with fewer
        // places than threads: as many get one as there are places, and
        // the count ends at the cap, whichever thread is first.
        const THREADS: usize = 8;
        for cap in [1usize, 3, 7] {
            for _ in 0..200 {
                let marked = AtomicU64::new(0);
                let start = std::sync::Barrier::new(THREADS);
                let got: usize = std::thread::scope(|s| {
                    let asking: Vec<_> = (0..THREADS)
                        .map(|_| {
                            s.spawn(|| {
                                start.wait();
                                usize::from(take_world_load_place(&marked, cap))
                            })
                        })
                        .collect();
                    asking.into_iter().map(|t| t.join().expect("a thread that asks for a place")).sum()
                });
                assert_eq!(got, cap, "cap {cap}: places given");
                assert_eq!(marked.load(Ordering::Relaxed), cap as u64, "cap {cap}: the count");
            }
        }
        // One thread: a place while one is left, none after, and the count stays.
        let marked = AtomicU64::new(0);
        assert!(take_world_load_place(&marked, 2));
        assert!(take_world_load_place(&marked, 2));
        assert!(!take_world_load_place(&marked, 2));
        assert!(!take_world_load_place(&marked, 2));
        assert_eq!(marked.load(Ordering::Relaxed), 2);
    }

    #[test]
    pub(super) fn world_load_cap_scales_with_commit_headroom() {
        const GIB: u64 = 1 << 30;
        assert_eq!(world_load_cap(None), 256, "unread: the floor");
        assert_eq!(world_load_cap(Some(0)), 256);
        assert_eq!(world_load_cap(Some(8 * GIB - 1)), 256);
        assert_eq!(world_load_cap(Some(8 * GIB)), 512);
        assert_eq!(world_load_cap(Some(16 * GIB - 1)), 512);
        assert_eq!(world_load_cap(Some(16 * GIB)), 1024);
        assert_eq!(world_load_cap(Some(u64::MAX)), 1024);
    }

    #[test]
    pub(super) fn since_report_gives_the_in_play_split_of_its_stretch_only() {
        use crate::pipeline::blobs::InPlay;
        let reading = |blob: (u64, u64), compiled: (u64, u64)| {
            // As `in_play_counts` gives them: whole microseconds / 1000.
            let one = |(n, us): (u64, u64)| InPlay { n, total_ms: us as f64 / 1e3, longest_ms: 0.0 };
            InPlaySplit::of((one(blob), one(compiled)))
        };
        let start = InPlaySplit::default();
        // First stretch: 3 from their blob in 4,501 us, 2 compiled in 1.25 s.
        let first = reading((3, 4_501), (2, 1_250_003));
        assert_eq!(
            first.since(start),
            InPlaySplit { from_blob: 3, from_blob_us: 4_501, compiled: 2, compiled_us: 1_250_003 }
        );
        // Second stretch: one more of each; only those are its own.
        let second = reading((4, 5_000), (3, 1_900_003));
        assert_eq!(
            second.since(first),
            InPlaySplit { from_blob: 1, from_blob_us: 499, compiled: 1, compiled_us: 650_000 }
        );
        // A stretch with none is all zero, and an older reading never wraps.
        assert_eq!(second.since(second), InPlaySplit::default());
        assert_eq!(first.since(second), InPlaySplit::default());
        // Microseconds survive the millisecond reading exactly, past an hour.
        let long = reading((0, 0), (1, 3_600_000_001));
        assert_eq!(long.compiled_us, 3_600_000_001);
    }

#[test]
fn a_warmed_pipeline_is_queued_again_only_for_the_world_load() {
    assert!(!queue_skips_warmed(false, false));
    assert!(!queue_skips_warmed(false, true));
    assert!(queue_skips_warmed(true, false));
    assert!(!queue_skips_warmed(true, true));
}

#[test]
fn world_load_window_needs_the_detour_and_closes() {
    let ended = 10_000;
    // Open: detour placed, hold over, phases not built, within the window.
    assert!(in_world_load(true, false, false, false, ended, ended + 5_000));
    // No detour (no hook for this build, or not placed): never opens.
    assert!(!in_world_load(false, false, false, false, ended, ended + 5_000));
    assert!(!in_world_load(false, true, true, false, ended, ended + 5_000));
    // Still at the menu's hold, or the hold never ended (phases not begun).
    assert!(!in_world_load(true, true, false, false, ended, ended + 5_000));
    assert!(!in_world_load(true, false, false, false, 0, 5_000));
    // The render phases are built: closed.
    assert!(!in_world_load(true, false, false, true, ended, ended + 5_000));
    assert!(!in_world_load(true, true, true, true, ended, ended + 5_000));
    // Past the time limit at the menu: closed.
    assert!(in_world_load(true, false, false, false, ended, ended + WORLD_LOAD_WINDOW_MS - 1));
    assert!(!in_world_load(true, false, false, false, ended, ended + WORLD_LOAD_WINDOW_MS));
}

/// The render phases' build opens the window during the hold and after a
/// long stay at the menu, and its end closes it.
#[test]
fn phases_create_opens_world_load_window_during_hold_and_after_menu_timeout() {
    let opened = 10_000;
    // Creations of the warm-up (held, phases not begun) take no place.
    assert!(!in_world_load(true, true, false, false, 0, opened));
    // Still held and the phases not begun: closed, even with the time noted.
    assert!(!in_world_load(true, true, false, false, opened, opened + 1_000));
    // The phases' build begun: open while held.
    assert!(in_world_load(true, true, true, false, opened, opened + 1_000));
    // Begun after longer than the window at the menu: open.
    assert!(in_world_load(true, false, true, false, opened, opened + WORLD_LOAD_WINDOW_MS));
    // The phases built: closed.
    assert!(!in_world_load(true, true, false, true, opened, opened + 1_000));
    assert!(!in_world_load(true, false, true, true, opened, opened + WORLD_LOAD_WINDOW_MS));
}

/// The world-load window in order, in a child of this test binary (the
/// window's state is the process's and opens once): closed during the hold,
/// opened by the render phases' build, the cap and the time written once,
/// closed once the phases are built.
#[test]
fn the_phase_build_opens_the_world_load_during_the_hold_once() {
    use crate::pipeline::make::world_load::{HOLD_ENDED_MS, PHASES_HOOKED, WORLD_LOAD_CAP, note_hold_ended, render_phases_begin, world_load_now};
    const CHILD: &str = "PALMLINE_TEST_WORLD_LOAD_CHILD";
    const NAME: &str = "pipeline::make::tests::the_phase_build_opens_the_world_load_during_the_hold_once";
    if std::env::var(CHILD).as_deref() != Ok(NAME) {
        let out = std::process::Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", NAME, "--test-threads", "1"])
            .env(CHILD, NAME)
            .env("PALMLINE_KEEP_WORLD_LOAD", "1")
            .output()
            .expect("the test binary started again");
        let report = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && report.contains("test result: ok. 1 passed;"),
            "{report}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    PHASES_HOOKED.store(true, Ordering::Relaxed);
    super::hold::HOLD.store(true, Ordering::Relaxed);
    assert!(!world_load_now(false), "closed during the hold before the phase build");
    assert_eq!(HOLD_ENDED_MS.load(Ordering::Acquire), 0);
    render_phases_begin();
    assert!(world_load_now(false), "open inside the phase build, hold or not");
    assert!(!world_load_now(true), "compute pipelines are never kept");
    let opened = HOLD_ENDED_MS.load(Ordering::Acquire);
    assert_ne!(opened, 0);
    assert!(WORLD_LOAD_CAP.load(Ordering::Relaxed) > 0);
    // The hold ends later: the cap and the time stay as written.
    std::thread::sleep(std::time::Duration::from_millis(5));
    note_hold_ended();
    assert_eq!(HOLD_ENDED_MS.load(Ordering::Acquire), opened);
    super::hold::PHASES_DONE.store(true, Ordering::Relaxed);
    assert!(!world_load_now(false), "closed once the phases are built");
}

    #[test]
    pub(super) fn asked_workers_names_the_modes_and_clamps_a_number() {
        assert_eq!(asked_workers(Some("low"), 16), Some(4));
        assert_eq!(asked_workers(Some(" LOW "), 16), Some(4));
        assert_eq!(asked_workers(Some("medium"), 16), Some(8));
        assert_eq!(asked_workers(Some("med"), 16), Some(8));
        assert_eq!(asked_workers(Some("high"), 16), Some(12));
        assert_eq!(asked_workers(Some("max"), 16), Some(16));
        assert_eq!(asked_workers(Some("full"), 16), Some(16));
        assert_eq!(asked_workers(Some("3"), 16), Some(3));
        assert_eq!(asked_workers(Some("0"), 16), Some(1));
        assert_eq!(asked_workers(Some("99"), 16), Some(32));
        assert_eq!(asked_workers(Some("default"), 16), None);
        assert_eq!(asked_workers(Some("garbage"), 16), None);
        assert_eq!(asked_workers(None, 16), None);
    }

    #[test]
    pub(super) fn the_environment_wins_over_the_settings_file_asked_workers() {
        assert_eq!(resolve_asked_workers(Some("low"), Some("max"), 16), Some(4));
        assert_eq!(resolve_asked_workers(Some("garbage"), Some("low"), 16), Some(4));
        assert_eq!(resolve_asked_workers(None, Some("3"), 16), Some(3));
        assert_eq!(resolve_asked_workers(None, None, 16), None);
    }

    #[test]
    pub(super) fn keep_world_load_is_on_unless_zero() {
        assert!(parse_keep_world_load(None));
        assert!(!parse_keep_world_load(Some(false)));
        assert!(parse_keep_world_load(Some(true)));
        // Through the switch reading: unset or blanked is on, an off word off.
        let read = |v: Option<&str>| {
            parse_keep_world_load(palmline_core::switch::asked_in(
                "PALMLINE_KEEP_WORLD_LOAD",
                v.map(std::ffi::OsStr::new),
            ))
        };
        assert!(read(None));
        assert!(read(Some("")));
        assert!(read(Some("1")));
        for off in ["0", "off", "false"] {
            assert!(!read(Some(off)), "{off}");
        }
    }

    #[test]
    fn commit_headroom_saturates_at_zero() {
        let commit = SystemCommit {
            used: 60 << 30,
            limit: 64 << 30,
            ceiling: 64 << 30,
        };
        assert_eq!(commit.headroom(), 4 << 30);
        let over_limit = SystemCommit { used: 65 << 30, ..commit };
        assert_eq!(over_limit.headroom(), 0);
    }

    #[test]
    pub(super) fn headroom_counts_what_the_page_file_can_still_grow() {
        use palmline_core::commit::{PAGE_FILE_DRIVE_RESERVE, PageFile, usable_growth};
        const GIB: u64 = 1 << 30;
        // #2446: 32 GB RAM, page file 8 GB now of 24 GB at most, 37.4 of 40.1 GB committed.
        let pf = PageFile {
            drive: Some(b'C'),
            size: 8 * GIB,
            most: 24 * GIB,
        };
        let growable = usable_growth(&[pf], |_| Some(500 * GIB), PAGE_FILE_DRIVE_RESERVE);
        assert_eq!(growable, 16 * GIB);
        let commit = SystemCommit {
            used: 37_387 << 20,
            limit: 40_084 << 20,
            ceiling: (40_084 << 20) + growable,
        };
        assert!(commit.headroom() > 18 * GIB);
        assert!(!drawn_commit_headroom_low(commit.headroom()));
        assert_eq!(commit.growable(), 16 * GIB);
        // A healthy drive with 25 GiB free still counts the full 16 GiB growth
        // (25 - 2 = 23 GiB available past the 2 GiB reserve).
        assert_eq!(usable_growth(&[pf], |_| Some(25 * GIB), PAGE_FILE_DRIVE_RESERVE), 16 * GIB);
        // The same file on a nearly full drive with 5 GiB free: 3 GiB counted
        // past the 2 GiB reserve, not 16, so the guard pauses once more than
        // 39,060 MiB is committed (43,156 - 4,096) instead of 52,372.
        let nearly_full = usable_growth(&[pf], |_| Some(5 * GIB), PAGE_FILE_DRIVE_RESERVE);
        assert_eq!(nearly_full, 3 * GIB);
        let commit = SystemCommit {
            ceiling: (40_084 << 20) + nearly_full,
            ..commit
        };
        assert_eq!(commit.headroom(), ((40_084 - 37_387) << 20) + 3 * GIB);
        assert!(!drawn_commit_headroom_low(commit.headroom()));
        let tighter = SystemCommit {
            used: 41_000 << 20,
            ..commit
        };
        assert!(drawn_commit_headroom_low(tighter.headroom()));
    }

    #[test]
    pub(super) fn a_page_file_grown_after_the_reading_is_not_counted_twice() {
        const GIB: u64 = 1 << 30;
        // Read: limit 40 GiB, the page file can grow 16 GiB more.
        let ceiling = 40 * GIB + 16 * GIB;
        // Windows then grows the file by 4 GiB: a fresh limit of 44 GiB,
        // 50 GiB in use. The kept ceiling still holds: 6 GiB left, not 10.
        let grown = SystemCommit {
            used: 50 * GIB,
            limit: 44 * GIB,
            ceiling,
        };
        assert_eq!(grown.headroom(), 6 * GIB);
        assert_eq!(grown.growable(), 12 * GIB);
        // A limit past the kept ceiling (a page file made larger since)
        // counts as it is.
        let raised = SystemCommit {
            used: 50 * GIB,
            limit: 60 * GIB,
            ceiling,
        };
        assert_eq!(raised.headroom(), 10 * GIB);
        assert_eq!(raised.growable(), 0);
    }

#[test]
fn only_disk_warmed_unasked_pipelines_become_eligible_for_recreation() {
    let base = Arc::new(Pending::new(Vec::new(), None));
    let quad = Pending::quad_of(&base);
    for pipeline in [&*base, &quad] {
        pipeline.queue_state.store(MAKING, Ordering::Relaxed);
        assert!(!pipeline.release_if_unasked(true));
        assert!(!pipeline.warmed.load(Ordering::Relaxed));
        assert_eq!(pipeline.queue_state.load(Ordering::Relaxed), MAKING);

        pipeline.asked.store(0, Ordering::Relaxed);
        assert!(!pipeline.release_if_unasked(false));
        assert_eq!(pipeline.queue_state.load(Ordering::Relaxed), MAKING);

        pipeline.asked.store(u64::MAX, Ordering::Relaxed);
        assert!(pipeline.release_if_unasked(false));
        assert!(pipeline.warmed.load(Ordering::Relaxed));
        assert_eq!(pipeline.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
    }
}

    #[test]
    pub(super) fn a_panicked_make_wakes_a_waiter_and_the_worker_processes_the_next_job() {
        let p = pending("compute", "panicked");
        let next = pending("compute", "next");
        let next_made = Arc::new(AtomicBool::new(false));
        let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
        let waiter = {
            let p = p.clone();
            std::thread::spawn(move || {
                let (lock, done) = &DONE;
                let held = lock.lock().unwrap_or_else(|e| e.into_inner());
                waiting_tx.send(()).unwrap();
                let held = done
                    .wait_while(held, |_| p.made.get().is_none())
                    .unwrap_or_else(|e| e.into_inner());
                drop(held);
                p.made.get().is_some()
            })
        };
        waiting_rx.recv().unwrap();
        let worker = {
            let p = p.clone();
            let next = next.clone();
            let next_made = next_made.clone();
            std::thread::spawn(move || {
                p.catch_make(|| std::panic::resume_unwind(Box::new("simulated pipeline panic")));
                next.catch_make(|| next_made.store(true, Ordering::Relaxed));
            })
        };
        assert!(waiter.join().unwrap(), "panic result was not published to the waiter");
        worker.join().unwrap();
        assert!(matches!(p.made.get(), Some(None)));
        assert!(next_made.load(Ordering::Relaxed), "worker did not process its next job");
    }

#[test]
fn menu_input_comes_early_only_when_asked_behind_the_phase_barrier_and_not_in_a_preload() {
    use super::hold::input_early_allowed;
    assert!(input_early_allowed(true, true, false));
    assert!(!input_early_allowed(false, true, false));
    // Without the render-phase detour nothing holds the world's load.
    assert!(!input_early_allowed(true, false, false));
    // A preload run takes no input.
    assert!(!input_early_allowed(true, true, true));
}

#[test]
fn preload_runs_only_when_asked_for() {
    assert!(!preload_asked(None));
    // `set PALMLINE_PRELOAD=0 && palmline ...` in cmd keeps the space before `&&`.
    for off in ["0", "0 ", " 0", "", " ", "off", "OFF", "false", "no"] {
        assert!(!preload_asked(Some(off)), "{off:?}");
    }
    for on in ["1", " 1 ", "on", "True", "yes"] {
        assert!(preload_asked(Some(on)), "{on:?}");
    }
}

#[test]
fn flush_limit_reads_a_padded_number() {
    assert_eq!(flush_limit_s(None), PRELOAD_FLUSH_S);
    assert_eq!(flush_limit_s(Some("30")), 30);
    assert_eq!(flush_limit_s(Some("30 ")), 30);
    assert_eq!(flush_limit_s(Some("soon")), PRELOAD_FLUSH_S);
}

#[test]
fn parse_wait_budget_handles_opt_in_values() {
    assert_eq!(parse_wait_budget(None), None);
    assert_eq!(parse_wait_budget(Some("")), None);
    assert_eq!(parse_wait_budget(Some("0")), None);
    assert_eq!(parse_wait_budget(Some(" 0 ")), None);
    assert_eq!(parse_wait_budget(Some("-5")), None);
    assert_eq!(parse_wait_budget(Some("invalid")), None);
    assert_eq!(parse_wait_budget(Some("8")), Some(Duration::from_millis(8)));
    assert_eq!(parse_wait_budget(Some(" 12 ")), Some(Duration::from_millis(12)));
}

#[test]
fn parse_quad_prewarm_is_on_only_for_one() {
    assert!(!parse_quad_prewarm(None));
    assert!(!parse_quad_prewarm(Some("")));
    assert!(!parse_quad_prewarm(Some("0")));
    assert!(!parse_quad_prewarm(Some("true")));
    assert!(!parse_quad_prewarm(Some("11")));
    assert!(parse_quad_prewarm(Some("1")));
    assert!(parse_quad_prewarm(Some(" 1 ")));
}

    #[test]
    pub(super) fn parse_quad_variant_wait_is_on_only_for_trimmed_one() {
        assert!(!parse_quad_variant_wait(None));
        assert!(!parse_quad_variant_wait(Some("")));
        assert!(!parse_quad_variant_wait(Some("0")));
        assert!(!parse_quad_variant_wait(Some("0 ")));
        assert!(!parse_quad_variant_wait(Some("true")));
        assert!(!parse_quad_variant_wait(Some("11")));
        assert!(parse_quad_variant_wait(Some("1")));
        // The trailing space cmd keeps after `set PALMLINE_QUAD_VARIANT_WAIT=1 && ...`.
        assert!(parse_quad_variant_wait(Some("1 ")));
        assert!(parse_quad_variant_wait(Some(" 1 ")));
    }

#[test]
fn default_workers_are_capped_by_memory_and_never_exceed_the_processors_share() {
    // 12 threads: 9 by the processors, 8 with 32 GiB (reported as 31).
    assert_eq!(default_workers_for(12, Some(31)), 9);
    assert_eq!(default_workers_for(12, Some(32)), 9);
    assert_eq!(default_workers_for(24, Some(31)), 12);
    assert_eq!(default_workers_for(12, Some(15)), 4);
    assert_eq!(default_workers_for(12, Some(23)), 6);
    assert_eq!(default_workers_for(12, Some(63)), 9);
    assert_eq!(default_workers_for(12, None), 8);
    // A large PC keeps what it had without the cap.
    assert_eq!(default_workers_for(32, Some(63)), 16);
    assert_eq!(default_workers_for(32, Some(127)), 24);
    assert_eq!(default_workers_for(64, Some(255)), 24);
    // Never fewer than 2, and memory never raises the count.
    assert_eq!(default_workers_for(1, Some(7)), 2);
    assert_eq!(default_workers_for(4, Some(127)), 3);
}

// vanya890, larpcity/larp e843821
#[test]
fn named_preload_modes_are_memory_capped_but_numeric_overrides_are_not() {
    assert_eq!(requested_workers("low", 32, Some(15)), Some((4, 4)));
    assert_eq!(requested_workers("medium", 32, Some(31)), Some((12, 12)));
    assert_eq!(requested_workers("med", 32, Some(31)), Some((12, 12)));
    assert_eq!(requested_workers("high", 32, Some(15)), Some((4, 4)));
    assert_eq!(requested_workers("max", 32, Some(15)), Some((4, 4)));
    assert_eq!(requested_workers("full", 32, Some(15)), Some((4, 4)));
    assert_eq!(requested_workers("high", 32, Some(31)), Some((12, 12)));
    assert_eq!(requested_workers("high", 32, None), Some((8, 8)));
    assert_eq!(requested_workers("24", 32, Some(15)), Some((24, 24)));
    assert_eq!(requested_workers("invalid", 32, Some(15)), None);

    // Synthetic A/B: at 32 logical CPUs and 16 GiB RAM, the old high
    // preset selected 24 workers; the capped preset selects 4. At the
    // documented ~512 MiB per worker, that is ~12 GiB vs ~2 GiB.
    let old_high = (32usize * 3 / 4).clamp(2, 24);
    let new_high = requested_workers("high", 32, Some(15)).unwrap().0;
    assert_eq!(old_high, 24);
    assert_eq!(new_high, 4);
    assert_eq!((old_high - new_high) * 512, 10 * 1024);
}

    fn pending(stage: &'static str, name: &str) -> Arc<Pending> {
        let shader = Arc::new(Shader {
            stage,
            hash: name.to_owned(),
            container: Default::default(),
            translated: OnceLock::new(),
            quad: OnceLock::new(),
            unreplaced: OnceLock::new(),
            unreplaced_quad: OnceLock::new(),
            cull: false,
        });
        Arc::new(Pending::new(vec![shader], None))
    }

fn drained(queue: &mut Queue) -> Vec<String> {
    std::iter::from_fn(|| queue.pop(0)).map(|p| p.shaders[0].hash.clone()).collect()
}

#[test]
    fn bind_prefetch_can_be_promoted_or_released_without_recording_a_draw() {
        let mut queue = Queue::new();
        let p = pending("vertex", "first");
        let other = pending("compute", "other");
        assert_eq!(queue.push(&other, QUEUED), Some(true));
        prefetch_with(&p, || true, |p, priority| {
            assert_eq!(queue.push(p, priority), Some(true));
        });
        assert_eq!(p.queue_state.load(Ordering::Relaxed), QUEUED);
        assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
        prefetch_with(&p, || panic!(), |_, _| panic!());
        assert_eq!(took(&mut queue, 0), "other");
        assert_eq!(took(&mut queue, 0), "first");
        assert!(p.release_if_unasked(false));
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        prefetch_with(&p, || true, |p, priority| {
            assert_eq!(queue.push(p, priority), Some(true));
        });
        p.asked.store(7, Ordering::Relaxed);
        assert_eq!(queue.push(&p, REQUESTED), Some(false));
        assert_eq!(drained(&mut queue), ["first"]);
        assert!(!p.release_if_unasked(false));
    }

    #[test]
    fn bind_prefetch_never_builds_inline_or_schedules_lasting_or_finished_work() {
        let p = pending("vertex", "first");
        prefetch_with(&p, || false, |_, _| panic!());
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        assert!(p.made.set(None).is_ok());
        for excluded in [p, pending("compute", "cs"), pending("pixel", crate::draw::BAKE_PIXEL_SHADERS[0])] {
            prefetch_with(&excluded, || panic!(), |_, _| panic!());
        }
    }

    #[test]
fn queue_makes_asked_first_then_compute_then_graphics() {
    let mut queue = Queue::new();
    let [v1, c1, v2, c2] =
        [pending("vertex", "v1"), pending("compute", "c1"), pending("vertex", "v2"), pending("compute", "c2")];
    for p in [&v1, &c1, &v2, &c2] {
        assert_eq!(queue.push(p, QUEUED), Some(true));
    }
    // Queued again changes nothing; asked for, it goes ahead of all.
    assert_eq!(queue.push(&v1, QUEUED), None);
    assert_eq!(queue.push(&v2, REQUESTED), Some(false));
    assert_eq!(drained(&mut queue), ["v2", "c1", "c2", "v1"]);
    assert_eq!(v1.queue_state.load(Ordering::Relaxed), MAKING);
}

#[test]
fn the_background_lanes_are_only_the_background_workers_and_an_ask_moves_one_up() {
    let mut queue = Queue::new();
    let [rest, kept, asked] = [pending("vertex", "rest"), pending("vertex", "kept"), pending("vertex", "asked")];
    assert_eq!(queue.push_lane(&rest, BACKGROUND, false), Some(true));
    assert_eq!(queue.push_lane(&kept, BACKGROUND, true), Some(true));
    assert_eq!(queue.push_lane(&asked, BACKGROUND, false), Some(true));
    // Queued in the background again changes nothing; a creation the hold
    // waits for or an ask moves it up, out of the background's reach.
    assert_eq!(queue.push_lane(&rest, BACKGROUND, true), None);
    assert_eq!(queue.push(&asked, REQUESTED), Some(false));
    assert_eq!(drained(&mut queue), ["asked"], "the other workers take none of the background's");
    let order: Vec<String> =
        std::iter::from_fn(|| queue.pop_background(1)).map(|p| p.shaders[0].hash.clone()).collect();
    assert_eq!(order, ["kept", "rest"], "the first lane first, the one moved up passed over");
    assert_eq!(kept.queue_state.load(Ordering::Relaxed), MAKING);
}

    fn shader(stage: &'static str, name: &str) -> Arc<Shader> {
        Arc::new(Shader {
            stage,
            hash: name.to_owned(),
            container: Default::default(),
            translated: OnceLock::new(),
            quad: OnceLock::new(),
            unreplaced: OnceLock::new(),
            unreplaced_quad: OnceLock::new(),
            cull: false,
        })
    }

#[test]
fn a_pipeline_of_the_culling_chain_waits_past_any_budget() {
    let named = |stage, container: &[u8]| crate::pipeline::standalone(stage, container);
    let cull = Pending::new(vec![named("compute", b"g:CS_Tree_BatchCull_0123abcd_Wrapped")], None);
    let other = Pending::new(vec![named("compute", b"g:CS_Tonemap_0123abcd_Wrapped")], None);
    let depth = Pending::new(
        vec![named("vertex", b"VS_Quad_0123abcd_Wrapped"), named("pixel", b"PS_DownsampleMinDepth_0123abcd_Wrapped")],
        None,
    );
    assert!(cull.culls());
    assert!(depth.culls());
    assert!(!other.culls());
    // Taken as lasting by the wait (`ready`): never a budgeted wait or a skip.
    let budget = Some(Duration::from_millis(8));
    assert_eq!(budgeted_wait(true, false, NO_DROPPED_FRAME, 5, budget, false), BudgetedWait::DefaultPath);
    assert_eq!(budgeted_wait(false, false, NO_DROPPED_FRAME, 5, budget, false), BudgetedWait::Wait(budget.unwrap()));
}

/// What worker `worker` pops, by its shaders' names.
fn took(queue: &mut Queue, worker: usize) -> String {
    let p = queue.pop(worker).expect("a pipeline queued");
    p.shaders.iter().map(|s| s.hash.as_str()).collect::<Vec<_>>().join("+")
}

/// larpcity/larp 1243a7b (Dr.Jumbled, #4434).
#[test]
fn graphics_lane_passes_over_a_shader_another_worker_compiles_first() {
    let [m1, m2, m3, m4] = ["m1", "m2", "m3", "m4"].map(|n| shader("mesh", n));
    let [pa, pb, pc, pd, pe, pf, pg] = ["pa", "pb", "pc", "pd", "pe", "pf", "pg"].map(|n| shader("pixel", n));
    let of = |m: &Arc<Shader>, p: &Arc<Shader>| Arc::new(Pending::new(vec![m.clone(), p.clone()], None));
    let mut queue = Queue::new();
    let [a1, a2, b1, c1] = [of(&m1, &pa), of(&m1, &pb), of(&m2, &pc), of(&m3, &pd)];
    for p in [&a1, &a2, &b1, &c1] {
        queue.push(p, QUEUED);
    }
    assert_eq!(took(&mut queue, 0), "m1+pa");
    // m1 is being compiled by worker 0: a2 waits, not compiled twice.
    assert_eq!(took(&mut queue, 1), "m2+pc");
    // One asked for by a draw goes first all the same.
    let asked = of(&m1, &pe);
    queue.push(&asked, REQUESTED);
    assert_eq!(took(&mut queue, 2), "m1+pe");
    // Worker 0 made a1: m1 is compiled, a2 is next again, in order.
    assert_eq!(took(&mut queue, 0), "m1+pb");
    assert_eq!(took(&mut queue, 1), "m3+pd");
    // With none to pass to, the front one is made anyway.
    let [e1, e2] = [of(&m4, &pf), of(&m4, &pg)];
    queue.push(&e1, QUEUED);
    queue.push(&e2, QUEUED);
    assert_eq!(took(&mut queue, 0), "m4+pf");
    assert_eq!(took(&mut queue, 1), "m4+pg");
    assert!(queue.pop(2).is_none());
    // A quad mask variant shares its base's mesh program, not its pixel one.
    let quad = Pending::quad_of(&a1);
    let [base, variant] = [a1.stage_keys().collect::<Vec<_>>(), quad.stage_keys().collect::<Vec<_>>()];
    assert_eq!(base[0], variant[0]);
    assert_ne!(base[1], variant[1]);
}

/// A worker that leaves, or that the compiler crashed under, frees its
/// shaders for the others ([`Queue::done`]).
#[test]
fn graphics_lane_forgets_a_worker_that_is_done() {
    let m1 = shader("mesh", "m1");
    let [pa, pb] = ["pa", "pb"].map(|n| shader("pixel", n));
    let of = |m: &Arc<Shader>, p: &Arc<Shader>| Arc::new(Pending::new(vec![m.clone(), p.clone()], None));
    let mut queue = Queue::new();
    let [a1, a2] = [of(&m1, &pa), of(&m1, &pb)];
    queue.push(&a1, QUEUED);
    queue.push(&a2, QUEUED);
    assert_eq!(took(&mut queue, 0), "m1+pa");
    queue.done(0);
    assert_eq!(took(&mut queue, 1), "m1+pb");
}

#[test]
fn queue_passes_over_one_a_title_thread_claimed() {
    let mut queue = Queue::new();
    let [a, b] = [pending("compute", "a"), pending("compute", "b")];
    queue.push(&a, QUEUED);
    queue.push(&b, QUEUED);
    a.queue_state.store(MAKING, Ordering::Relaxed);
    assert_eq!(drained(&mut queue), ["b"]);
}

    /// A queue limited to `total` compiles at once, as [`workers`] limits it.
    fn limited(total: usize) -> Mutex<Queue> {
        let mut queue = Queue::new();
        queue.permits.limit(PermitLimits::for_total(total), total);
        Mutex::new(queue)
    }

    /// What worker `worker` pops from `queue`, by its shader's name, under
    /// a lock that is released before any permit is dropped.
    fn popped(queue: &Mutex<Queue>, worker: usize) -> Option<String> {
        let p = queue.lock().unwrap().pop(worker)?;
        Some(p.shaders[0].hash.clone())
    }

    /// The permits taken now: in all, by queued work, by title threads.
    fn taken(queue: &Mutex<Queue>) -> (usize, usize, usize) {
        let held = queue.lock().unwrap();
        (
            held.permits.active,
            held.permits.background,
            held.permits.inline,
        )
    }

    #[test]
    fn permit_limits_keep_the_reserve_and_always_one_for_queued_work() {
        // 12 at once: 2 kept for asked-for work, 10 for queued work, 1 for
        // title threads so at least 1 urgent slot stays open for a worker.
        let limits = |total, background, inline| PermitLimits {
            total,
            background,
            inline,
        };
        assert_eq!(PermitLimits::for_total(12), limits(12, 10, 1));
        assert_eq!(PermitLimits::for_total(3), limits(3, 1, 1));
        // The reserve never takes the last permit from queued work, and
        // title threads always keep one inline slot so idle pools and worker
        // loss stay functional; live worker-reserve preservation is dynamic.
        assert_eq!(PermitLimits::for_total(2), limits(2, 1, 1));
        assert_eq!(PermitLimits::for_total(1), limits(1, 1, 1));
        assert_eq!(PermitLimits::for_total(0), limits(1, 1, 1));
    }

    #[test]
    fn two_workers_keep_an_urgent_slot_without_blocking_idle_or_worker_loss() {
        // 1. Background worker active: inline cannot consume the last slot, so
        // the second worker stays free for an urgent requested pipeline.
        let (queue, available) = (limited(2), Condvar::new());
        let background = pending("compute", "background");
        queue.lock().unwrap().push(&background, QUEUED);
        assert_eq!(popped(&queue, 0).as_deref(), Some("background"));
        assert_eq!(taken(&queue), (1, 1, 0));

        let urgent = pending("pixel", "urgent");
        queue.lock().unwrap().push(&urgent, REQUESTED);
        assert!(matches!(
            claim_in(&queue, &available, &urgent),
            Claimed::NoPermit
        ));
        assert_eq!(popped(&queue, 1).as_deref(), Some("urgent"));
        assert_eq!(taken(&queue), (2, 1, 0));
        queue.lock().unwrap().done(0);
        queue.lock().unwrap().done(1);
        assert_eq!(taken(&queue), (0, 0, 0));

        // 2. Idle two-worker pool: inline graphics compiles without waiting on
        // a worker, while background work yields the second slot so an urgent
        // compute worker can still run immediately alongside it.
        let inline_gfx = pending("pixel", "inline_gfx");
        let bg2 = pending("compute", "bg2");
        let urgent_cs = pending("compute", "urgent_cs");
        queue.lock().unwrap().push(&inline_gfx, REQUESTED);
        let inline_permit = match claim_in(&queue, &available, &inline_gfx) {
            Claimed::Here(p) => p,
            _ => panic!("idle two-worker pool should allow inline compile"),
        };
        assert_eq!(taken(&queue), (1, 0, 1));
        queue.lock().unwrap().push(&bg2, QUEUED);
        assert_eq!(
            popped(&queue, 0),
            None,
            "background must not consume the last slot while an inline compile runs"
        );
        queue.lock().unwrap().push(&urgent_cs, REQUESTED);
        assert_eq!(popped(&queue, 0).as_deref(), Some("urgent_cs"));
        assert_eq!(taken(&queue), (2, 0, 1));
        queue.lock().unwrap().done(0);
        drop(inline_permit);
        assert_eq!(taken(&queue), (0, 0, 0));

        // 3. Worker loss (2 -> 1 -> 0): `limits.inline` stays 1 so title
        // threads can still compile inline and never deadlock if all workers exit.
        queue.lock().unwrap().leave(1);
        queue.lock().unwrap().leave(0);
        assert_eq!(queue.lock().unwrap().permits.live, 0);
        assert_eq!(queue.lock().unwrap().permits.limits.inline, 1);
        let fallback = pending("compute", "fallback_after_worker_loss");
        queue.lock().unwrap().push(&fallback, REQUESTED);
        let fallback_permit = match claim_in(&queue, &available, &fallback) {
            Claimed::Here(p) => p,
            _ => panic!("title thread must still claim inline once all workers exit"),
        };
        assert_eq!(taken(&queue), (1, 0, 1));
        drop(fallback_permit);
        assert_eq!(taken(&queue), (0, 0, 0));
    }

    #[test]
    fn title_compile_limit_switch_defaults_on_and_unbounded_claim_ignores_permits() {
        assert!(parse_title_compile_limit(None));
        assert!(parse_title_compile_limit(Some(true)));
        assert!(!parse_title_compile_limit(Some(false)));
        let queue = limited(1);
        let [w, c1, c2] = [
            pending("compute", "w"),
            pending("compute", "c1"),
            pending("pixel", "c2"),
        ];
        for p in [&w, &c1, &c2] {
            queue.lock().unwrap().push(p, QUEUED);
        }
        // Exhaust the single shared permit on a worker; unbounded claim still
        // takes both compute and graphics pipelines without touching `active`.
        assert_eq!(popped(&queue, 0).as_deref(), Some("w"));
        assert_eq!(taken(&queue), (1, 1, 0));
        assert!(claim_unbounded_in(&queue, &c1));
        assert!(claim_unbounded_in(&queue, &c2));
        assert!(!claim_unbounded_in(&queue, &c1), "already claimed");
        assert_eq!(taken(&queue), (1, 1, 0));
    }

    #[test]
    fn queued_work_stops_at_its_share_while_asked_for_work_takes_the_reserve() {
        let queue = limited(12);
        let background: Vec<_> = (0..12)
            .map(|i| pending("compute", &format!("c{i}")))
            .collect();
        for p in &background {
            queue.lock().unwrap().push(p, QUEUED);
        }
        for worker in 0..10 {
            assert_eq!(popped(&queue, worker), Some(format!("c{worker}")));
        }
        // Queued work holds its 10: the 11th worker does not take c10.
        assert_eq!(popped(&queue, 10), None);
        assert_eq!(taken(&queue), (10, 10, 0));
        // Asked for: taken at once, in the reserve.
        let [a1, a2, a3] = ["a1", "a2", "a3"].map(|n| pending("pixel", n));
        for p in [&a1, &a2, &a3] {
            queue.lock().unwrap().push(p, REQUESTED);
        }
        assert_eq!(popped(&queue, 10).as_deref(), Some("a1"));
        assert_eq!(popped(&queue, 11).as_deref(), Some("a2"));
        // All 12 taken: nothing more, asked for or queued.
        assert_eq!(popped(&queue, 12), None);
        assert_eq!(taken(&queue), (12, 10, 0));
        // Worker 3 done with c3: its next pop gives its permit back and
        // takes the asked-for one first, in the reserve's place.
        assert_eq!(popped(&queue, 3).as_deref(), Some("a3"));
        assert_eq!(taken(&queue), (12, 9, 0));
        // Queued work has room in its share now, but none in the total.
        assert_eq!(popped(&queue, 12), None);
        // Worker 4 done with c4: its permit goes to the next queued one.
        assert_eq!(popped(&queue, 4).as_deref(), Some("c10"));
        assert_eq!(taken(&queue), (12, 9, 0));
    }

    /// Once the hold's extra workers leave ([`Queue::leave`]), queued work's
    /// share shrinks with them: of 12 held, 9 left, 9 less the reserve of 2
    /// take queued work and 2 stay free for asked-for work in play.
    #[test]
    fn workers_leaving_after_the_hold_keep_the_reserve_for_asked_for_work() {
        let queue = limited(12);
        for worker in 9..12 {
            queue.lock().unwrap().leave(worker);
        }
        // The total and the title threads' share are the memory's: unchanged.
        assert_eq!(
            queue.lock().unwrap().permits.limits,
            PermitLimits {
                total: 12,
                background: 7,
                inline: 1,
            }
        );
        let background: Vec<_> = (0..9)
            .map(|i| pending("compute", &format!("c{i}")))
            .collect();
        for p in &background {
            queue.lock().unwrap().push(p, QUEUED);
        }
        for worker in 0..7 {
            assert_eq!(popped(&queue, worker), Some(format!("c{worker}")));
        }
        // Two of the nine stay free: neither takes c7.
        assert_eq!(popped(&queue, 7), None);
        assert_eq!(popped(&queue, 8), None);
        assert_eq!(taken(&queue), (7, 7, 0));
        // Asked for: taken at once by one of them.
        let asked = pending("pixel", "a");
        queue.lock().unwrap().push(&asked, REQUESTED);
        assert_eq!(popped(&queue, 7).as_deref(), Some("a"));
        assert_eq!(taken(&queue), (8, 7, 0));
        // Down to one worker, queued work still has it.
        let queue = limited(3);
        for worker in 1..3 {
            queue.lock().unwrap().leave(worker);
        }
        assert_eq!(queue.lock().unwrap().permits.limits.background, 1);
    }

    /// A worker's permit records the lane it was taken in (urgent vs background),
    /// and a title thread's permit counts against the inline share.
    #[test]
    fn a_permit_says_whether_it_is_for_asked_for_work() {
        let (queue, available) = (limited(3), Condvar::new());
        let [c, a, t] = [pending("compute", "c"), pending("pixel", "a"), pending("pixel", "t")];
        queue.lock().unwrap().push(&c, QUEUED);
        queue.lock().unwrap().push(&a, REQUESTED);
        let (asked, _urgent) = next_in(&queue, &available, 0);
        assert!(Arc::ptr_eq(&asked, &a));
        assert_eq!(queue.lock().unwrap().permits.lane(0), Some(Lane::Urgent));
        let (queued, _background) = next_in(&queue, &available, 1);
        assert!(Arc::ptr_eq(&queued, &c));
        assert_eq!(queue.lock().unwrap().permits.lane(1), Some(Lane::Background));
        queue.lock().unwrap().push(&t, REQUESTED);
        let Claimed::Here(_title) = claim_in(&queue, &available, &t) else {
            panic!("a title thread gets a permit with 1 of 3 free");
        };
        assert_eq!(taken(&queue), (3, 1, 1));
    }

    #[test]
    fn a_single_compile_still_makes_queued_work() {
        let queue = limited(1);
        let [c, a] = [pending("compute", "c"), pending("pixel", "a")];
        queue.lock().unwrap().push(&c, QUEUED);
        assert_eq!(popped(&queue, 0).as_deref(), Some("c"));
        // Asked for meanwhile: waits for the one permit.
        queue.lock().unwrap().push(&a, REQUESTED);
        assert_eq!(popped(&queue, 1), None);
        assert_eq!(popped(&queue, 0).as_deref(), Some("a"));
    }

    #[test]
    fn title_threads_compile_at_most_their_cap_and_never_past_the_total() {
        let (queue, available) = (limited(12), Condvar::new());
        let asked: Vec<_> = (0..4).map(|i| pending("pixel", &format!("t{i}"))).collect();
        queue.lock().unwrap().push(&asked[0], REQUESTED);
        queue.lock().unwrap().push(&asked[1], REQUESTED);
        let first = claim_in(&queue, &available, &asked[0]);
        assert!(matches!(first, Claimed::Here(_)));
        assert_eq!(asked[0].queue_state.load(Ordering::Relaxed), MAKING);
        // A second title thread: inline cap is 1 (leaving 1 urgent slot for
        // a worker), so the pipeline stays asked for and a worker takes it.
        assert!(matches!(
            claim_in(&queue, &available, &asked[1]),
            Claimed::NoPermit
        ));
        assert_eq!(asked[1].queue_state.load(Ordering::Relaxed), REQUESTED);
        assert_eq!(taken(&queue), (1, 0, 1));
        assert_eq!(popped(&queue, 0).as_deref(), Some("t1"));
        // Even with all 10 background permits plus 1 inline graphics compile,
        // 1 urgent worker slot remains free for an asked-for compute pipeline.
        let bg: Vec<_> = (0..10).map(|i| pending("compute", &format!("b{i}"))).collect();
        for p in &bg {
            queue.lock().unwrap().push(p, QUEUED);
        }
        queue.lock().unwrap().done(0);
        for w in 0..10 {
            assert_eq!(popped(&queue, w), Some(format!("b{w}")));
        }
        assert_eq!(taken(&queue), (11, 10, 1));
        queue.lock().unwrap().push(&asked[2], REQUESTED);
        assert_eq!(popped(&queue, 10).as_deref(), Some("t2"));
        assert_eq!(taken(&queue), (12, 10, 1));
        // One inline permit given back and worker 10 done: next title thread compiles.
        queue.lock().unwrap().done(10);
        drop(first);
        assert_eq!(taken(&queue), (10, 10, 0));
        queue.lock().unwrap().push(&asked[3], REQUESTED);
        let second = claim_in(&queue, &available, &asked[3]);
        assert!(matches!(second, Claimed::Here(_)));
        // Made, being made or not queued: nothing to take, no permit taken.
        assert!(matches!(
            claim_in(&queue, &available, &asked[0]),
            Claimed::NotQueued
        ));
        assert!(matches!(
            claim_in(&queue, &available, &pending("pixel", "never")),
            Claimed::NotQueued
        ));
        assert_eq!(taken(&queue), (11, 10, 1));
        drop(second);
        assert_eq!(taken(&queue), (10, 10, 0));

        // The total holds with no title thread compiling: three asked-for
        // compiles take all 3, and a title thread gets none.
        let (queue, available) = (limited(3), Condvar::new());
        let [c, a1, a2, t] = ["c", "a1", "a2", "t"].map(|n| pending("pixel", n));
        queue.lock().unwrap().push(&c, QUEUED);
        for p in [&a1, &a2, &t] {
            queue.lock().unwrap().push(p, REQUESTED);
        }
        assert_eq!(popped(&queue, 0).as_deref(), Some("a1"));
        assert_eq!(popped(&queue, 1).as_deref(), Some("a2"));
        assert_eq!(popped(&queue, 2).as_deref(), Some("t"));
        assert!(matches!(
            claim_in(&queue, &available, &c),
            Claimed::NoPermit
        ));
        assert_eq!(c.queue_state.load(Ordering::Relaxed), QUEUED);
    }

    /// With the writers' backlog at its pacing mark ([`WriterPace::Wait`])
    /// no worker takes queued work, and one asked for is taken at once; past
    /// the stall ([`WriterPace::Stalled`]) queued work goes on one at a time.
    #[test]
    fn writers_at_their_mark_hold_queued_work_but_never_asked_for_work() {
        use crate::pipeline::blobs::WriterPace;
        let queue = limited(8);
        let background: Vec<_> = (0..4).map(|i| pending("compute", &format!("c{i}"))).collect();
        for p in &background {
            queue.lock().unwrap().push(p, QUEUED);
        }
        let wait = WriterPace::Wait(Duration::from_secs(1));
        assert!(queue.lock().unwrap().pop_with(0, wait).is_none());
        let asked = pending("compute", "asked");
        queue.lock().unwrap().push(&asked, REQUESTED);
        let p = queue.lock().unwrap().pop_with(0, wait).expect("asked-for work is never paced");
        assert!(Arc::ptr_eq(&p, &asked));
        assert_eq!(taken(&queue), (1, 0, 0));
        // Stalled: one queued at a time, never more.
        let first = queue.lock().unwrap().pop_with(1, WriterPace::Stalled).expect("one queued");
        assert!(Arc::ptr_eq(&first, &background[0]));
        assert!(queue.lock().unwrap().pop_with(2, WriterPace::Stalled).is_none());
        assert_eq!(taken(&queue), (2, 1, 0));
        // Open again: up to the share.
        assert_eq!(queue.lock().unwrap().pop_with(2, WriterPace::Open).map(|p| p.shaders[0].hash.clone()).as_deref(), Some("c1"));
        assert_eq!(taken(&queue), (3, 2, 0));
    }

    /// [`lost`] gives back the permit of a worker the compiler crashed under
    /// ([`Queue::done`]); the guard on that thread never drops, and if
    /// anything gave it back again, no other worker's permit is taken.
    #[test]
    fn a_crashed_workers_permit_is_given_back_once() {
        let (queue, available) = (limited(2), Condvar::new());
        let [c0, c1] = [pending("compute", "c0"), pending("compute", "c1")];
        for p in [&c0, &c1] {
            queue.lock().unwrap().push(p, QUEUED);
        }
        let (made, crashed) = next_in(&queue, &available, 0);
        assert!(Arc::ptr_eq(&made, &c0));
        // Queued work has one permit at 2 at once: worker 1 waits.
        assert_eq!(popped(&queue, 1), None);
        // The compiler crashes under worker 0: `lost(0)`.
        queue.lock().unwrap().done(0);
        assert_eq!(taken(&queue), (0, 0, 0));
        assert_eq!(popped(&queue, 1).as_deref(), Some("c1"));
        // Given back a second time (as if the guard ever dropped): no change,
        // and worker 1 keeps its permit.
        drop(crashed);
        queue.lock().unwrap().done(0);
        assert_eq!(taken(&queue), (1, 1, 0));
        assert_eq!(queue.lock().unwrap().permits.give_back(0), None);
        assert_eq!(
            queue.lock().unwrap().permits.give_back(1),
            Some(Lane::Background)
        );
        assert_eq!(taken(&queue), (0, 0, 0));
    }

    /// A worker waiting for a permit ([`next_in`]) takes the next queued
    /// pipeline once the permit is given back, also by a compile that panics.
    /// A worker on its own thread waiting in [`next_in`] on `shared`, as
    /// worker `worker`: it sends what it took. Not joined until it has sent,
    /// so a wake that never comes fails the test instead of hanging it.
    fn waiting_worker(
        shared: &Arc<(Mutex<Queue>, Condvar)>,
        worker: usize,
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Receiver<String>,
    ) {
        let (sent, got) = std::sync::mpsc::channel();
        let shared = shared.clone();
        let thread = std::thread::spawn(move || {
            let (p, _permit) = next_in(&shared.0, &shared.1, worker);
            sent.send(p.shaders[0].hash.clone()).unwrap();
        });
        (thread, got)
    }

    #[test]
    fn a_permit_given_back_on_unwinding_wakes_a_waiting_worker() {
        let shared = Arc::new((limited(1), Condvar::new()));
        let (queue, available) = (&shared.0, &shared.1);
        let [a, b] = [pending("compute", "a"), pending("compute", "b")];
        for p in [&a, &b] {
            queue.lock().unwrap().push(p, QUEUED);
        }
        let (first, permit) = next_in(queue, available, 0);
        assert!(Arc::ptr_eq(&first, &a));
        let (worker, got) = waiting_worker(&shared, 1);
        // Whether or not it waits yet, it cannot take `b` while the one
        // permit is held.
        assert!(got.try_recv().is_err());
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _permit = permit;
            std::panic::resume_unwind(Box::new("simulated compile panic"));
        }));
        assert!(unwound.is_err());
        let next = got.recv_timeout(Duration::from_secs(30));
        assert_eq!(next.as_deref(), Ok("b"), "the waiting worker was not woken");
        worker.join().expect("the worker panicked");
        assert_eq!(taken(queue), (0, 0, 0));
    }

    /// A worker held back from queued work (its share is taken) is woken by
    /// an ask ([`start`] queues it and notifies under the lock) and takes it
    /// while the queued work still holds its share.
    #[test]
    fn a_worker_held_back_from_queued_work_takes_an_asked_for_one_at_once() {
        let shared = Arc::new((limited(3), Condvar::new()));
        let (queue, available) = (&shared.0, &shared.1);
        let [c0, c1, asked] = [
            pending("compute", "c0"),
            pending("compute", "c1"),
            pending("pixel", "asked"),
        ];
        for p in [&c0, &c1] {
            queue.lock().unwrap().push(p, QUEUED);
        }
        let (_c0, busy) = next_in(queue, available, 0);
        let (worker, got) = waiting_worker(&shared, 1);
        // Queued work's one permit is held: `c1` is not taken.
        assert!(got.try_recv().is_err());
        {
            let mut held = queue.lock().unwrap();
            held.push(&asked, REQUESTED);
            available.notify_one();
        }
        let next = got.recv_timeout(Duration::from_secs(30));
        assert_eq!(
            next.as_deref(),
            Ok("asked"),
            "the waiting worker did not take the ask"
        );
        worker.join().expect("the worker panicked");
        assert_eq!(c1.queue_state.load(Ordering::Relaxed), QUEUED);
        drop(busy);
        assert_eq!(taken(queue), (0, 0, 0));
    }

#[test]
fn counts_are_grouped_by_thousands() {
    assert_eq!(group_digits(0, "."), "0");
    assert_eq!(group_digits(999, "."), "999");
    assert_eq!(group_digits(1574, "."), "1.574");
    assert_eq!(group_digits(88_900, ","), "88,900");
    assert_eq!(group_digits(1_234_567, " "), "1 234 567");
}

#[test]
fn hold_priority_switch_parses() {
    assert!(parse_raise_in_hold(Some("normal")));
    assert!(parse_raise_in_hold(Some(" 1 ")));
    assert!(!parse_raise_in_hold(Some("Below")));
    assert!(!parse_raise_in_hold(Some(" 0 ")));
    // The default is below normal on every host: `normal` is opt-in only.
    // Literals, not `RAISE_IN_HOLD_DEFAULT`, so flipping the default fails.
    assert!(!parse_raise_in_hold(None));
    assert!(!parse_raise_in_hold(Some("")));
    assert!(!parse_raise_in_hold(Some("other")));
    assert!(!raised_now(true, parse_raise_in_hold(None)));
}

#[test]
fn the_hold_has_a_worker_for_each_processor_within_the_memory_and_the_extra_leave_after() {
    assert_eq!(hold_workers_for(12, Some(31)), 12);
    assert_eq!(hold_workers_for(12, Some(15)), 4);
    assert_eq!(hold_workers_for(12, Some(23)), 6);
    assert_eq!(hold_workers_for(16, Some(31)), 12);
    assert_eq!(hold_workers_for(32, Some(63)), 16);
    assert_eq!(hold_workers_for(64, Some(255)), 24);
    assert_eq!(hold_workers_for(1, None), 2);
    for (logical, ram) in [(1, None), (4, Some(7)), (12, Some(31)), (32, Some(127)), (128, Some(15))] {
        assert!(hold_workers_for(logical, ram) >= default_workers_for(logical, ram), "{logical} {ram:?}");
    }
    // Workers 0..9 stay; 9..12 leave once the hold is over, not before.
    assert!(!leaves(8, 9, false));
    assert!(!leaves(9, 9, true));
    assert!(leaves(9, 9, false));
    assert!(leaves(11, 9, false));
}

#[test]
fn a_preload_run_leaves_when_the_writer_has_none_queued_or_at_its_limit() {
    let s = Duration::from_secs;
    assert!(!flushed(5, s(0), s(120)));
    assert!(!flushed(5, s(119), s(120)));
    assert!(flushed(5, s(120), s(120)));
    // At once when none is queued: every blob was queued before its
    // pipeline counted made.
    assert!(flushed(0, s(0), s(120)));
    assert!(flushed(0, Duration::from_millis(500), s(120)));
    assert!(flushed(0, s(1), s(120)));
    assert!(flushed(0, s(0), s(0)));
}

#[test]
fn a_preload_run_that_leaves_with_blobs_unwritten_fails() {
    assert_eq!(preload_exit_code(0), 0);
    assert_eq!(preload_exit_code(5), 1);
}

#[test]
fn a_wait_is_said_only_when_long_and_in_play() {
    assert!(long_in_play(LONG_WAIT, false));
    assert!(long_in_play(Duration::from_secs(5), false));
    assert!(!long_in_play(LONG_WAIT - Duration::from_millis(1), false));
    assert!(!long_in_play(Duration::from_secs(5), true));
}

    #[test]
    pub(super) fn a_wait_out_of_frame_budget_does_not_mark_the_pipeline_waited_for() {
        // Frames no other test uses, newer than any used before:
        // `wait_budgeted`'s budget is per frame, and the newest frame's.
        let frames = super::testing::budget_frames();
        let frame = frames.nth(0);
        let p = Pending::new(Vec::new(), None);
        // The frame's budget is used up: it returns without waiting, so a
        // worker's creation of `p` is not counted in play.
        wait_budgeted(&p, frame, Duration::ZERO);
        assert!(!p.waited.load(Ordering::Relaxed));
        // A newer frame begins a budget of its own, so it waits (here until
        // the budget runs out, as nothing makes `p`): marked.
        wait_budgeted(&p, frames.nth(1), Duration::from_millis(2));
        assert!(p.waited.load(Ordering::Relaxed));
    }

    #[test]
    pub(super) fn a_same_frame_repeat_after_a_budget_miss_does_not_mark_the_pipeline_waited_for() {
        let frames = super::testing::budget_frames();
        let frame = frames.nth(0);
        let p = Pending::new(Vec::new(), None);
        let ask = |p: &Pending, frame| {
            run_budgeted_wait(
                false,
                false,
                &p.dropped_frame,
                frame,
                Some(Duration::from_millis(2)),
                false,
                |budget| wait_budgeted(p, frame, budget),
                || p.made.get().is_some(),
            )
        };
        // The first ask waits out its budget and misses: marked.
        assert_eq!(ask(&p, frame), BudgetedWait::Wait(Duration::from_millis(2)));
        assert!(p.waited.load(Ordering::Relaxed));
        // A second pipeline asked for again in the same frame returns at once
        // without waiting, so it is not counted in play.
        let q = Pending::new(Vec::new(), None);
        q.dropped_frame.store(frame, Ordering::Release);
        assert_eq!(ask(&q, frame), BudgetedWait::SkipInFlight);
        assert!(!q.waited.load(Ordering::Relaxed));
    }

#[test]
fn workers_are_raised_only_while_the_title_is_held_and_only_if_asked() {
    assert!(raised_now(true, true));
    assert!(!raised_now(false, true));
    assert!(!raised_now(true, false));
    assert!(!raised_now(false, false));
}

    #[test]
    pub(super) fn guarded_pipeline_completions_sample_even_with_interleaved_demand_and_honor_a_pause() {
        let builds = AtomicU64::new(0);
        let low = AtomicBool::new(false);
        // Guarded builds take the odd slots, ordinary draws all even slots.
        // The last guarded completion samples low headroom before retaining its PSO.
        for i in 1..=DRAWN_COMMIT_CHECK_STRIDE {
            let keep = retain_built_graphics(true, &builds, &low, || low.store(true, Ordering::Relaxed));
            assert_eq!(keep, i < DRAWN_COMMIT_CHECK_STRIDE);
            assert!(!retain_built_graphics(false, &builds, &low, || panic!("ordinary draw sampled")));
        }
        assert_eq!(builds.load(Ordering::Relaxed), DRAWN_COMMIT_CHECK_STRIDE);

        // A second speculative build already in flight sees the pause at completion.
        let keep = retain_built_graphics(true, &builds, &low, || panic!("already paused"));
        let unasked = pending("pixel", "background");
        assert!(unasked.release_if_unasked(keep));
        let demanded = pending("pixel", "a draw asked during the build");
        demanded.asked.store(1, Ordering::Relaxed);
        assert!(!demanded.release_if_unasked(keep));
    }

#[test]
fn drawn_pipeline_residency_defaults_on_with_opt_out_and_commit_guard() {
    assert!(parse_keep_drawn_pipelines(None));
    assert!(parse_keep_drawn_pipelines(Some("")));
    assert!(parse_keep_drawn_pipelines(Some("1")));
    assert!(parse_keep_drawn_pipelines(Some("on")));
    assert!(!parse_keep_drawn_pipelines(Some("0")));
    assert!(!parse_keep_drawn_pipelines(Some("off")));
    assert!(!parse_keep_drawn_pipelines(Some("FALSE")));
    assert!(!parse_keep_drawn_pipelines(Some(" no ")));

    assert!(drawn_commit_headroom_low(DRAWN_LOW_COMMIT_HEADROOM_BYTES - 1));
    assert!(!drawn_commit_headroom_low(DRAWN_LOW_COMMIT_HEADROOM_BYTES));
    assert!(!drawn_commit_headroom_low(16 << 30));
}

#[test]
fn drawn_pipelines_stop_being_kept_at_six_tenths_of_the_card_budget() {
    use crate::pipeline::make::residency::{PRELOAD_CARD_TENTHS, card_allows_preload, parse_preload_card_tenths};
    const GIB: u64 = 1 << 30;
    // An 8 GB card's budget, as the system gives it.
    let budget = 71 * GIB / 10;
    let ceiling = budget / 10 * PRELOAD_CARD_TENTHS;
    assert!(card_allows_preload(Some((budget, 2 * GIB)), PRELOAD_CARD_TENTHS));
    assert!(card_allows_preload(Some((budget, ceiling)), PRELOAD_CARD_TENTHS));
    assert!(!card_allows_preload(Some((budget, ceiling + 1)), PRELOAD_CARD_TENTHS));
    assert!(!card_allows_preload(Some((budget, budget)), PRELOAD_CARD_TENTHS));
    // The world's copies keep a fifth of the budget under their own cap.
    assert_eq!(budget / 10 * 8 - ceiling, budget / 10 * 2);
    assert!(card_allows_preload(None, PRELOAD_CARD_TENTHS), "no figures: the commit guard alone decides");
    assert!(card_allows_preload(Some((budget, budget)), 0), "0: no ceiling");
    // The switch.
    assert_eq!(parse_preload_card_tenths(None), 6);
    assert_eq!(parse_preload_card_tenths(Some(" ")), 6);
    assert_eq!(parse_preload_card_tenths(Some("8")), 8);
    assert_eq!(parse_preload_card_tenths(Some("12")), 10);
    assert_eq!(parse_preload_card_tenths(Some("0")), 0);
    assert_eq!(parse_preload_card_tenths(Some("off")), 0);
    assert_eq!(parse_preload_card_tenths(Some("x")), 6);
}

#[test]
fn warm_bad_list_expires_with_fingerprint_and_skips_comments() {
    let k_stale = "a".repeat(32);
    let k_warm = "b".repeat(32);
    let k_no_reason = "c".repeat(32);
    let k_tab = "d".repeat(32);
    let k_fp_first = "e".repeat(32);
    let k_legacy = "f".repeat(32);
    let k_bare = "1".repeat(32);
    let k_bad_tag = "2".repeat(32);

    let warm_line = format_bad_entry(&k_warm, "8899aabbccddeeff", "hung for 180 s");
    assert_eq!(warm_line.split(' ').next(), Some(k_warm.as_str()));
    let stale_line = format_bad_entry(&k_stale, "0011223344556677", "exit code: 0xc0000005");
    let no_reason_line = format_bad_entry(&k_no_reason, "8899aabbccddeeff", "");
    assert_eq!(no_reason_line, format!("{k_no_reason} fp=8899aabbccddeeff"));

    let text = format!(
        "\n   \n# comment\n   # indented comment\n\
         {stale_line}\n\
         {warm_line}\n\
         {no_reason_line}\n\
         \t{k_tab}\tfp=8899aabbccddeeff\tended the compiler\n\
         8899aabbccddeeff {k_fp_first} legacy fp-first\n\
         {k_legacy} legacy crash\n\
         {k_bare}\n\
         manual-skip-key reason\n\
         {k_bad_tag} fp=nothex reason\n"
    );

    assert_eq!(
        parse_bad_keys(&text, "8899aabbccddeeff"),
        HashSet::from([
            k_warm,
            k_no_reason,
            k_tab,
            k_fp_first,
            k_legacy.clone(),
            k_bare.clone(),
            "manual-skip-key".to_owned(),
            k_bad_tag.clone(),
        ])
    );
    assert_eq!(
        parse_bad_keys(&text, "0011223344556677"),
        HashSet::from([
            k_stale,
            k_legacy.clone(),
            k_bare.clone(),
            "manual-skip-key".to_owned(),
            k_bad_tag.clone(),
        ])
    );
    assert_eq!(
        parse_bad_keys(&text, "ffffffffffffffff"),
        HashSet::from([k_legacy, k_bare, "manual-skip-key".to_owned(), k_bad_tag,])
    );
}

#[test]
fn a_warm_bad_line_cut_off_mid_write_does_not_swallow_the_next() {
    let path = std::env::temp_dir().join(format!("palmline-warm-bad-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let fp = "8899aabbccddeeff";
    let (cut, listed, after) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));

    // The first line of a new file has nothing before it.
    append_line(&path, &strike_line(&listed, fp, "[ps]")).unwrap();
    let first = std::fs::read_to_string(&path).unwrap();
    assert_eq!(first, format!("{}\n", strike_line(&listed, fp, "[ps]")));

    // A strike cut off before its line's end, then two entries: each must
    // stand on a line of its own, not be joined onto the cut comment.
    std::fs::write(&path, format!("{first}# strike {cut} fp=8899")).unwrap();
    append_line(&path, &format_bad_entry(&listed, fp, "ended the compiler in two runs")).unwrap();
    append_line(&path, &format_bad_entry(&after, fp, "ended the compiler in two runs")).unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(parse_bad_keys(&text, fp), HashSet::from([listed.clone(), after]));
    assert!(has_strike(&text, &listed, fp));
    assert!(!has_strike(&text, &cut, fp));
    assert_eq!(text.lines().count(), 4, "no empty line is left between entries: {text:?}");
}

#[test]
fn warm_fingerprint_is_stable_and_versioned() {
    let a = warm_fingerprint();
    let b = warm_fingerprint();
    assert_eq!(a.len(), 16);
    assert!(is_hex(&a, 16));
    assert_eq!(a, b);
}

#[test]
fn a_first_compiler_crash_is_a_strike_that_leaves_nothing_out() {
    let key = "0123456789abcdef0123456789abcdef";
    let fp = "8899aabbccddeeff";
    let strike = strike_line(key, fp, "[\"aa\", \"bb\"]");
    // A strike alone quarantines nothing, for this reader and older ones.
    assert!(parse_bad_keys(&strike, fp).is_empty());
    assert!(has_strike(&strike, key, fp));
    // Another fingerprint or key: not the same strike.
    assert!(!has_strike(&strike, key, "0011223344556677"));
    assert!(!has_strike(&strike, "ffffffffffffffffffffffffffffffff", fp));
    // The second crash's entry, with the strike before it, lists the key.
    let both = format!("{strike}\n{}\n", format_bad_entry(key, fp, "ended the compiler in two runs"));
    assert_eq!(parse_bad_keys(&both, fp), HashSet::from([key.to_owned()]));
}

/// A device removal after the driver faulted making a pipeline: a strike for that one first, an
/// entry when it was struck before under the same fingerprint (a fault or a compiler crash).
#[test]
fn a_pipeline_the_driver_faulted_making_is_struck_then_left_out() {
    let key = "4bcf1876a1e6ad513b11de8b495e6abc";
    let fp = "8899aabbccddeeff";
    let at = "igc-default64.dll+0x79341f";
    let what = "4bcf1876a1e6ad51 [vertex 0260409b066ffdbe, pixel 3035313d3adefa69]";
    let first = fault_note("", key, fp, at, what);
    assert!(first.starts_with('#'), "{first}");
    assert!(first.contains("the driver faulted making it at igc-default64.dll+0x79341f"), "{first}");
    assert!(parse_bad_keys(&first, fp).is_empty());
    assert!(has_strike(&first, key, fp));
    // The second, in a later run: an entry.
    let second = fault_note(&first, key, fp, at, what);
    assert!(!second.starts_with('#'), "{second}");
    let both = format!("{first}\n{second}\n");
    assert_eq!(parse_bad_keys(&both, fp), HashSet::from([key.to_owned()]));
    // A translator or driver update tries it again.
    assert!(parse_bad_keys(&both, "0011223344556677").is_empty());
    // A compiler crash's strike counts as one too.
    let crashed = strike_line(key, fp, "[\"aa\"]");
    assert!(!fault_note(&crashed, key, fp, at, what).starts_with('#'));
    // Another pipeline's strike does not.
    assert!(fault_note(&strike_line("ffffffffffffffffffffffffffffffff", fp, "[]"), key, fp, at, what).starts_with('#'));
}

    /// The host code is let go as the guard pauses, and again at each of
    /// the progress thread's samples while it stays paused; a pipeline's own
    /// refresh while paused asks nothing more, and a resume asks nothing.
    #[test]
    fn host_code_is_let_go_again_at_each_sample_while_the_guard_stays_paused() {
        const GIB: u64 = 1 << 30;
        let low = AtomicBool::new(false);
        let evict_asked = AtomicBool::new(false);

        assert_eq!(update_drawn_commit_guard_state(8 * GIB, &low, &evict_asked, true), None);
        assert!(!low.load(Ordering::Relaxed));
        assert!(!evict_asked.load(Ordering::Relaxed));

        // The pause, seen by a pipeline's refresh: asked at once.
        assert_eq!(update_drawn_commit_guard_state(3 * GIB, &low, &evict_asked, false), Some(true));
        assert!(low.load(Ordering::Relaxed));
        assert!(evict_asked.swap(false, Ordering::Relaxed));

        // Another refresh while paused: not again.
        assert_eq!(update_drawn_commit_guard_state(3 * GIB, &low, &evict_asked, false), None);
        assert!(!evict_asked.load(Ordering::Relaxed));

        // The progress thread's samples while paused, under the floor and in
        // the band between 4 and 6 GiB: asked each time.
        assert_eq!(update_drawn_commit_guard_state(3 * GIB, &low, &evict_asked, true), None);
        assert!(evict_asked.swap(false, Ordering::Relaxed));
        assert_eq!(update_drawn_commit_guard_state(5 * GIB, &low, &evict_asked, true), None);
        assert!(low.load(Ordering::Relaxed));
        assert!(evict_asked.swap(false, Ordering::Relaxed));

        // The samples go on while paused, retention switches off or not.
        assert!(commit_sample_wanted(false, false, low.load(Ordering::Relaxed)));

        // Back at 6 GiB: resumed, nothing asked.
        assert_eq!(update_drawn_commit_guard_state(6 * GIB, &low, &evict_asked, true), Some(false));
        assert!(!low.load(Ordering::Relaxed));
        assert!(!evict_asked.load(Ordering::Relaxed));
    }

    #[test]
    pub(super) fn the_commit_pause_ends_once_headroom_is_back_above_the_band() {
        const GIB: u64 = 1 << 30;
        // Running: pauses below 4 GiB only.
        assert!(!drawn_commit_paused(false, 5 * GIB));
        assert!(!drawn_commit_paused(false, 4 * GIB));
        assert!(drawn_commit_paused(false, 4 * GIB - 1));
        // Paused: stays paused inside the band, resumes from 6 GiB.
        assert!(drawn_commit_paused(true, 2 * GIB));
        assert!(drawn_commit_paused(true, 5 * GIB));
        assert!(drawn_commit_paused(true, 6 * GIB - 1));
        assert!(!drawn_commit_paused(true, 6 * GIB));
        assert!(!drawn_commit_paused(true, 16 * GIB));

        // #2446's run: one sample at 2.6 GiB, then the page file grows.
        let mut paused = false;
        let mut seen = Vec::new();
        for headroom_mib in [9000u64, 2696, 3500, 5000, 7000, 7500, 4500, 3000] {
            paused = drawn_commit_paused(paused, headroom_mib << 20);
            seen.push(paused);
        }
        assert_eq!(seen, [false, true, true, true, false, false, false, true]);
    }

    #[test]
    pub(super) fn quad_mask_variants_skip_wait_budget_and_same_frame_retries_skip_in_flight() {
        let b = Some(Duration::from_millis(8));
        // With PALMLINE_QUAD_VARIANT_WAIT=1, an unset budget keeps the default path.
        for lasting in [false, true] {
            for is_quad in [false, true] {
                for dropped_frame in [u64::MAX, 10, 11] {
                    assert_eq!(
                        budgeted_wait(lasting, is_quad, dropped_frame, 11, None, true),
                        BudgetedWait::DefaultPath
                    );
                }
            }
        }
        // Lasting pipelines always keep the default wait path.
        for is_quad in [false, true] {
            for dropped_frame in [u64::MAX, 10, 11] {
                assert_eq!(
                    budgeted_wait(true, is_quad, dropped_frame, 11, b, true),
                    BudgetedWait::DefaultPath
                );
            }
        }
        // Non-lasting quad_mask variants skip spending wait budget immediately (#1277).
        assert_eq!(budgeted_wait(false, true, u64::MAX, 10, b, true), BudgetedWait::SkipQuadVariant);
        assert_eq!(budgeted_wait(false, true, 10, 10, b, true), BudgetedWait::SkipQuadVariant);
        assert_eq!(budgeted_wait(false, true, 10, 11, b, true), BudgetedWait::SkipQuadVariant);
        // Normal non-lasting pipelines spend budget on first miss, skip repeats in the
        // same frame (and 1-frame stale reads across ORIGIN), and fall back to DefaultPath
        // on strictly later frames to preserve Issue #335 cross-frame protection.
        assert_eq!(
            budgeted_wait(false, false, u64::MAX, 10, b, true),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
        assert_eq!(budgeted_wait(false, false, 10, 10, b, true), BudgetedWait::SkipInFlight);
        assert_eq!(budgeted_wait(false, false, 11, 10, b, true), BudgetedWait::SkipInFlight);
        assert_eq!(budgeted_wait(false, false, 10, 11, b, true), BudgetedWait::DefaultPath);
    }

/// The drawn pipelines and the hold's quad mask variants share one rule:
/// kept only under the commit guard and while the card has room, the card
/// asked only when the rest holds.
#[test]
fn startup_groups_stop_together_at_the_card_ceiling() {
    use crate::pipeline::make::residency::kept_at_start;
    assert!(kept_at_start(true, false, || true));
    assert!(!kept_at_start(true, false, || false), "the card's ceiling stops it");
    assert!(!kept_at_start(true, true, || panic!("the commit guard decides first")));
    assert!(!kept_at_start(false, false, || panic!("not wanted: the card is not asked")));
}

#[test]
fn quad_mask_variants_stay_resident_only_while_commit_headroom_holds() {
    assert!(keeps_quad_variant(true, false));
    // Low Windows commit headroom pauses their retention, as the drawn pipelines'.
    assert!(!keeps_quad_variant(true, true));
    assert!(!keeps_quad_variant(false, false));
    assert!(!keeps_quad_variant(false, true));
}

    #[test]
    fn quad_mask_variants_are_not_waited_for_by_default() {
        let b = Some(Duration::from_millis(8));
        for budget in [None, b] {
            for dropped_frame in [u64::MAX, 10, 11] {
                assert_eq!(
                    budgeted_wait(false, true, dropped_frame, 11, budget, false),
                    BudgetedWait::SkipQuadVariant
                );
                // A lasting variant (a bake target) keeps the default wait.
                assert_eq!(
                    budgeted_wait(true, true, dropped_frame, 11, budget, false),
                    BudgetedWait::DefaultPath
                );
            }
        }
        // Other pipelines are unchanged by it.
        assert_eq!(budgeted_wait(false, false, u64::MAX, 10, None, false), BudgetedWait::DefaultPath);
        assert_eq!(budgeted_wait(true, false, u64::MAX, 10, None, false), BudgetedWait::DefaultPath);
        assert_eq!(
            budgeted_wait(false, false, u64::MAX, 10, b, false),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
    }

    #[test]
    fn blocked_time_counts_the_whole_wait_past_the_frame_budget() {
        // A title thread making a pipeline itself does not stop at `left`:
        // the counter keeps the compile past the budget, which the clamped
        // value used for the give-back would drop.
        static SPENT: Mutex<FrameSpent> = Mutex::new((None, Duration::ZERO));
        // The wait is counted for the stats line too.
        let _waits = super::testing::counted_waits();
        let before = BLOCKED_US.load(Ordering::Relaxed);
        run_with_frame_budget(&SPENT, Duration::from_millis(2), 42, |left| {
            assert!(left <= Duration::from_millis(2));
            std::thread::sleep(Duration::from_millis(20));
        });
        let added = BLOCKED_US.load(Ordering::Relaxed).saturating_sub(before);
        assert!(added >= 10_000, "only {added} us of a >=20 ms wait counted");
    }

    #[test]
    pub(super) fn a_thread_still_on_an_older_frame_takes_none_of_a_newer_frames_budget() {
        let budget = Duration::from_millis(500);
        let spent: Mutex<FrameSpent> = Mutex::new((None, Duration::ZERO));
        // Frame 11 waits and uses nearly nothing: all but that is given back.
        let mut ran = 0;
        run_with_frame_budget(&spent, budget, 11, |left| {
            assert_eq!(left, budget);
            ran += 1;
        });
        let after_11 = *spent.lock().unwrap();
        assert_eq!(after_11.0, Some(11));
        assert!(after_11.1 < budget);
        // A late thread of frame 10 gets no wait and leaves frame 11's
        // count as it is (it used to reset it and wait a whole budget).
        run_with_frame_budget(&spent, budget, 10, |_| ran += 1);
        assert_eq!(ran, 1, "the older frame waited");
        assert_eq!(*spent.lock().unwrap(), after_11);
        // Frame 11 goes on with what it has left, not a fresh budget.
        run_with_frame_budget(&spent, budget, 11, |left| {
            assert_eq!(left, budget - after_11.1);
            ran += 1;
        });
        assert_eq!(ran, 2);
        // A newer frame begins with a whole budget.
        run_with_frame_budget(&spent, budget, 12, |left| {
            assert_eq!(left, budget);
            ran += 1;
        });
        assert_eq!(ran, 3);
        assert_eq!(spent.lock().unwrap().0, Some(12));
    }

    #[test]
    pub(super) fn a_frame_whose_budget_is_taken_gives_a_second_thread_nothing() {
        let budget = Duration::from_millis(500);
        let spent: Mutex<FrameSpent> = Mutex::new((None, Duration::ZERO));
        // While one thread waits with the whole budget, another of the same
        // frame finds none left and does not wait.
        run_with_frame_budget(&spent, budget, 7, |left| {
            assert_eq!(left, budget);
            run_with_frame_budget(&spent, budget, 7, |_| panic!("a second budget in one frame"));
        });
    }

#[test]
fn boost_targets_only_a_worker_making_a_pipeline_not_yet_made() {
    // No worker (queued, or a title thread makes it).
    assert_eq!(boost_target(0, false), None);
    assert_eq!(boost_target(1, false), Some(0));
    assert_eq!(boost_target(BOOSTABLE as u32, false), Some(BOOSTABLE - 1));
    // Made already: nothing to wait for.
    assert_eq!(boost_target(3, true), None);
    // Past the handles kept: left at its own priority.
    assert_eq!(boost_target(BOOSTABLE as u32 + 1, false), None);
    assert_eq!(boost_target(u32::MAX, false), None);
}

/// One worker's lock and mark ([`PRIORITY_LOCKS`], [`BOOSTED`]).
fn priority_slot() -> (Mutex<()>, AtomicU8) {
    (Mutex::new(()), AtomicU8::new(BOOST_NONE))
}

/// Runs `f` on another thread while `lock` is held here: what it
/// returned, or `None` if it waited for the lock (5 s).
fn without_lock<T: Send>(lock: &Mutex<()>, f: impl FnOnce() -> T + Send) -> Option<T> {
    let held = lock.lock().unwrap();
    std::thread::scope(|s| {
        let (sent, got) = std::sync::mpsc::channel();
        s.spawn(move || {
            let _ = sent.send(f());
        });
        let got = got.recv_timeout(Duration::from_secs(5)).ok();
        drop(held);
        got
    })
}

#[test]
fn boost_is_raised_once_and_only_the_worker_sets_itself_back() {
    let (lock, mark) = priority_slot();
    // Not raised, and at the priority it knows: the worker keeps it,
    // without taking its lock.
    assert_eq!(without_lock(&lock, || after_made(&lock, &mark, Some(false))), Some(Some(false)));
    let kept = without_lock(&lock, || set_own_priority(&lock, &mark, Some(false), false, |_| panic!("kept")));
    assert_eq!(kept, Some(Some(false)));
    // The first waiter raises it; later ones find it marked, and leave
    // it without taking the lock.
    let mut raises = 0;
    assert!(raise_marked(&lock, &mark, || true, || {
        raises += 1;
        true
    }));
    assert_eq!(raises, 1);
    let later = without_lock(&lock, || raise_marked(&lock, &mark, || true, || panic!("raised already")));
    assert_eq!(later, Some(false));
    // Raised: the worker does not set itself back over it...
    assert_eq!(set_own_priority(&lock, &mark, None, false, |_| panic!("raised by a waiter")), None);
    // ...until done with the pipeline: forgotten, so set again before
    // the next, and only once.
    assert_eq!(after_made(&lock, &mark, Some(false)), None);
    assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);
    assert_eq!(after_made(&lock, &mark, Some(false)), Some(false));
    let mut set = Vec::new();
    assert_eq!(set_own_priority(&lock, &mark, None, false, |normal| set.push(normal)), Some(false));
    assert_eq!(set, [false]);
    // A raise that fails (the thread is gone) leaves it unmarked.
    assert!(!raise_marked(&lock, &mark, || true, || false));
    assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);
}

/// Each place the worker's finishing can fall around a waiter's raise:
/// the raise is made at most once (`raise` is `FnOnce`), never retried,
/// and never left on a worker that no longer knows it is raised.
#[test]
fn a_raise_never_retries_or_outlasts_the_pipeline_it_was_for() {
    let id = worker_id(0);
    let still = |maker: &AtomicU32| boost_target(maker.load(Ordering::SeqCst), false) == Some(0);

    // Finished before the waiter took the lock: no raise, no mark.
    let (lock, mark) = priority_slot();
    let maker = AtomicU32::new(id);
    drop(Making::new(&maker, id));
    assert!(!raise_marked(&lock, &mark, || still(&maker), || panic!("no raise for a pipeline given up")));
    assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);

    // Finished between the waiter's mark and its look: the worker sees
    // the mark and waits for the lock; the look sees the pipeline given
    // up, so no raise, and the mark is taken back before the worker
    // gets the lock. The worker keeps the priority it knows.
    let (lock, mark) = priority_slot();
    let maker = AtomicU32::new(id);
    let (did, after) = std::thread::scope(|s| {
        let mut worker = None;
        let did = raise_marked(
            &lock,
            &mark,
            || {
                assert_eq!(mark.load(Ordering::SeqCst), BOOST_CHECKING, "checking before the look");
                assert!(lock.try_lock().is_err(), "looked at under the lock");
                drop(Making::new(&maker, id));
                worker = Some(s.spawn(|| after_made(&lock, &mark, Some(false))));
                still(&maker)
            },
            || panic!("no raise for a pipeline given up"),
        );
        (did, worker.unwrap().join().unwrap())
    });
    assert_eq!((did, after), (false, Some(false)));
    assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);

    // Finished during the raise: the worker waits for the lock, then
    // clears the mark and forgets its priority, so it sets itself back
    // before its next pipeline. Raised once.
    let (lock, mark) = priority_slot();
    let maker = AtomicU32::new(id);
    let mut raises = 0;
    let (did, after) = std::thread::scope(|s| {
        let mut worker = None;
        let did = raise_marked(&lock, &mark, || still(&maker), || {
            raises += 1;
            drop(Making::new(&maker, id));
            worker = Some(s.spawn(|| after_made(&lock, &mark, Some(false))));
            true
        });
        (did, worker.unwrap().join().unwrap())
    });
    assert_eq!((did, after, raises), (true, None, 1));
    assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE);

    // The worker setting itself below normal for a pipeline while a
    // waiter raises it for that pipeline: whichever takes the lock
    // first, it ends raised and marked.
    for worker_first in [true, false] {
        let (lock, mark) = priority_slot();
        let normal = AtomicBool::new(true);
        let set = |n: bool| normal.store(n, Ordering::SeqCst);
        let raise = || {
            normal.store(true, Ordering::SeqCst);
            true
        };
        let raised = if worker_first {
            let raised = set_own_priority(&lock, &mark, None, false, set);
            assert!(raise_marked(&lock, &mark, || true, raise));
            raised
        } else {
            assert!(raise_marked(&lock, &mark, || true, raise));
            set_own_priority(&lock, &mark, None, false, set)
        };
        assert!(
            normal.load(Ordering::SeqCst) && mark.load(Ordering::SeqCst) == BOOST_RAISED,
            "worker_first={worker_first}"
        );
        // Set back after that pipeline.
        assert_eq!(after_made(&lock, &mark, raised), None);
        assert_eq!(set_own_priority(&lock, &mark, None, false, set), Some(false));
        assert!(!normal.load(Ordering::SeqCst));
    }
}

/// A stale waiter provisionally checking a finished pipeline must not make
/// a concurrent live waiter (or `boost_on_pop`) skip raising the worker for
/// its new pipeline on the lock-free fast path.
#[test]
fn a_stale_waiter_checking_does_not_skip_a_live_waiter() {
    let (lock, mark) = priority_slot();
    let raises = AtomicU64::new(0);
    let (in_check_tx, in_check_rx) = std::sync::mpsc::channel();
    let (live_entered_tx, live_entered_rx) = std::sync::mpsc::channel();
    let (live_done_tx, live_done_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (stale_did, live_did) = std::thread::scope(|s| {
        let (lock, mark, raises) = (&lock, &mark, &raises);
        let stale = s.spawn(move || {
            raise_marked(
                lock,
                mark,
                || {
                    in_check_tx.send(()).unwrap();
                    let _ = release_rx.recv_timeout(Duration::from_secs(5));
                    false
                },
                || panic!("stale waiter must not raise"),
            )
        });
        in_check_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(mark.load(Ordering::SeqCst), BOOST_CHECKING);
        let live = s.spawn(move || {
            live_entered_tx.send(()).unwrap();
            let did = raise_marked(
                lock,
                mark,
                || true,
                || {
                    raises.fetch_add(1, Ordering::SeqCst);
                    true
                },
            );
            let _ = live_done_tx.send(did);
            did
        });
        live_entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // While `stale` holds `lock` with `mark == BOOST_CHECKING`, `live` must wait on
        // `lock` rather than returning `false` on the lock-free fast path.
        assert_eq!(
            live_done_rx.recv_timeout(Duration::from_millis(30)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "live waiter returned early while stale waiter held BOOST_CHECKING"
        );
        release_tx.send(()).unwrap();
        let live_did = live_done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(live.join().unwrap(), live_did);
        (stale.join().unwrap(), live_did)
    });
    assert!(!stale_did);
    assert!(live_did, "live waiter must raise once stale waiter rolls back");
    assert_eq!(raises.load(Ordering::SeqCst), 1);
}

/// A worker making pipelines one after another against a waiter that
/// raises it all the time: while it makes one, it is marked or at the
/// priority it knows (a raise it does not know of would be kept for
/// good); and once nothing raises it, it is back below normal.
#[test]
fn raises_and_set_backs_on_one_worker_never_leave_it_raised() {
    let (lock, mark) = priority_slot();
    let maker = AtomicU32::new(0);
    let normal = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    let raises = AtomicU64::new(0);
    let started = std::sync::Barrier::new(2);
    let id = worker_id(0);
    let raised = std::thread::scope(|s| {
        let waiter = s.spawn(|| {
            started.wait();
            while !stop.load(Ordering::SeqCst) {
                let target = || boost_target(maker.load(Ordering::SeqCst), false);
                if target() == Some(0)
                    && raise_marked(&lock, &mark, || target() == Some(0), || {
                        normal.store(true, Ordering::SeqCst);
                        true
                    })
                {
                    raises.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        started.wait();
        let mut raised = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut iter = 0u32;
        while iter < 20_000 || (raises.load(Ordering::Relaxed) == 0 && Instant::now() < deadline) {
            maker.store(id, Ordering::Release);
            raised = set_own_priority(&lock, &mark, raised, false, |n| normal.store(n, Ordering::SeqCst));
            {
                let _making = Making::new(&maker, id);
                if iter >= 20_000 && raises.load(Ordering::Relaxed) == 0 {
                    std::thread::yield_now();
                }
                let _held = lock.lock().unwrap();
                assert!(
                    mark.load(Ordering::SeqCst) == BOOST_RAISED || raised == Some(normal.load(Ordering::SeqCst)),
                    "raised without the worker knowing it"
                );
            }
            raised = after_made(&lock, &mark, raised);
            iter += 1;
        }
        stop.store(true, Ordering::SeqCst);
        waiter.join().unwrap();
        assert!(raises.load(Ordering::Relaxed) > 0, "the waiter raised it at least once");
        raised
    });
    assert_eq!(mark.load(Ordering::SeqCst), BOOST_NONE, "no mark outlasts the last pipeline");
    set_own_priority(&lock, &mark, raised, false, |n| normal.store(n, Ordering::SeqCst));
    assert!(!normal.load(Ordering::SeqCst), "back below normal");
}

/// A waiter that looked at the maker of the pipeline it waits for, but
/// takes the worker's lock only after that worker finished it or gave
/// it up to another: it leaves the worker as it is.
#[test]
fn a_waiter_leaves_a_worker_that_finished_or_gave_up_its_pipeline() {
    let locks = [const { Mutex::new(()) }; 4];
    let marks = [const { AtomicU8::new(BOOST_NONE) }; 4];
    for switched in [false, true] {
        let p = pending("pixel", "awaited");
        p.maker.store(worker_id(2), Ordering::Release);
        let raised = Mutex::new(Vec::new());
        let did = std::thread::scope(|s| {
            let held = locks[2].lock().unwrap();
            let waiter = s.spawn(|| {
                boost_maker_in(&p, &locks, &marks, |i| {
                    raised.lock().unwrap().push(i);
                    true
                })
            });
            // Time for the waiter to look and wait for the lock; one that
            // looks later finds the same and leaves worker 2 as well.
            std::thread::sleep(Duration::from_millis(20));
            if switched {
                // Released unasked, asked for and taken by worker 3
                // before worker 2's guard drops.
                let _making = Making::new(&p.maker, worker_id(2));
                p.maker.store(worker_id(3), Ordering::Release);
            } else {
                let _ = p.made.set(None);
                drop(Making::new(&p.maker, worker_id(2)));
            }
            drop(held);
            waiter.join().unwrap()
        });
        let raised = raised.into_inner().unwrap();
        assert_eq!(marks[2].load(Ordering::SeqCst), BOOST_NONE, "switched={switched}: worker 2 not raised");
        // A waiter that looked after the switch raises worker 3, which makes `p` now.
        assert!(raised.iter().all(|&i| switched && i == 3), "switched={switched}: {raised:?}");
        assert_eq!(did, !raised.is_empty());
        assert_eq!(p.maker.load(Ordering::Acquire), if switched { worker_id(3) } else { 0 });
        marks.iter().for_each(|m| m.store(BOOST_NONE, Ordering::SeqCst));
    }
    // Made before the first look: nothing to raise.
    let p = pending("pixel", "made");
    p.maker.store(worker_id(1), Ordering::Release);
    let _ = p.made.set(None);
    assert!(!boost_maker_in(&p, &locks, &marks, |_| panic!("made already")));
    // Past the slots: never raised.
    let past = pending("pixel", "past the slots");
    past.maker.store(worker_id(9), Ordering::Release);
    assert!(!boost_maker_in(&past, &locks, &marks, |_| panic!("no slot, no raise")));
}

/// A pipeline a draw asked for while it was still queued: a thread that
/// waited for it from then (`wait_budgeted`, [`until_made`]) found no
/// maker to raise, and might not wake again before it is made. The
/// worker that takes it raises itself, once; the waiter then leaves it.
#[test]
fn a_worker_raises_itself_for_a_pipeline_asked_for_before_it_took_it() {
    let locks = [const { Mutex::new(()) }; 4];
    let boosted = [const { AtomicU8::new(BOOST_NONE) }; 4];
    let mut queue = Queue::new();
    let [asked, unasked] = [pending("pixel", "asked"), pending("vertex", "unasked")];
    // As `ready` does: the ask is marked, then the pipeline queued.
    asked.asked.store(7, Ordering::Relaxed);
    assert_eq!(queue.push(&unasked, QUEUED), Some(true));
    assert_eq!(queue.push(&asked, REQUESTED), Some(true));
    // A waiter now finds no maker.
    assert_eq!(boost_target(asked.maker.load(Ordering::Acquire), false), None);

    let first = queue.pop(2).unwrap();
    assert!(Arc::ptr_eq(&first, &asked));
    let mut raises = 0;
    assert!(
        boost_on_pop(&locks[2], &boosted[2], &first, || {
            raises += 1;
            true
        }),
        "raised at the pop"
    );
    assert_eq!(raises, 1);
    assert_eq!(boosted[2].load(Ordering::SeqCst), BOOST_RAISED);
    // The waiter's next look finds it raised already, and leaves it.
    assert_eq!(boost_target(first.maker.load(Ordering::Acquire), false), Some(2));
    assert!(!boost_maker_in(&first, &locks, &boosted, |_| panic!("raised already")));
    // Set back after it, as after a waiter's raise.
    assert_eq!(after_made(&locks[2], &boosted[2], Some(false)), None);
    assert_eq!(boosted[2].load(Ordering::SeqCst), BOOST_NONE);

    // One nothing asked for keeps the worker where it is.
    let second = queue.pop(1).unwrap();
    assert!(Arc::ptr_eq(&second, &unasked));
    assert!(!boost_on_pop(&locks[1], &boosted[1], &second, || panic!("not asked for")));
    assert_eq!(boosted[1].load(Ordering::SeqCst), BOOST_NONE);
}

/// On AMD under Windows only unasked graphics pipelines made for their blob
/// are left for their first draw; a preload run, compute pipelines and quad
/// mask variants keep their warm-up, and no other card skips any.
#[test]
fn amd_skips_only_unasked_graphics_pipelines_made_for_their_blob() {
    assert!(skips_blob_only_on_amd(true, false, false, true, false));
    assert!(!skips_blob_only_on_amd(true, false, false, false, false));
    assert!(!skips_blob_only_on_amd(true, false, false, true, true));
    assert!(!skips_blob_only_on_amd(true, true, false, true, false));
    assert!(!skips_blob_only_on_amd(true, false, true, true, false));
    for compute in [false, true] {
        for quad in [false, true] {
            for warming in [false, true] {
                for preload in [false, true] {
                    assert!(!skips_blob_only_on_amd(false, compute, quad, warming, preload));
                }
            }
        }
    }
    // The switch: on unless an off word.
    assert!(amd_skip_unasked_wanted(None));
    assert!(amd_skip_unasked_wanted(Some(true)));
    assert!(!amd_skip_unasked_wanted(Some(false)));
}

/// The warm manifest passes a pipeline over for its blob (`warming`
/// decided while nothing had asked for it); a draw that asks before it is
/// released makes the release refuse, and the pipeline is made, not left
/// unmade for the draw waiting for it.
#[test]
fn a_pipeline_the_manifest_passes_over_is_made_if_a_draw_asks_meanwhile() {
    let p = pending("pixel", "warm");
    let warming = p.needs_blob_only(false);
    assert!(warming);
    let skip = super::super::manifest::warm_decision(super::super::manifest::Mode::On, warming, true, true)
        == super::super::manifest::Warm::Skip;
    assert!(skip);
    // A draw asks after the decision ([`ready`]).
    p.asked.store(3, Ordering::Relaxed);
    let made = warm_or_make(
        skip,
        || panic!("passed over undescribed"),
        || p.release_if_unasked(false),
        || Some("host pipeline"),
    );
    assert_eq!(made, Some(Some("host pipeline")));
    assert!(!p.warmed.load(Ordering::Relaxed), "not released");

    // The AMD blob-only skip goes through the same release: a draw racing the
    // skip still gets a live pipeline on the host path.
    let amd_skip = skips_blob_only_on_amd(true, false, false, true, false);
    assert!(amd_skip);
    let amd = pending("pixel", "AMD skip raced by draw");
    let made = warm_or_make(
        amd_skip,
        || panic!("the AMD skip describes no blob-only pipeline"),
        || {
            amd.asked.store(4, Ordering::Relaxed);
            amd.release_if_unasked(false)
        },
        || Some("host pipeline"),
    );
    assert_eq!(made, Some(Some("host pipeline")));
    assert!(!amd.warmed.load(Ordering::Relaxed), "the racing draw prevents the release");

    // Nothing asked: released, nothing made.
    let q = pending("pixel", "warm unasked");
    let made = warm_or_make(true, || panic!("undescribed"), || q.release_if_unasked(false), || -> Option<&str> {
        panic!("not made")
    });
    assert_eq!(made, None);
    assert!(q.warmed.load(Ordering::Relaxed));
    assert_eq!(q.queue_state.load(Ordering::Relaxed), NOT_QUEUED);

    // Passed over for its blob on disk without the manifest: the same.
    let r = pending("pixel", "on disk");
    let made = warm_or_make(
        false,
        || {
            r.asked.store(4, Ordering::Relaxed);
            (None, true)
        },
        || r.release_if_unasked(false),
        || Some("host pipeline"),
    );
    assert_eq!(made, Some(Some("host pipeline")));
    // Made or refused without being passed over: as described.
    assert_eq!(warm_or_make(false, || (Some(1), false), || panic!("no release"), || panic!("no remake")), Some(Some(1)));
    assert_eq!(warm_or_make(false, || (None::<u8>, false), || panic!("no release"), || panic!("no remake")), Some(None));
}

/// A pipeline passed over counts as passed over (and as skipped by the
/// manifest, if it was) only once released: refused because a draw asked
/// meanwhile, it is made after all and counted by neither.
#[test]
fn a_pipeline_passed_over_is_counted_only_once_released() {
    for (skip, released, expected) in [
        (true, true, (true, true)),
        (false, true, (true, false)),
        (true, false, (false, false)),
        (false, false, (false, false)),
    ] {
        assert_eq!(passed_over_counted(skip, released), expected, "skip={skip} released={released}");
    }
    // Refused, then made: `warm_or_make` returns what it made, so
    // `Pending::make` never reaches the count.
    let p = pending("pixel", "refused then made");
    p.asked.store(1, Ordering::Relaxed);
    assert_eq!(warm_or_make(true, || panic!("undescribed"), || p.release_if_unasked(false), || Some(1)), Some(Some(1)));
}

/// One kept resident (the world's load, `PALMLINE_KEEP_WORLD_LOAD`, or any
/// other reason) is not made only for its blob, so the manifest never
/// passes it over unless the commit guard clears retention.
#[test]
fn a_kept_pipeline_is_never_passed_over_by_the_manifest() {
    use super::super::manifest::{Mode, Warm, warm_decision};
    let p = pending("pixel", "world load");
    p.world.store(true, Ordering::Relaxed);
    let kept = kept_under_commit_guard(p.world.load(Ordering::Relaxed), false);
    assert!(!p.needs_blob_only(kept));
    for mode in [Mode::Off, Mode::On, Mode::Verify] {
        assert_eq!(warm_decision(mode, p.needs_blob_only(kept), true, true), Warm::Normal, "{mode:?}");
    }
    let under_pressure = kept_under_commit_guard(p.world.load(Ordering::Relaxed), true);
    assert!(p.needs_blob_only(under_pressure));
    assert_eq!(warm_decision(Mode::On, p.needs_blob_only(under_pressure), true, true), Warm::Skip);
}

#[test]
fn a_popped_pipeline_names_its_worker_until_it_is_done() {
    let mut queue = Queue::new();
    let [v, c] = [pending("vertex", "v"), pending("compute", "c")];
    for p in [&v, &c] {
        assert_eq!(queue.push(p, QUEUED), Some(true));
    }
    assert_eq!(v.maker.load(Ordering::Acquire), 0);
    let first = queue.pop(3).unwrap();
    assert!(Arc::ptr_eq(&first, &c));
    assert_eq!(c.maker.load(Ordering::Acquire), 4);
    assert_eq!(boost_target(c.maker.load(Ordering::Acquire), false), Some(3));
    {
        let _making = Making::new(&c.maker, worker_id(3));
    }
    assert_eq!(c.maker.load(Ordering::Acquire), 0);
    // Cleared on a panic out of `make` too.
    let second = queue.pop(0).unwrap();
    assert_eq!(second.maker.load(Ordering::Acquire), worker_id(0));
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _making = Making::new(&second.maker, worker_id(0));
        panic!("make failed");
    }));
    assert!(unwound.is_err());
    assert_eq!(v.maker.load(Ordering::Acquire), 0);
}

/// A making that panics publishes its pipeline as not made, wakes the thread waiting for it,
/// and leaves the worker to take its next pipeline.
#[test]
fn a_panicked_making_wakes_its_waiter_and_the_worker_goes_on() {
    let p = pending("compute", "panicked");
    let next = pending("compute", "next");
    let next_made = Arc::new(AtomicBool::new(false));
    let (waiting_tx, waiting_rx) = std::sync::mpsc::channel();
    let waiter = {
        let p = p.clone();
        std::thread::spawn(move || {
            let (lock, done) = &waits::DONE;
            let held = lock.lock().unwrap_or_else(|e| e.into_inner());
            waiting_tx.send(()).unwrap();
            let held = done
                .wait_while(held, |_| p.made.get().is_none())
                .unwrap_or_else(|e| e.into_inner());
            drop(held);
            p.made.get().is_some()
        })
    };
    waiting_rx.recv().unwrap();
    let worker = {
        let p = p.clone();
        let next = next.clone();
        let next_made = next_made.clone();
        std::thread::spawn(move || {
            p.catch_make(|| std::panic::resume_unwind(Box::new("simulated pipeline panic")));
            next.catch_make(|| next_made.store(true, Ordering::Relaxed));
        })
    };
    assert!(waiter.join().unwrap(), "the panic's result did not reach the waiter");
    worker.join().unwrap();
    assert!(matches!(p.made.get(), Some(None)));
    assert!(next_made.load(Ordering::Relaxed), "the worker did not take its next pipeline");
}

/// A worker that released its pipeline unasked ([`Pending::release_if_unasked`])
/// can see it asked for, queued and taken by another worker before its
/// own guard drops: the guard leaves the new worker's id, so a thread
/// waiting for the pipeline raises the worker that makes it.
#[test]
fn a_departing_worker_clears_only_its_own_maker() {
    let mut queue = Queue::new();
    let p = pending("pixel", "released and taken again");
    assert_eq!(queue.push(&p, QUEUED), Some(true));
    let taken = queue.pop(2).unwrap();
    {
        let _making = Making::new(&taken.maker, worker_id(2));
        assert!(taken.release_if_unasked(false));
        taken.asked.store(5, Ordering::Relaxed);
        assert_eq!(queue.push(&taken, REQUESTED), Some(true));
        let again = queue.pop(5).unwrap();
        assert!(Arc::ptr_eq(&again, &taken));
    }
    assert_eq!(taken.maker.load(Ordering::Acquire), worker_id(5), "the successor's id is kept");
    assert_eq!(boost_target(taken.maker.load(Ordering::Acquire), false), Some(5));
    // The successor's own guard clears it.
    drop(Making::new(&taken.maker, worker_id(5)));
    assert_eq!(taken.maker.load(Ordering::Acquire), 0);
}

    #[test]
    pub(super) fn dropped_frame_state_transitions_across_same_and_next_frame() {
        let b = Some(Duration::from_millis(8));

        // 1. A pipeline that finishes within its budgeted wait keeps `NO_DROPPED_FRAME`.
        let fast = pending("vertex", "v_fast");
        let mut waited = 0usize;
        assert_eq!(
            run_budgeted_wait(
                fast.lasting(),
                fast.base.is_some(),
                &fast.dropped_frame,
                10,
                b,
                false,
                |_| waited += 1,
                || true,
            ),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
        assert_eq!(waited, 1);
        assert_eq!(fast.dropped_frame.load(Ordering::Acquire), NO_DROPPED_FRAME);

        // 2. First miss on frame 10 records `10`; same-frame repeat returns
        //    `SkipInFlight` without re-waiting; next frame escalates to
        //    `DefaultPath` (#335).
        let slow = pending("vertex", "v_slow");
        let mut wait_calls = 0usize;
        assert_eq!(
            run_budgeted_wait(
                slow.lasting(),
                slow.base.is_some(),
                &slow.dropped_frame,
                10,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
        assert_eq!(wait_calls, 1);
        assert_eq!(slow.dropped_frame.load(Ordering::Acquire), 10);

        // Same-frame repeat skips immediately (0 us, wait_fn not called).
        assert_eq!(
            run_budgeted_wait(
                slow.lasting(),
                slow.base.is_some(),
                &slow.dropped_frame,
                10,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::SkipInFlight
        );
        assert_eq!(wait_calls, 1);

        // Strictly later frame escalates to DefaultPath (#335).
        assert_eq!(
            run_budgeted_wait(
                slow.lasting(),
                slow.base.is_some(),
                &slow.dropped_frame,
                11,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::DefaultPath
        );
        assert_eq!(wait_calls, 1);

        // 3. Frame 0 transitions cleanly out of `NO_DROPPED_FRAME` without
        //    sentinel collision: repeat on 0 skips, frame 1 escalates.
        let zero = pending("vertex", "v_zero");
        let mut zero_waits = 0usize;
        assert_eq!(
            run_budgeted_wait(
                zero.lasting(),
                zero.base.is_some(),
                &zero.dropped_frame,
                0,
                b,
                false,
                |_| zero_waits += 1,
                || false,
            ),
            BudgetedWait::Wait(Duration::from_millis(8))
        );
        assert_eq!(zero_waits, 1);
        assert_eq!(zero.dropped_frame.load(Ordering::Acquire), 0);
        assert_eq!(
            run_budgeted_wait(
                zero.lasting(),
                zero.base.is_some(),
                &zero.dropped_frame,
                0,
                b,
                false,
                |_| zero_waits += 1,
                || false,
            ),
            BudgetedWait::SkipInFlight
        );
        assert_eq!(
            run_budgeted_wait(
                zero.lasting(),
                zero.base.is_some(),
                &zero.dropped_frame,
                1,
                b,
                false,
                |_| zero_waits += 1,
                || false,
            ),
            BudgetedWait::DefaultPath
        );
        assert_eq!(zero_waits, 1);
    }

    #[test]
    pub(super) fn out_of_order_budget_misses_preserve_latest_frame() {
        let b = Some(Duration::from_millis(8));

        // Scenario 1: later frame (12) drops first, then a delayed concurrent
        // miss from earlier frame (11) arrives second. The marker must keep 12
        // so repeats in frame 12 (and 11) still skip instead of escalating to
        // same-frame `DefaultPath`, while strictly later frame 13 retries.
        let p = pending("vertex", "v_race_12_11");
        record_budget_miss(&p.dropped_frame, 12);
        assert_eq!(p.dropped_frame.load(Ordering::Acquire), 12);
        record_budget_miss(&p.dropped_frame, 11);
        assert_eq!(p.dropped_frame.load(Ordering::Acquire), 12);

        let mut wait_calls = 0usize;
        assert_eq!(
            run_budgeted_wait(
                p.lasting(),
                p.base.is_some(),
                &p.dropped_frame,
                12,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::SkipInFlight
        );
        assert_eq!(
            run_budgeted_wait(
                p.lasting(),
                p.base.is_some(),
                &p.dropped_frame,
                11,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::SkipInFlight
        );
        assert_eq!(
            run_budgeted_wait(
                p.lasting(),
                p.base.is_some(),
                &p.dropped_frame,
                13,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::DefaultPath
        );
        assert_eq!(wait_calls, 0);

        // Scenario 2: frame 12 drops first, concurrent frame 13 drops next,
        // then a delayed frame 12 report arrives. The marker must advance to
        // and stay at 13 so frame 13 repeats still skip, while frame 14 retries.
        let q = pending("vertex", "v_race_12_13_12");
        record_budget_miss(&q.dropped_frame, 12);
        assert_eq!(q.dropped_frame.load(Ordering::Acquire), 12);
        record_budget_miss(&q.dropped_frame, 13);
        assert_eq!(q.dropped_frame.load(Ordering::Acquire), 13);
        record_budget_miss(&q.dropped_frame, 12);
        assert_eq!(q.dropped_frame.load(Ordering::Acquire), 13);

        assert_eq!(
            run_budgeted_wait(
                q.lasting(),
                q.base.is_some(),
                &q.dropped_frame,
                13,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::SkipInFlight
        );
        assert_eq!(
            run_budgeted_wait(
                q.lasting(),
                q.base.is_some(),
                &q.dropped_frame,
                12,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::SkipInFlight
        );
        assert_eq!(
            run_budgeted_wait(
                q.lasting(),
                q.base.is_some(),
                &q.dropped_frame,
                14,
                b,
                false,
                |_| wait_calls += 1,
                || false,
            ),
            BudgetedWait::DefaultPath
        );
        assert_eq!(wait_calls, 0);
    }

    #[test]
    pub(super) fn peek_returns_none_without_side_effects_on_cold_pipeline() {
        let p = pending("vertex", "v_cold");
        assert!(peek(&p).is_none());
        assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        assert_eq!(p.dropped_frame.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    pub(super) fn frame_budget_exhausts_within_frame_and_resets_next_frame() {
        let spent: Mutex<FrameSpent> = Mutex::new((None, Duration::ZERO));
        let budget = Duration::from_millis(8);
        let mut ran = 0usize;

        // First caller sleeps past the budget, exhausting frame 100.
        run_with_frame_budget(&spent, budget, 100, |left| {
            assert_eq!(left, budget);
            ran += 1;
            std::thread::sleep(Duration::from_millis(12));
        });
        assert_eq!(ran, 1);

        // Second caller in the same frame sees zero remaining budget and skips closure.
        run_with_frame_budget(&spent, budget, 100, |_| {
            ran += 1;
        });
        assert_eq!(ran, 1);

        // Concurrent caller while budget is held by another thread also skips immediately.
        {
            let mut guard = spent.lock().unwrap();
            *guard = (Some(101), budget);
        }
        run_with_frame_budget(&spent, budget, 101, |_| {
            ran += 1;
        });
        assert_eq!(ran, 1);

        // Next frame resets the shared budget cleanly.
        run_with_frame_budget(&spent, budget, 102, |left| {
            assert_eq!(left, budget);
            ran += 1;
        });
        assert_eq!(ran, 2);
    }

#[test]
fn workers_past_two_pause_while_memory_is_short() {
    use super::workers::{lower_known, parse_pipeline_memory_floor, pauses_for_memory};
    let floor = parse_pipeline_memory_floor(None);
    assert_eq!(floor, 1536 << 20);
    assert_eq!(parse_pipeline_memory_floor(Some(" 2048 ")), 2048 << 20);
    assert_eq!(parse_pipeline_memory_floor(Some("junk")), 1536 << 20);
    assert_eq!(parse_pipeline_memory_floor(Some("0")), 0);
    // A cold run's 850 MiB free: workers 2 and up wait, 0 and 1 go on.
    assert!(!pauses_for_memory(0, Some(850 << 20), floor));
    assert!(!pauses_for_memory(1, Some(850 << 20), floor));
    assert!(pauses_for_memory(2, Some(850 << 20), floor));
    assert!(pauses_for_memory(5, Some(850 << 20), floor));
    // Enough left, unknown, or no floor: all work.
    assert!(!pauses_for_memory(5, Some(4 << 30), floor));
    assert!(!pauses_for_memory(5, None, floor));
    assert!(!pauses_for_memory(5, Some(0), 0));
    // 3 GiB of RAM free but 908 MiB of commit headroom pauses them.
    let left = lower_known(Some(3 << 30), Some(908 << 20));
    assert_eq!(left, Some(908 << 20));
    assert!(pauses_for_memory(2, left, floor));
    assert_eq!(lower_known(None, Some(5)), Some(5));
    assert_eq!(lower_known(Some(7), None), Some(7));
    assert_eq!(lower_known(None, None), None);
}

/// unluckiestly/larp-amd-mix 64eb86eb: the compiler guard's faults.
#[test]
fn a_compiler_fault_is_one_inside_amdxc64_or_a_call_to_null_from_it() {
    let (base, end) = (0x7ff8_0000_0000u64, 0x7ff8_0100_0000u64);
    let unread = || -> u64 { panic!("the stack is read only for an execute at the first pages") };
    // A read or write at an instruction of the compiler.
    assert_eq!(compiler_fault_at(base + 0x1234, 0, 0x5000_0000, base, end, unread), Some(base + 0x1234));
    // Another module's access violation.
    assert_eq!(compiler_fault_at(0x1_4000_0000, 1, 0x5000_0000, base, end, unread), None);
    // `call rax` with rax 0 from the compiler: the return address is inside.
    assert_eq!(compiler_fault_at(0, 8, 0x5000_0000, base, end, || base + 0x63_0291), Some(base + 0x63_0291));
    // A call to null from elsewhere.
    assert_eq!(compiler_fault_at(0, 8, 0x5000_0000, base, end, || 0x1_4000_0000), None);
    // A read at the first pages from outside, or an unreadable stack pointer: not looked at.
    assert_eq!(compiler_fault_at(0x10, 0, 0x5000_0000, base, end, unread), None);
    assert_eq!(compiler_fault_at(0, 8, 0x5000_0004, base, end, unread), None);
    assert_eq!(compiler_fault_at(0, 8, 0x8000, base, end, unread), None);
}

/// The hold's last line says whether the start reused the blobs on disk.
#[test]
fn a_start_says_whether_it_reused_the_blobs() {
    use super::hold::start_kind;
    assert!(start_kind(0, 5000, 0).starts_with("reused: every"));
    assert!(start_kind(0, 0, 0).starts_with("none"));
    assert!(start_kind(900, 0, 100).starts_with("reused: a quarter"));
    // A quarter of what was made came from a blob: reused; less: not.
    assert!(start_kind(100, 0, 300).starts_with("reused"));
    assert!(start_kind(100, 0, 400).starts_with("not reused"));
    assert!(start_kind(0, 0, 1).starts_with("not reused"));
}

/// A worker lets a made pipeline go only if nothing asked for it and the
/// world's load did not mark it to keep while the commit guard is up: a
/// creation of the world's load that comes while it is being made keeps it.
#[test]
fn a_world_load_mark_keeps_a_pipeline_the_worker_would_let_go() {
    assert!(!release_refused(u64::MAX, false, false));
    assert!(!release_refused(u64::MAX, false, true));
    assert!(release_refused(u64::MAX, true, false), "marked by the world's load");
    assert!(!release_refused(u64::MAX, true, true), "commit guard down: let go");
    assert!(release_refused(7, false, false), "asked by a draw");
    assert!(release_refused(7, true, true));
}

/// A pipeline gives its world-load place back once, and only one that took
/// a place gives one back (one kept for a cold start's world holds none).
#[test]
fn a_world_load_place_is_given_back_once() {
    use crate::pipeline::make::world_load::return_world_place;
    let marked = AtomicU64::new(3);
    let placed = pending("vertex", "placed");
    placed.world_place.store(true, Ordering::Relaxed);
    placed.world.store(true, Ordering::Relaxed);
    return_world_place(&marked, &placed);
    assert_eq!(marked.load(Ordering::Relaxed), 2);
    assert!(!placed.world.load(Ordering::Relaxed));
    assert!(!placed.world_place.load(Ordering::Relaxed));
    return_world_place(&marked, &placed);
    assert_eq!(marked.load(Ordering::Relaxed), 2, "given back once");

    let cold = pending("vertex", "cold start");
    cold.world.store(true, Ordering::Relaxed);
    return_world_place(&marked, &cold);
    assert_eq!(marked.load(Ordering::Relaxed), 2);
    assert!(cold.world.load(Ordering::Relaxed), "kept for the cold start");
}

/// A pipeline already made takes no world-load place: nothing is left for
/// the place to keep.
#[test]
fn a_made_pipeline_takes_no_world_load_place() {
    use crate::pipeline::make::world_load::mark_for_world_load;
    let made = pending("vertex", "made already");
    assert!(made.made.set(None).is_ok());
    mark_for_world_load(&made);
    assert!(!made.world.load(Ordering::Relaxed));
    assert!(!made.world_place.load(Ordering::Relaxed));
}
