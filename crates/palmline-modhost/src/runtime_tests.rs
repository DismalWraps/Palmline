// SPDX-License-Identifier: GPL-3.0-or-later
//! The host without the game: the example mod `hello` loaded from its DLL,
//! and small mods written here against the raw ABI for the host's rules
//! (threads, faults, slow and hung callbacks, quarantine).

use super::*;
use std::cell::RefCell;
use std::fs;
use std::sync::atomic::AtomicUsize;

/// A fresh folder for one test, beside the test program in the target folder.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let exe = std::env::current_exe().expect("test program path");
        let base = exe.parent().and_then(Path::parent).expect("target folder").join("palmline-modhost-tests");
        let dir = base.join(format!("rt-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).expect("scratch folder");
        Scratch(dir)
    }

    fn mods(&self) -> PathBuf {
        self.0.join("mods")
    }

    fn spec(&self, id: &str, entry: &Path) -> Spec {
        Spec {
            id: id.into(),
            version: "1.0.0".into(),
            dir: self.mods().join(id),
            mods_folder: self.mods(),
            entry: entry.to_path_buf(),
            sha256: "ab".repeat(32),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type Lines = Arc<Mutex<Vec<(String, Level, String)>>>;

fn host_with(config: Config) -> (Host, Lines) {
    let lines: Lines = Arc::default();
    let sink = lines.clone();
    let log: LogFn = Arc::new(move |id, level, text| sink.lock().unwrap().push((id.to_owned(), level, text.to_owned())));
    (Host::new(config, log), lines)
}

fn text_of(lines: &Lines) -> String {
    lines.lock().unwrap().iter().map(|(id, _, t)| format!("[{id}] {t}\n")).collect()
}

// ------------------------------------------------- a mod against the raw ABI

/// What a test mod got from the host.
#[derive(Clone, Copy)]
struct Got {
    table: *const PlmHostV1,
    handle: PlmModHandle,
}

impl Got {
    fn t(&self) -> &PlmHostV1 {
        // SAFETY: the host's table, alive while the test's host is.
        unsafe { &*self.table }
    }
}

thread_local! {
    /// What the next entry call does; set by `start_raw`, on the thread
    /// that starts the mod (the host calls the entry there).
    static SETUP: RefCell<Option<Box<dyn FnOnce(Got) -> *const PlmModV1>>> = const { RefCell::new(None) };
}

unsafe extern "C" fn raw_entry(table: *const PlmHostV1, handle: PlmModHandle) -> *const PlmModV1 {
    let setup = SETUP.with(|s| s.borrow_mut().take()).expect("a setup for the entry");
    setup(Got { table, handle })
}

fn info(id: &'static str) -> *const PlmModV1 {
    Box::leak(Box::new(PlmModV1 {
        size: std::mem::size_of::<PlmModV1>() as u32,
        abi_major: abi::ABI_MAJOR,
        abi_minor: abi::ABI_MINOR,
        id: id.as_ptr().cast(),
        id_len: id.len(),
        version: c"1.0.0".as_ptr(),
        version_len: 5,
        on_unload: None,
        user: std::ptr::null_mut(),
    }))
}

fn start_raw(host: &mut Host, spec: &Spec, setup: impl FnOnce(Got) -> *const PlmModV1 + 'static) -> Result<(), String> {
    SETUP.with(|s| *s.borrow_mut() = Some(Box::new(setup)));
    host.start(spec, raw_entry, None)
}

/// A callback's own state: how often it ran, how long it sleeps, and
/// whether it reports a fault.
#[derive(Default)]
struct Probe {
    runs: AtomicUsize,
    sleep_ms: AtomicUsize,
    fault: AtomicBool,
    got: Mutex<Option<(usize, usize)>>,
    /// The threads it ran on.
    threads: Mutex<Vec<std::thread::ThreadId>>,
}

fn probe() -> &'static Probe {
    Box::leak(Box::default())
}

unsafe extern "C" fn probe_tick(user: *mut c_void, _data: *const PlmEventData) {
    // SAFETY: a leaked Probe.
    let p = unsafe { &*user.cast::<Probe>() };
    p.runs.fetch_add(1, Ordering::SeqCst);
    p.threads.lock().unwrap().push(std::thread::current().id());
    std::thread::sleep(Duration::from_millis(p.sleep_ms.load(Ordering::SeqCst) as u64));
    if p.fault.load(Ordering::SeqCst)
        && let Some((table, handle)) = *p.got.lock().unwrap()
    {
        let got = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
        let text = "panic in tick: boom";
        // SAFETY: the host's entry and the mod's handle.
        unsafe { (got.t().report_fault.unwrap())(got.handle, text.as_ptr().cast(), text.len()) };
    }
}

unsafe extern "C" fn probe_action(user: *mut c_void) {
    // SAFETY: a leaked Probe.
    unsafe { probe_tick(user, std::ptr::null()) };
}

/// Starts a mod `id` that subscribes `p` to the tick.
fn ticking(host: &mut Host, spec: &Spec, id: &'static str, p: &'static Probe) {
    listening(host, spec, id, p, abi::PLM_EVENT_TICK);
}

/// Starts a mod `id` that subscribes `p` to `event`.
fn listening(host: &mut Host, spec: &Spec, id: &'static str, p: &'static Probe, event: u32) {
    start_raw(host, spec, move |got| {
        *p.got.lock().unwrap() = Some((got.table as usize, got.handle as usize));
        // SAFETY: the host's entry, during the entry.
        let r = unsafe { (got.t().subscribe.unwrap())(got.handle, event, Some(probe_tick), (p as *const Probe).cast_mut().cast()) };
        assert_eq!(r, abi::PLM_OK);
        info(id)
    })
    .unwrap();
}

/// The table and handle a started mod got (`p.got`).
fn got_of(p: &Probe) -> Got {
    let (table, handle) = p.got.lock().unwrap().unwrap();
    Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle }
}

/// A stand-in command's slots: its arguments and its results.
///
/// # Safety
///
/// `ctx` is the context `command::call` built: the arguments' and the
/// results' pointers, then their two counts.
unsafe fn slots<'a>(ctx: *mut u64) -> (&'a [u64], &'a mut [u64]) {
    // SAFETY: as the caller promises.
    unsafe {
        let counts = *ctx.add(2);
        let (n_args, n_results) = (counts as u32 as usize, (counts >> 32) as usize);
        (std::slice::from_raw_parts(*ctx as *const u64, n_args), std::slice::from_raw_parts_mut(*ctx.add(1) as *mut u64, n_results))
    }
}

// ------------------------------------------------------------------ tests

