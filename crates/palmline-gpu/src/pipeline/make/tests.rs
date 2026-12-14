use super::*;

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
fn the_world_load_marks_at_most_its_cap_and_none_when_commit_is_low() {
    assert!(world_load_may_mark(0, false));
    assert!(world_load_may_mark(WORLD_LOAD_MAX - 1, false));
    assert!(!world_load_may_mark(WORLD_LOAD_MAX, false));
    assert!(!world_load_may_mark(0, true));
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
    assert!(in_world_load(true, false, false, ended, ended + 5_000));
    // No detour (no hook for this build, or not placed): never opens.
    assert!(!in_world_load(false, false, false, ended, ended + 5_000));
    // Still at the menu's hold, or the hold never ended.
    assert!(!in_world_load(true, true, false, ended, ended + 5_000));
    assert!(!in_world_load(true, false, false, 0, 5_000));
    // The render phases are built: closed.
    assert!(!in_world_load(true, false, true, ended, ended + 5_000));
    // Past the time limit: closed.
    assert!(in_world_load(true, false, false, ended, ended + WORLD_LOAD_WINDOW_MS - 1));
    assert!(!in_world_load(true, false, false, ended, ended + WORLD_LOAD_WINDOW_MS));
}

#[test]
fn keep_world_load_is_off_unless_one() {
    assert!(!parse_keep_world_load(None));
    assert!(parse_keep_world_load(Some("1")));
    assert!(parse_keep_world_load(Some(" 1 ")));
    assert!(!parse_keep_world_load(Some("")));
    assert!(!parse_keep_world_load(Some("junk")));
    assert!(!parse_keep_world_load(Some("0")));
    assert!(!parse_keep_world_load(Some(" 0 ")));
}

#[test]
fn commit_headroom_saturates_at_zero() {
    let commit = SystemCommit { used: 60 << 30, limit: 64 << 30 };
    assert_eq!(commit.headroom(), 4 << 30);
    let over_limit = SystemCommit { used: 65 << 30, ..commit };
    assert_eq!(over_limit.headroom(), 0);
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
    });
    Arc::new(Pending::new(vec![shader], None))
}

fn drained(queue: &mut Queue) -> Vec<String> {
    std::iter::from_fn(|| queue.pop(0)).map(|p| p.shaders[0].hash.clone()).collect()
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
    })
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
fn a_wait_is_said_only_when_long_and_in_play() {
    assert!(long_in_play(LONG_WAIT, false));
    assert!(long_in_play(Duration::from_secs(5), false));
    assert!(!long_in_play(LONG_WAIT - Duration::from_millis(1), false));
    assert!(!long_in_play(Duration::from_secs(5), true));
}

#[test]
fn workers_are_raised_only_while_the_title_is_held_and_only_if_asked() {
    assert!(raised_now(true, true));
    assert!(!raised_now(false, true));
    assert!(!raised_now(true, false));
    assert!(!raised_now(false, false));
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

#[test]
fn quad_mask_variants_skip_wait_budget_while_normal_pipelines_keep_dropped_once_guard() {
    let b = Some(Duration::from_millis(8));
    // With PALMLINE_QUAD_VARIANT_WAIT=1, an unset budget keeps the default path.
    for lasting in [false, true] {
        for is_quad in [false, true] {
            for dropped_once in [false, true] {
                assert_eq!(budgeted_wait(lasting, is_quad, dropped_once, None, true), BudgetedWait::DefaultPath);
            }
        }
    }
    // Lasting pipelines keep the default wait path.
    assert_eq!(budgeted_wait(true, false, false, b, true), BudgetedWait::DefaultPath);
    assert_eq!(budgeted_wait(true, true, false, b, true), BudgetedWait::DefaultPath);
    // Non-lasting quad_mask variants skip spending wait budget (base fallback).
    assert_eq!(budgeted_wait(false, true, false, b, true), BudgetedWait::SkipQuadVariant);
    assert_eq!(budgeted_wait(false, true, true, b, true), BudgetedWait::SkipQuadVariant);
    // Normal non-lasting pipelines spend budget once, then fall back to DefaultPath.
    assert_eq!(
        budgeted_wait(false, false, false, b, true),
        BudgetedWait::Wait(Duration::from_millis(8))
    );
    assert_eq!(budgeted_wait(false, false, true, b, true), BudgetedWait::DefaultPath);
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
        for dropped_once in [false, true] {
            assert_eq!(budgeted_wait(false, true, dropped_once, budget, false), BudgetedWait::SkipQuadVariant);
            // A lasting variant (a bake target) keeps the default wait.
            assert_eq!(budgeted_wait(true, true, dropped_once, budget, false), BudgetedWait::DefaultPath);
        }
    }
    // Other pipelines are unchanged by it.
    assert_eq!(budgeted_wait(false, false, false, None, false), BudgetedWait::DefaultPath);
    assert_eq!(budgeted_wait(true, false, false, None, false), BudgetedWait::DefaultPath);
    assert_eq!(
        budgeted_wait(false, false, false, b, false),
        BudgetedWait::Wait(Duration::from_millis(8))
    );
}

#[test]
fn blocked_time_counts_the_whole_wait_past_the_frame_budget() {
    // A title thread making a pipeline itself does not stop at `left`:
    // the counter keeps the compile past the budget, which the clamped
    // value used for the give-back would drop.
    static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
    let before = BLOCKED_US.load(Ordering::Relaxed);
    run_with_frame_budget(&SPENT, Duration::from_millis(2), 42, |left| {
        assert!(left <= Duration::from_millis(2));
        std::thread::sleep(Duration::from_millis(20));
    });
    let added = BLOCKED_US.load(Ordering::Relaxed).saturating_sub(before);
    assert!(added >= 10_000, "only {added} us of a >=20 ms wait counted");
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

/// A wait whose frame's budget is used up returns without waiting, so a
/// worker's creation of the pipeline is not counted in play; a wait that
/// does wait marks it (after larpcity/larp ee38f881, #1844).
#[test]
fn only_a_wait_that_waits_marks_the_pipeline_waited_for() {
    // Frames no other test uses: the budgeted wait's budget is per frame.
    let frame = u64::MAX - 7;
    let p = Pending::new(Vec::new(), None);
    wait_budgeted(&p, frame, Duration::ZERO);
    assert!(!p.waited.load(Ordering::Relaxed));
    // A newer frame has a budget of its own: it waits (until the budget
    // runs out, as nothing makes `p`), and marks it.
    wait_budgeted(&p, frame + 1, Duration::from_millis(2));
    assert!(p.waited.load(Ordering::Relaxed));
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