#[test]
fn a_fault_turns_the_mod_off_and_quarantines_it() {
    let s = Scratch::new("fault");
    let (mut host, lines) = host_with(Config::default());
    let p = probe();
    ticking(&mut host, &s.spec("faulty", Path::new("faulty.dll")), "faulty", p);
    host.tick();
    p.fault.store(true, Ordering::SeqCst);
    host.tick();
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 2, "nothing of it runs after the fault");
    let status = &host.mods()[0];
    assert!(status.off.as_deref().is_some_and(|w| w.contains("boom")), "{status:?}");
    let held = quarantine::read(&s.mods());
    assert_eq!(held.len(), 1);
    assert_eq!((held[0].id.as_str(), held[0].sha256.as_str()), ("faulty", "ab".repeat(32).as_str()));
    assert!(text_of(&lines).contains("quarantined"), "{}", text_of(&lines));
}

#[test]
fn a_slow_tick_is_logged_and_a_blocking_one_turns_the_mod_off() {
    let s = Scratch::new("slow");
    let config = Config { slow: Duration::from_millis(5), hang: Duration::from_millis(150), ..Config::default() };
    let (mut host, lines) = host_with(config);
    let p = probe();
    ticking(&mut host, &s.spec("slowpoke", Path::new("x.dll")), "slowpoke", p);
    p.sleep_ms.store(20, Ordering::SeqCst);
    host.tick();
    assert!(text_of(&lines).contains("its tick took"), "{}", text_of(&lines));
    assert!(host.mods()[0].off.is_none());
    assert!(quarantine::read(&s.mods()).is_empty());

    p.sleep_ms.store(200, Ordering::SeqCst);
    host.tick();
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 2);
    assert!(host.mods()[0].off.as_deref().is_some_and(|w| w.contains("blocked the game")));
    assert_eq!(quarantine::read(&s.mods())[0].id, "slowpoke");
}

#[test]
fn the_watchdog_quarantines_a_mod_while_its_tick_still_runs() {
    let s = Scratch::new("watchdog");
    let config = Config { hang: Duration::from_millis(40), ..Config::default() };
    let (mut host, lines) = host_with(config);
    host.start_watchdog(Duration::from_millis(5)).unwrap();
    let p = probe();
    ticking(&mut host, &s.spec("stuck", Path::new("x.dll")), "stuck", p);
    p.sleep_ms.store(400, Ordering::SeqCst);
    let mods = s.mods();
    let seen_during = std::thread::spawn(move || {
        // Look while the tick sleeps.
        std::thread::sleep(Duration::from_millis(250));
        quarantine::read(&mods).iter().any(|e| e.id == "stuck")
    });
    host.tick();
    assert!(seen_during.join().unwrap(), "the quarantine was written while the tick ran");
    let text = text_of(&lines);
    assert!(text.contains("has blocked the game"), "{text}");
}

#[test]
fn game_calls_answer_only_inside_game_thread_callbacks() {
    /// A stand-in for a script command: writes its first argument plus one.
    extern "C" fn plus_one(ctx: *mut u64) {
        // SAFETY: the context `command::call` built: args, results, counts.
        unsafe {
            let args = *ctx as *const u64;
            let results = *ctx.add(1) as *mut u64;
            *results = *args + 1;
        }
    }
    const HASH: u64 = 0x1234_5678_9ABC_DEF0;
    let s = Scratch::new("threads");
    let config = Config { commands: vec![(HASH, plus_one as *const () as usize)], ..Config::default() };
    let (mut host, _lines) = host_with(config);
    let p = probe();
    let got: &'static Mutex<Option<(usize, usize)>> = Box::leak(Box::default());
    start_raw(&mut host, &s.spec("caller", Path::new("x.dll")), move |g| {
        *got.lock().unwrap() = Some((g.table as usize, g.handle as usize));
        let id = "poke";
        // SAFETY: the host's entry, during the entry.
        let r = unsafe {
            (g.t().action_register.unwrap())(g.handle, id.as_ptr().cast(), id.len(), id.as_ptr().cast(), id.len(), Some(probe_action), (p as *const Probe).cast_mut().cast())
        };
        assert_eq!(r, abi::PLM_OK);
        info("caller")
    })
    .unwrap();
    let (table, handle) = got.lock().unwrap().unwrap();
    let g = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
    assert_ne!(g.t().flags & abi::PLM_HOST_GAME_API, 0);
    let call = move || {
        let mut out = [0u64; 1];
        // SAFETY: the host's entry, the mod's handle, buffers of the sizes given.
        let r = unsafe { (g.t().cmd_call.unwrap())(g.handle, HASH, [41u64].as_ptr(), 1, out.as_mut_ptr(), 1) };
        (r, out[0])
    };
    // From the test's thread, outside any callback.
    assert_eq!(call().0, abi::PLM_E_WRONG_THREAD);
    // An unknown hash inside a callback, and the verified one.
    thread_local! { static INSIDE: Cell<Option<(PlmResult, u64)>> = const { Cell::new(None) }; }
    let ctx = host.mods.iter().find(|m| m.meta.id == "caller").unwrap();
    ctx.call("action", true, || INSIDE.with(|c| c.set(Some(call()))));
    assert_eq!(INSIDE.with(Cell::get), Some((abi::PLM_OK, 42)));
    ctx.call("action", true, || {
        // SAFETY: as above, a hash outside the table.
        let r = unsafe { (g.t().cmd_call.unwrap())(g.handle, 7, std::ptr::null(), 0, std::ptr::null_mut(), 0) };
        assert_eq!(r, abi::PLM_E_UNSUPPORTED);
    });
    // Registering outside the entry and the game thread's callbacks.
    let id = "late";
    // SAFETY: the host's entry.
    let r = unsafe { (g.t().action_register.unwrap())(g.handle, id.as_ptr().cast(), id.len(), id.as_ptr().cast(), id.len(), Some(probe_action), std::ptr::null_mut()) };
    assert_eq!(r, abi::PLM_E_WRONG_THREAD);
    // Actions run by id.
    host.run_action("caller", "poke").unwrap();
    assert_eq!(p.runs.load(Ordering::SeqCst), 1);
    assert!(host.run_action("caller", "nope").is_err());
    assert_eq!(host.actions(), [ActionInfo { mod_id: "caller".into(), id: "poke".into(), label: "poke".into() }]);
}

#[test]
fn without_verified_commands_there_is_no_game_api() {
    let s = Scratch::new("no-game");
    let (mut host, _lines) = host_with(Config::default());
    let got: &'static Mutex<Option<(usize, usize)>> = Box::leak(Box::default());
    start_raw(&mut host, &s.spec("plain", Path::new("x.dll")), move |g| {
        *got.lock().unwrap() = Some((g.table as usize, g.handle as usize));
        info("plain")
    })
    .unwrap();
    let (table, handle) = got.lock().unwrap().unwrap();
    let g = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
    assert_eq!(g.t().flags & abi::PLM_HOST_GAME_API, 0);
    let ctx = host.mods.first().unwrap();
    ctx.call("action", true, || {
        let mut e = 0u64;
        // SAFETY: the host's entries and the mod's handle.
        unsafe {
            assert_eq!((g.t().cmd_call.unwrap())(g.handle, 1, std::ptr::null(), 0, std::ptr::null_mut(), 0), abi::PLM_E_UNSUPPORTED);
            assert_eq!((g.t().player_ped.unwrap())(g.handle, &mut e), abi::PLM_E_UNSUPPORTED);
        }
    });
}

#[test]
fn mods_that_decline_or_misname_themselves_do_not_run() {
    let s = Scratch::new("decline");
    let (mut host, _lines) = host_with(Config::default());
    assert!(start_raw(&mut host, &s.spec("shy", Path::new("x.dll")), |_| std::ptr::null()).is_err());
    let err = start_raw(&mut host, &s.spec("named", Path::new("x.dll")), |_| info("other-name")).unwrap_err();
    assert!(err.contains("other-name"), "{err}");
    let states: Vec<bool> = host.mods().iter().map(|m| m.off.is_some()).collect();
    assert_eq!(states, [true, true]);
    // A declined mod is not quarantined: it did nothing wrong.
    assert!(quarantine::read(&s.mods()).is_empty());
}

#[test]
fn a_crash_in_a_mods_code_quarantines_that_mod() {
    let s = Scratch::new("crash");
    let (mut host, _lines) = host_with(Config::default());
    SETUP.with(|x| *x.borrow_mut() = Some(Box::new(|_| info("crashy"))));
    host.start(&s.spec("crashy", Path::new("x.dll")), raw_entry, Some((0x10_0000, 0x1000))).unwrap();
    assert_eq!(host.crashed_at(0x5000), None);
    assert_eq!(host.crashed_at(0x10_0800).as_deref(), Some("crashy"));
    assert_eq!(quarantine::read(&s.mods())[0].id, "crashy");
}

#[test]
fn settings_keep_their_types_and_storage_keys_stay_in_the_store() {
    let s = Scratch::new("settings");
    let spec = s.spec("keeper", Path::new("x.dll"));
    fs::create_dir_all(&spec.dir).unwrap();
    fs::write(spec.dir.join("settings.toml"), "speed = 3\nname = \"Lucia\"\nnoclip = false\n").unwrap();
    let (mut host, _lines) = host_with(Config::default());
    let got: &'static Mutex<Option<(usize, usize)>> = Box::leak(Box::default());
    start_raw(&mut host, &spec, move |g| {
        *got.lock().unwrap() = Some((g.table as usize, g.handle as usize));
        info("keeper")
    })
    .unwrap();
    let (table, handle) = got.lock().unwrap().unwrap();
    let g = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
    let set = |k: &str, v: &str| {
        // SAFETY: the host's entry and the mod's handle.
        unsafe { (g.t().setting_set.unwrap())(g.handle, k.as_ptr().cast(), k.len(), v.as_ptr().cast(), v.len()) }
    };
    let get = |k: &str| {
        let mut buf = [0u8; 64];
        let mut len = 0usize;
        // SAFETY: the host's entry, the mod's handle, a buffer of 64 bytes.
        let r = unsafe { (g.t().setting_get.unwrap())(g.handle, k.as_ptr().cast(), k.len(), buf.as_mut_ptr().cast(), buf.len(), &mut len) };
        (r == abi::PLM_OK).then(|| String::from_utf8_lossy(&buf[..len]).into_owned())
    };
    assert_eq!(get("speed").as_deref(), Some("3"));
    assert_eq!(set("speed", "5"), abi::PLM_OK);
    assert_eq!(set("noclip", "true"), abi::PLM_OK);
    assert_eq!(set("speed.max", "fast"), abi::PLM_OK);
    assert_eq!(set("Bad Key", "x"), abi::PLM_E_ARGS);
    let written = fs::read_to_string(spec.dir.join("settings.toml")).unwrap();
    assert!(written.contains("\"speed\" = 5\n"), "{written}");
    assert!(written.contains("\"noclip\" = true\n"), "{written}");
    assert!(written.contains("\"name\" = \"Lucia\"\n"), "{written}");
    let back: toml::Table = written.parse().unwrap();
    assert_eq!(back.get("speed.max").and_then(toml::Value::as_str), Some("fast"));

    let put = |k: &str, v: &[u8]| {
        // SAFETY: the host's entry and the mod's handle.
        unsafe { (g.t().store_put.unwrap())(g.handle, k.as_ptr().cast(), k.len(), v.as_ptr(), v.len()) }
    };
    assert_eq!(put("..", b"x"), abi::PLM_E_ARGS);
    assert_eq!(put(".hidden", b"x"), abi::PLM_E_ARGS);
    assert_eq!(put("a/b", b"x"), abi::PLM_E_ARGS);
    assert_eq!(put("count.bin", b"\x07"), abi::PLM_OK);
    assert_eq!(fs::read(spec.dir.join("store").join("count.bin")).unwrap(), b"\x07");
}

/// The example mod's DLL, built beside this test program because the
/// example is a dev-dependency: its `cdylib` lands in `deps`, as
/// `hello.dll` or `hello-<hash>.dll`. The newest is taken.
#[cfg(windows)]
fn hello_dll() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let deps = exe.parent().unwrap();
    fs::read_dir(deps)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            name.ends_with(".dll") && (name == "hello.dll" || name.starts_with("hello-"))
        })
        .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .unwrap_or_else(|| panic!("hello.dll not found beside {}", exe.display()))
}

#[cfg(windows)]
#[test]
fn the_example_mod_runs_from_its_dll_through_the_host() {
    let s = Scratch::new("hello-dll");
    let dll = hello_dll();
    let spec = Spec { version: "0.1.0".into(), ..s.spec("hello", &dll) };
    fs::create_dir_all(&spec.dir).unwrap();
    fs::write(spec.dir.join("settings.toml"), "greeting = \"Moin\"\n").unwrap();
    let config = Config { palmline_version: "9.9.9-test".into(), ..Config::default() };
    let (mut host, lines) = host_with(config);
    host.load(&spec).unwrap();
    assert_eq!(host.mods(), [ModStatus { id: "hello".into(), version: "0.1.0".into(), off: None }]);
    let ids: Vec<String> = host.actions().into_iter().map(|a| a.id).collect();
    assert_eq!(ids, ["greet", "lift"]);

    host.run_action("hello", "greet").unwrap();
    host.run_action("hello", "greet").unwrap();
    // Without the game API the lift is refused, which the mod logs; no fault.
    host.run_action("hello", "lift").unwrap();
    for _ in 0..3 {
        host.tick();
    }
    host.unload_all();
    let text = text_of(&lines);
    assert!(text.contains("[hello] hello 0.1.0 on Palmline 9.9.9-test"), "{text}");
    assert!(text.contains("[hello] Moin from Palmline (2x)"), "{text}");
    assert!(text.contains("[hello] lift: "), "{text}");
    assert!(text.contains("[hello] hello: bye after 3 frames"), "{text}");
    assert_eq!(fs::read(spec.dir.join("store").join("greet-count")).unwrap(), 2u32.to_le_bytes());
    assert!(quarantine::read(&s.mods()).is_empty());
    assert!(host.mods()[0].off.is_some(), "after unload nothing of it runs");
}

#[test]
fn the_menu_sets_a_running_mods_setting_through_the_host_and_a_stopped_ones_in_its_file() {
    let s = Scratch::new("menu-settings");
    let spec = s.spec("tuned", Path::new("x.dll"));
    fs::create_dir_all(&spec.dir).unwrap();
    fs::write(spec.dir.join("settings.toml"), "speed = 3\nname = \"Lucia\"\n").unwrap();
    let (mut host, _lines) = host_with(Config::default());
    let p = probe();
    listening(&mut host, &spec, "tuned", p, abi::PLM_EVENT_MENU_OPEN);
    let g = got_of(p);
    let get = |k: &str| {
        let mut buf = [0u8; 64];
        let mut len = 0usize;
        // SAFETY: the host's entry, the mod's handle, a buffer of 64 bytes.
        let r = unsafe { (g.t().setting_get.unwrap())(g.handle, k.as_ptr().cast(), k.len(), buf.as_mut_ptr().cast(), buf.len(), &mut len) };
        (r == abi::PLM_OK).then(|| String::from_utf8_lossy(&buf[..len]).into_owned())
    };
    assert_eq!(get("speed").as_deref(), Some("3"), "read once, then kept by the host");
    let remote = host.remote();
    remote.set_setting("tuned", "speed", toml::Value::Integer(5)).unwrap();
    remote.set_setting("tuned", "noclip", toml::Value::Boolean(true)).unwrap();
    assert_eq!(get("speed").as_deref(), Some("5"), "the running mod reads the new value");
    let back = read_settings(&spec.dir);
    assert_eq!(back.get("speed"), Some(&toml::Value::Integer(5)));
    assert_eq!(back.get("noclip"), Some(&toml::Value::Boolean(true)));
    assert_eq!(back.get("name").and_then(toml::Value::as_str), Some("Lucia"));
    assert!(remote.set_setting("absent", "speed", toml::Value::Integer(1)).is_err());
    assert!(remote.set_setting("tuned", "Bad Key", toml::Value::Integer(1)).is_err());
    // A mod that does not run: straight into its file, the rest kept.
    let other = s.mods().join("other");
    write_setting(&other, "mode", toml::Value::String("fast".into())).unwrap();
    write_setting(&other, "level", toml::Value::Float(0.5)).unwrap();
    let t = read_settings(&other);
    assert_eq!((t.get("mode").and_then(toml::Value::as_str), t.get("level").and_then(toml::Value::as_float)), (Some("fast"), Some(0.5)));
}

// ------------------------------------------- the game API without the game

const PED_HASH: u64 = 0x6471_0000_0000_0001;
const COORDS_HASH: u64 = 0x6C66_0000_0000_0002;

/// The player's handle the stand-in ped command of the entity test gives.
static API_PED: Mutex<[u64; 2]> = Mutex::new([0, 0]);

extern "C" fn api_ped(ctx: *mut u64) {
    // SAFETY: called by `command::call`.
    let (_, out) = unsafe { slots(ctx) };
    out[..2].copy_from_slice(&*API_PED.lock().unwrap());
}

/// A stand-in position command: `x` is the low word of the handle's second
/// slot, `y` its negative, `z` the flag + 0.5.
extern "C" fn api_coords(ctx: *mut u64) {
    // SAFETY: called by `command::call`.
    let (args, out) = unsafe { slots(ctx) };
    let x = args[1] as u32 as f32;
    out[0] = u64::from(x.to_bits()) | (u64::from((-x).to_bits()) << 32);
    out[1] = u64::from((args[2] as f32 + 0.5).to_bits());
}

const MOVE_HASH: u64 = 0x53E2_0000_0000_0003;

/// The arguments the stand-in move command was last called with.
static API_MOVED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// A stand-in move command: keeps its arguments.
extern "C" fn api_move(ctx: *mut u64) {
    // SAFETY: called by `command::call`.
    let (args, _) = unsafe { slots(ctx) };
    *API_MOVED.lock().unwrap() = args.to_vec();
}

fn api_config(ped: extern "C" fn(*mut u64)) -> Config {
    Config {
        commands: vec![
            (PED_HASH, ped as *const () as usize),
            (COORDS_HASH, api_coords as *const () as usize),
            (MOVE_HASH, api_move as *const () as usize),
        ],
        roles: Roles { player_ped: Some(PED_HASH), entity_coords: Some(COORDS_HASH), entity_set_coords: Some(MOVE_HASH) },
        ..Config::default()
    }
}

#[test]
fn entity_names_keep_their_generation_and_go_stale_when_their_slot_is_reused() {
    let mut e = Entities::default();
    let a = e.name([1, 1]);
    assert_eq!(a, 1 | (1 << 32), "slot 1, generation 1: never 0");
    assert_eq!(e.name([1, 1]), a, "a handle seen again keeps its name");
    assert_eq!(e.handle(a), Some([1, 1]));
    assert_eq!(e.handle(0), None);
    assert_eq!(e.handle(a + (1 << 32)), None, "another generation");
    for i in 1..ENTITY_SLOTS as u64 {
        e.name([2, i]);
    }
    // All slots taken: the next handle takes the oldest, a's, anew.
    let b = e.name([3, 3]);
    assert_eq!(b as u32, a as u32);
    assert_eq!(b >> 32, 2);
    assert_eq!(e.handle(a), None, "the old name names nothing now");
    assert_eq!(e.handle(b), Some([3, 3]));
}

#[test]
fn the_player_ped_and_its_position_come_through_the_verified_commands() {
    let s = Scratch::new("entities");
    let (mut host, _lines) = host_with(api_config(api_ped));
    let p = probe();
    listening(&mut host, &s.spec("walker", Path::new("x.dll")), "walker", p, abi::PLM_EVENT_MENU_OPEN);
    let g = got_of(p);
    assert_ne!(g.t().flags & abi::PLM_HOST_GAME_API, 0);
    let ped = move || {
        let mut e = 0;
        // SAFETY: the host's entry, the mod's handle, an out value.
        let r = unsafe { (g.t().player_ped.unwrap())(g.handle, &mut e) };
        (r, e)
    };
    let position = move |e: PlmEntity| {
        let mut v = PlmVec3::default();
        // SAFETY: as above.
        let r = unsafe { (g.t().entity_position.unwrap())(g.handle, e, &mut v) };
        (r, v)
    };
    assert_eq!(ped().0, abi::PLM_E_WRONG_THREAD, "outside a game-thread callback");
    let m = host.mods[0].clone();
    *API_PED.lock().unwrap() = [0, 0];
    m.call("action", true, || assert_eq!(ped().0, abi::PLM_E_GONE, "no player yet"));
    *API_PED.lock().unwrap() = [0x573d_1cd0_60b3_65e5, 0x0002_0003_0000_0007];
    m.call("action", true, || {
        let (r, me) = ped();
        assert_eq!(r, abi::PLM_OK);
        assert_eq!(me, 1 | (1 << 32));
        assert_eq!(ped().1, me, "the same ped, the same name");
        assert_eq!(position(me), (abi::PLM_OK, PlmVec3 { x: 7.0, y: -7.0, z: 0.5 }));
        assert_eq!(position(0).0, abi::PLM_E_GONE);
        assert_eq!(position(me + (1 << 32)).0, abi::PLM_E_GONE);
        let set = |e: PlmEntity, to: *const PlmVec3| {
            // SAFETY: as above; `to` is valid or null.
            unsafe { (g.t().entity_set_position.unwrap())(g.handle, e, to) }
        };
        let to = PlmVec3 { x: 1.0, y: 2.0, z: 3.0 };
        assert_eq!(set(me, &to), abi::PLM_OK);
        let moved = std::mem::take(&mut *API_MOVED.lock().unwrap());
        let xy = u64::from(1.0f32.to_bits()) | (u64::from(2.0f32.to_bits()) << 32);
        assert_eq!(
            moved,
            vec![0x573d_1cd0_60b3_65e5, 0x0002_0003_0000_0007, xy, u64::from(3.0f32.to_bits()), 0, 0, 0, 0],
            "the handle, the place in two slots, zero flags and float"
        );
        assert_eq!(set(me + (1 << 32), &to), abi::PLM_E_GONE);
        assert_eq!(set(me, std::ptr::null()), abi::PLM_E_ARGS);
        assert_eq!(set(me, &PlmVec3 { x: f32::NAN, y: 0.0, z: 0.0 }), abi::PLM_E_ARGS, "no NaN into the game");
        assert!(API_MOVED.lock().unwrap().is_empty(), "nothing called for a refused move");
    });
    let to = PlmVec3 { x: 1.0, y: 2.0, z: 3.0 };
    // SAFETY: as above.
    let r = unsafe { (g.t().entity_set_position.unwrap())(g.handle, 1 | (1 << 32), &to) };
    assert_eq!(r, abi::PLM_E_WRONG_THREAD);
    assert_eq!(position(1 | (1 << 32)).0, abi::PLM_E_WRONG_THREAD);
    // A role whose command is not verified is as none.
    let config = Config { commands: vec![(COORDS_HASH, api_coords as *const () as usize)], ..api_config(api_ped) };
    let (mut host, _lines) = host_with(config);
    let p = probe();
    listening(&mut host, &s.spec("lost", Path::new("x.dll")), "lost", p, abi::PLM_EVENT_MENU_OPEN);
    let g = got_of(p);
    host.mods[0].call("action", true, || {
        let mut e = 0;
        // SAFETY: as above.
        assert_eq!(unsafe { (g.t().player_ped.unwrap())(g.handle, &mut e) }, abi::PLM_E_UNSUPPORTED);
        let to = PlmVec3::default();
        // SAFETY: as above.
        assert_eq!(unsafe { (g.t().entity_set_position.unwrap())(g.handle, 1 | (1 << 32), &to) }, abi::PLM_E_UNSUPPORTED);
    });
}

/// The player's handle the stand-in of the readiness test gives.
static READY_PED: Mutex<[u64; 2]> = Mutex::new([0, 0]);

extern "C" fn ready_ped(ctx: *mut u64) {
    // SAFETY: called by `command::call`.
    let (_, out) = unsafe { slots(ctx) };
    out[..2].copy_from_slice(&*READY_PED.lock().unwrap());
}

#[test]
fn game_ready_is_sent_once_at_the_first_tick_with_a_player() {
    let s = Scratch::new("ready");
    let (mut host, lines) = host_with(api_config(ready_ped));
    let p = probe();
    listening(&mut host, &s.spec("waiter", Path::new("x.dll")), "waiter", p, abi::PLM_EVENT_GAME_READY);
    host.tick();
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 0, "no player yet");
    *READY_PED.lock().unwrap() = [5, 6];
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 1);
    *READY_PED.lock().unwrap() = [0, 0];
    host.tick();
    *READY_PED.lock().unwrap() = [5, 7];
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 1, "once a session");
    assert!(text_of(&lines).contains("the game is ready"), "{}", text_of(&lines));
    // Without the game API there is no way to tell: it is never sent.
    let (mut host, _lines) = host_with(Config::default());
    let q = probe();
    listening(&mut host, &s.spec("blind", Path::new("x.dll")), "blind", q, abi::PLM_EVENT_GAME_READY);
    host.tick();
    assert_eq!(q.runs.load(Ordering::SeqCst), 0);
}

#[test]
fn queued_actions_and_events_run_at_the_next_tick_on_its_thread() {
    let s = Scratch::new("queue");
    let (mut host, lines) = host_with(Config::default());
    let p = probe();
    let q = probe();
    start_raw(&mut host, &s.spec("slots", Path::new("x.dll")), move |g| {
        let id = "poke";
        // SAFETY: the host's entries, during the entry.
        unsafe {
            let r = (g.t().action_register.unwrap())(g.handle, id.as_ptr().cast(), id.len(), id.as_ptr().cast(), id.len(), Some(probe_action), (p as *const Probe).cast_mut().cast());
            assert_eq!(r, abi::PLM_OK);
            let r = (g.t().subscribe.unwrap())(g.handle, abi::PLM_EVENT_MENU_OPEN, Some(probe_tick), (q as *const Probe).cast_mut().cast());
            assert_eq!(r, abi::PLM_OK);
        }
        info("slots")
    })
    .unwrap();
    let remote = host.remote();
    let input = remote.clone();
    std::thread::spawn(move || {
        input.queue_action("slots", "poke").unwrap();
        input.queue_event(abi::PLM_EVENT_MENU_OPEN, 0, 0).unwrap();
    })
    .join()
    .unwrap();
    assert_eq!(p.runs.load(Ordering::SeqCst), 0, "nothing runs on the thread that queued it");
    host.tick();
    assert_eq!((p.runs.load(Ordering::SeqCst), q.runs.load(Ordering::SeqCst)), (1, 1));
    assert_eq!(*p.threads.lock().unwrap(), [std::thread::current().id()], "on the ticking thread");
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 1, "once");
    assert!(text_of(&lines).contains("ran slots:poke"), "{}", text_of(&lines));
    // Refused at once: unknown mods and actions, the host's own events.
    assert!(remote.queue_action("nobody", "poke").unwrap_err().contains("no mod nobody"));
    assert!(remote.queue_action("slots", "nope").unwrap_err().contains("no action nope"));
    for event in [abi::PLM_EVENT_TICK, abi::PLM_EVENT_GAME_READY, 0, 99] {
        assert!(remote.queue_event(event, 0, 0).is_err(), "{event}");
    }
    // A full queue refuses more until the game ticks.
    for _ in 0..PENDING_MAX {
        remote.queue_action("slots", "poke").unwrap();
    }
    assert!(remote.queue_action("slots", "poke").is_err());
    host.tick();
    assert_eq!(p.runs.load(Ordering::SeqCst), 1 + PENDING_MAX);
    assert_eq!(remote.mods(), host.mods());
    assert_eq!(remote.actions(), host.actions());
}

#[test]
fn a_crash_is_blamed_on_a_mod_in_the_stack_or_on_the_callback_of_that_thread_only() {
    let s = Scratch::new("blame");
    let (mut host, _lines) = host_with(Config::default());
    SETUP.with(|x| *x.borrow_mut() = Some(Box::new(|_| info("deep"))));
    host.start(&s.spec("deep", Path::new("x.dll")), raw_entry, Some((0x20_0000, 0x1000))).unwrap();
    let p = probe();
    ticking(&mut host, &s.spec("busy", Path::new("y.dll")), "busy", p);
    let remote = host.remote();
    assert_eq!(remote.crashed(&[0x9999]), None, "no mod in the stack, no callback running");
    assert_eq!(remote.crashed(&[0x9999, 0x20_0010]).as_deref(), Some("deep"), "a return address in its module");
    let busy = host.mods[1].clone();
    let blamed = Arc::new(Mutex::new((None, None)));
    let seen = blamed.clone();
    busy.call("tick", true, move || {
        let r = remote.clone();
        let other = std::thread::spawn(move || r.crashed(&[0x9999])).join().unwrap();
        *seen.lock().unwrap() = (other, remote.crashed(&[0x9999]));
    });
    assert_eq!(*blamed.lock().unwrap(), (None, Some("busy".to_owned())), "only on the thread its callback runs on");
    let held: Vec<String> = quarantine::read(&s.mods()).into_iter().map(|e| e.id).collect();
    assert!(held.contains(&"deep".to_owned()) && held.contains(&"busy".to_owned()), "{held:?}");
}

// ------------------------------------------------------------------ drawing

thread_local! {
    /// The layers the host published on this test's thread.
    static PUBLISHED: RefCell<Vec<palmline_core::moddraw::Layer>> = const { RefCell::new(Vec::new()) };
}

fn publish(layer: palmline_core::moddraw::Layer) {
    PUBLISHED.with(|p| p.borrow_mut().push(layer));
}

fn published() -> Vec<palmline_core::moddraw::Layer> {
    PUBLISHED.with(|p| std::mem::take(&mut *p.borrow_mut()))
}

/// A mod that draws in its tick, as `mode` says: 0 one box, 1 nothing,
/// 2 a list with a bad number, 3 an empty list, 4 one box and a fault.
#[derive(Default)]
struct Drawer {
    got: Mutex<Option<(usize, usize)>>,
    mode: AtomicUsize,
    last: Mutex<Option<PlmResult>>,
}

fn boxes(x: f32) -> [PlmDrawCmd; 2] {
    [
        PlmDrawCmd { kind: abi::PLM_DRAW_ANCHOR, x: 1.0, y: 1.0, ..Default::default() },
        PlmDrawCmd { kind: abi::PLM_DRAW_RECT, rgba: 0xFFFF_FFFF, x, y: -0.1, w: 0.2, h: 0.1, ..Default::default() },
    ]
}

unsafe extern "C" fn drawer_tick(user: *mut c_void, _data: *const PlmEventData) {
    // SAFETY: a leaked Drawer.
    let d = unsafe { &*user.cast::<Drawer>() };
    let Some((table, handle)) = *d.got.lock().unwrap() else { return };
    let got = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
    let draw = got.t().draw.unwrap();
    let send = |cmds: &[PlmDrawCmd]| {
        // SAFETY: the host's entry, our handle and buffers.
        unsafe { draw(got.handle, cmds.as_ptr(), cmds.len(), std::ptr::null(), 0) }
    };
    let r = match d.mode.load(Ordering::SeqCst) {
        0 => send(&boxes(-0.3)),
        1 => return,
        2 => send(&boxes(f32::NAN)),
        3 => send(&[]),
        _ => {
            let r = send(&boxes(-0.3));
            let text = "panic in tick: boom";
            // SAFETY: the host's entry and the mod's handle.
            unsafe { (got.t().report_fault.unwrap())(got.handle, text.as_ptr().cast(), text.len()) };
            r
        }
    };
    *d.last.lock().unwrap() = Some(r);
}

/// Starts a mod `id` that draws with `d`; its draw at start is in `d.last`.
fn drawing(host: &mut Host, spec: &Spec, id: &'static str, d: &'static Drawer) {
    start_raw(host, spec, move |got| {
        *d.got.lock().unwrap() = Some((got.table as usize, got.handle as usize));
        assert!(got.t().has(std::mem::offset_of!(PlmHostV1, draw) + std::mem::size_of::<usize>()), "a 1.2 table");
        let early = boxes(0.0);
        // SAFETY: the host's entries, during the entry.
        unsafe {
            *d.last.lock().unwrap() = Some((got.t().draw.unwrap())(got.handle, early.as_ptr(), early.len(), std::ptr::null(), 0));
            let r = (got.t().subscribe.unwrap())(got.handle, abi::PLM_EVENT_TICK, Some(drawer_tick), (d as *const Drawer).cast_mut().cast());
            assert_eq!(r, abi::PLM_OK);
        }
        info(id)
    })
    .unwrap();
}

fn drawer() -> &'static Drawer {
    Box::leak(Box::default())
}

#[test]
fn a_draw_list_from_a_tick_reaches_the_overlay_and_goes_when_the_mod_stops() {
    let s = Scratch::new("draw");
    let (mut host, _lines) = host_with(Config { draw: Some(publish), ..Config::default() });
    published();
    let d = drawer();
    drawing(&mut host, &s.spec("dash", Path::new("x.dll")), "dash", d);
    assert_eq!(*d.last.lock().unwrap(), Some(abi::PLM_E_WRONG_THREAD), "the entry is no game-thread callback");

    host.tick();
    assert_eq!(*d.last.lock().unwrap(), Some(abi::PLM_OK));
    let layers = published();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].len(), 1, "the anchor draws nothing");
    assert_eq!(layers[0][0].anchor, (1.0, 1.0));
    assert!(matches!(layers[0][0].shape, palmline_core::moddraw::Shape::Rect { x, .. } if x == -0.3));

    // One tick without a list keeps it; the second takes it away, once.
    d.mode.store(1, Ordering::SeqCst);
    host.tick();
    assert_eq!(published().len(), 1);
    host.tick();
    assert_eq!(published(), vec![Vec::new()]);
    host.tick();
    assert!(published().is_empty(), "nothing more to say once the layer is empty");
}

#[test]
fn a_refused_list_keeps_nothing_and_an_empty_one_clears() {
    let s = Scratch::new("draw-bad");
    let (mut host, lines) = host_with(Config { draw: Some(publish), ..Config::default() });
    published();
    let d = drawer();
    drawing(&mut host, &s.spec("bad", Path::new("x.dll")), "bad", d);
    host.tick();
    assert_eq!(published()[0].len(), 1);
    d.mode.store(2, Ordering::SeqCst);
    host.tick();
    assert_eq!(*d.last.lock().unwrap(), Some(abi::PLM_E_ARGS));
    assert!(text_of(&lines).contains("its draw list was refused: shape 1: a number out of its range"), "{}", text_of(&lines));
    // The last good list stays until it is stale, as if nothing were sent.
    assert_eq!(published().len(), 1);
    d.mode.store(0, Ordering::SeqCst);
    host.tick();
    published();
    d.mode.store(3, Ordering::SeqCst);
    host.tick();
    assert_eq!(published(), vec![Vec::new()], "an empty list takes the shapes away at once");
}

#[test]
fn a_mod_that_is_off_or_unloaded_draws_nothing() {
    let s = Scratch::new("draw-off");
    let (mut host, _lines) = host_with(Config { draw: Some(publish), ..Config::default() });
    published();
    let (a, b) = (drawer(), drawer());
    drawing(&mut host, &s.spec("one", Path::new("x.dll")), "one", a);
    drawing(&mut host, &s.spec("two", Path::new("y.dll")), "two", b);
    host.tick();
    assert_eq!(published()[0].len(), 2, "both lists, in load order");
    a.mode.store(4, Ordering::SeqCst);
    host.tick();
    assert!(host.mods()[0].off.is_some());
    assert_eq!(published()[0].len(), 1, "the list of a mod turned off goes with it");
    host.unload_all();
    assert_eq!(published(), vec![Vec::new()]);
}

#[test]
fn without_an_overlay_draw_is_unsupported_and_older_mods_still_start() {
    let s = Scratch::new("draw-none");
    let (mut host, _lines) = host_with(Config::default());
    let d = drawer();
    drawing(&mut host, &s.spec("lone", Path::new("x.dll")), "lone", d);
    host.tick();
    assert_eq!(*d.last.lock().unwrap(), Some(abi::PLM_E_UNSUPPORTED));

    for (minor, id) in [(0u16, "old_zero"), (1, "old_one")] {
        let r = start_raw(&mut host, &s.spec(id, Path::new("z.dll")), move |_| {
            let info = info(id).cast_mut();
            // SAFETY: the leaked info just made.
            unsafe { (*info).abi_minor = minor };
            info
        });
        assert_eq!(r, Ok(()), "a mod built for ABI 1.{minor}");
    }
    assert!(host.mods().iter().all(|m| m.off.is_none()));
}

/// Wheels and the HUD (ABI 1.3): only inside game-thread callbacks; the
/// caller's reader for the wheels, the proven commands and the caller's
/// menus for the HUD; a vehicle the reader does not know is gone; a build
/// without the reader says it is unsupported.
#[test]
fn wheels_and_the_hud_answer_inside_callbacks() {
    extern "C" fn yes(ctx: *mut u64) {
        // SAFETY: the context `command::call` built: args, results, counts.
        unsafe { *(*ctx.add(1) as *mut u64) = 1 };
    }
    fn wheels(handle: [u64; 2]) -> Result<[abi::PlmWheel; abi::PLM_WHEELS_MAX], PlmResult> {
        if handle != [5, 6] {
            return Err(abi::PLM_E_GONE);
        }
        let mut out = [abi::PlmWheel::default(); abi::PLM_WHEELS_MAX];
        out[2] = abi::PlmWheel { flags: abi::PLM_WHEEL_PRESENT | abi::PLM_WHEEL_TYRE, tyre_health: 400.0, tyre_max: 1000.0, damage: 0.0 };
        Ok(out)
    }
    fn menu() -> bool {
        true
    }
    let s = Scratch::new("wheels");
    let config = Config {
        commands: vec![(crate::hud::CINEMATIC, yes as *const () as usize), (crate::hud::GAMEPLAY_CAMERA, yes as *const () as usize)],
        vehicle_wheels: Some(wheels),
        menu_open: Some(menu),
        ..Config::default()
    };
    let (mut host, _lines) = host_with(config);
    let got: &'static Mutex<Option<(usize, usize)>> = Box::leak(Box::default());
    start_raw(&mut host, &s.spec("wheels", Path::new("x.dll")), move |g| {
        *got.lock().unwrap() = Some((g.table as usize, g.handle as usize));
        info("wheels")
    })
    .unwrap();
    let (table, handle) = got.lock().unwrap().unwrap();
    let g = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
    assert_eq!(g.t().size as usize, abi::HOST_V1_4_SIZE);
    let read = move |vehicle: [u64; 2]| {
        let mut out = abi::PlmWheels { size: std::mem::size_of::<abi::PlmWheels>() as u32, ..abi::PlmWheels::default() };
        // SAFETY: the host's entry, the mod's handle, our buffers.
        let r = unsafe { (g.t().vehicle_wheels.unwrap())(g.handle, vehicle.as_ptr(), &raw mut out) };
        (r, out)
    };
    let hud = move || {
        let mut bits = 0u32;
        // SAFETY: as above.
        let r = unsafe { (g.t().hud_hidden.unwrap())(g.handle, &raw mut bits) };
        (r, bits)
    };
    assert_eq!(read([5, 6]).0, abi::PLM_E_WRONG_THREAD);
    assert_eq!(hud().0, abi::PLM_E_WRONG_THREAD);
    host.tick();
    let ctx = host.mods.iter().find(|m| m.meta.id == "wheels").unwrap();
    ctx.call("action", true, || {
        let (r, out) = read([5, 6]);
        assert_eq!((r, out.count), (abi::PLM_OK, abi::PLM_WHEELS_MAX as u32));
        assert_eq!(out.wheel[2].tyre_health, 400.0);
        assert_eq!(read([5, 7]).0, abi::PLM_E_GONE, "a stale handle");
        assert_eq!(read([0, 0]).0, abi::PLM_E_GONE, "no vehicle");
        let mut small = abi::PlmWheels { size: 8, ..abi::PlmWheels::default() };
        // SAFETY: as above.
        let r = unsafe { (g.t().vehicle_wheels.unwrap())(g.handle, [5u64, 6].as_ptr(), &raw mut small) };
        assert_eq!(r, abi::PLM_E_ARGS, "a struct smaller than this ABI's");
        assert_eq!(hud(), (abi::PLM_OK, abi::PLM_HUD_CINEMATIC | abi::PLM_HUD_MENU));
    });

    let (mut bare, _lines) = host_with(Config { commands: vec![(crate::hud::CINEMATIC, yes as *const () as usize)], ..Config::default() });
    let got: &'static Mutex<Option<(usize, usize)>> = Box::leak(Box::default());
    start_raw(&mut bare, &s.spec("bare", Path::new("y.dll")), move |g| {
        *got.lock().unwrap() = Some((g.table as usize, g.handle as usize));
        info("bare")
    })
    .unwrap();
    let (table, handle) = got.lock().unwrap().unwrap();
    let g = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
    bare.tick();
    let ctx = bare.mods.iter().find(|m| m.meta.id == "bare").unwrap();
    ctx.call("action", true, || {
        let mut out = abi::PlmWheels { size: std::mem::size_of::<abi::PlmWheels>() as u32, ..abi::PlmWheels::default() };
        // SAFETY: as above.
        let r = unsafe { (g.t().vehicle_wheels.unwrap())(g.handle, [5u64, 6].as_ptr(), &raw mut out) };
        assert_eq!(r, abi::PLM_E_UNSUPPORTED);
        let mut bits = 0u32;
        // SAFETY: as above.
        let r = unsafe { (g.t().hud_hidden.unwrap())(g.handle, &raw mut bits) };
        assert_eq!((r, bits), (abi::PLM_OK, abi::PLM_HUD_CINEMATIC), "no gameplay camera handler says nothing");
    });
}

/// The gear (ABI 1.4): only inside game-thread callbacks; the caller's
/// reader; the mod's size stays; a vehicle the reader does not know is
/// gone; a build without the reader says it is unsupported.
#[test]
fn the_gear_answers_inside_callbacks() {
    extern "C" fn yes(ctx: *mut u64) {
        // SAFETY: the context `command::call` built: args, results, counts.
        unsafe { *(*ctx.add(1) as *mut u64) = 1 };
    }
    fn gears(handle: [u64; 2]) -> Result<abi::PlmGears, PlmResult> {
        match handle {
            [5, 6] => Ok(abi::PlmGears { size: 0, gear: 3, next: 4, gears: 6 }),
            [5, 8] => Err(abi::PLM_E_UNSUPPORTED),
            _ => Err(abi::PLM_E_GONE),
        }
    }
    let s = Scratch::new("gears");
    for (reader, id) in [(Some(gears as fn([u64; 2]) -> Result<abi::PlmGears, PlmResult>), "gears"), (None, "nogears")] {
        // A game API (one proven command), so that only the thread and the reader decide.
        let commands = vec![(crate::hud::CINEMATIC, yes as *const () as usize)];
        let (mut host, _lines) = host_with(Config { commands, vehicle_gears: reader, ..Config::default() });
        let got: &'static Mutex<Option<(usize, usize)>> = Box::leak(Box::default());
        start_raw(&mut host, &s.spec(id, Path::new("x.dll")), move |g| {
            *got.lock().unwrap() = Some((g.table as usize, g.handle as usize));
            info(id)
        })
        .unwrap();
        let (table, handle) = got.lock().unwrap().unwrap();
        let g = Got { table: table as *const PlmHostV1, handle: handle as PlmModHandle };
        let read = move |vehicle: [u64; 2], size: u32| {
            let mut out = abi::PlmGears { size, ..abi::PlmGears::default() };
            // SAFETY: the host's entry, the mod's handle, our buffers.
            let r = unsafe { (g.t().vehicle_gears.unwrap())(g.handle, vehicle.as_ptr(), &raw mut out) };
            (r, out)
        };
        let full = std::mem::size_of::<abi::PlmGears>() as u32;
        assert_eq!(read([5, 6], full).0, abi::PLM_E_WRONG_THREAD);
        host.tick();
        let ctx = host.mods.iter().find(|m| m.meta.id == id).unwrap();
        ctx.call("action", true, || {
            if reader.is_none() {
                assert_eq!(read([5, 6], full).0, abi::PLM_E_UNSUPPORTED);
                return;
            }
            assert_eq!(read([5, 6], full), (abi::PLM_OK, abi::PlmGears { size: full, gear: 3, next: 4, gears: 6 }));
            assert_eq!(read([5, 8], full).0, abi::PLM_E_UNSUPPORTED, "no gearbox");
            assert_eq!(read([5, 7], full).0, abi::PLM_E_GONE, "a stale handle");
            assert_eq!(read([0, 0], full).0, abi::PLM_E_GONE, "no vehicle");
            assert_eq!(read([5, 6], 8).0, abi::PLM_E_ARGS, "a struct smaller than this ABI's");
        });
    }
}
