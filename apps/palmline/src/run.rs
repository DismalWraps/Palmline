use std::path::Path;

use anyhow::{Context, Result};

use crate::{Console, Unimplemented};

pub mod not_the_game;
mod switches;

/// Runs `chosen`, the file `exe` as [`not_the_game::read_and_judge`] read
/// and judged it.
pub fn run(
    exe: &Path,
    chosen: not_the_game::Chosen,
    unimplemented: Unimplemented,
    strict: bool,
    execute: bool,
    console: Option<Console>,
    stream_budget: Option<u64>,
    card_budget: Option<u64>,
    title_args: &[String],
) -> Result<()> {
    use std::sync::Arc;
    use palmline_hle::{HleResolver, HostPolicy};
    use palmline_loader::{BindReport, UnimplementedPolicy, WithTitleDlls};

    let cfg = palmline_core::Config::load()?;
    // Read, hashed, parsed and judged at the start (`main`), before Safe Mode and the mods.
    let not_the_game::Chosen { bytes: original, info, hash: original_hash, build, .. } = chosen;
    let prepared = palmline_loader::prepare_checked(&original, info, original_hash)?;
    let hash = original_hash.to_hex();

    let title_dir = title_dir(exe);
    // A missing manifest leaves id 0 and no storage quota.
    let manifest =
        std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = palmline_hle::runtime::Title::from_manifest(&manifest);
    let settings = cfg.data_dir.join(format!("{:08X}", title.id)).join("settings.ini");
    let keep = palmline_hle::settings::layer_value(&settings, "keep_graphics_pipelines");
    let keep_env = std::env::var_os("PALMLINE_KEEP_GRAPHICS_PIPELINES");
    palmline_hle::modules::d3d12x::configure_graphics_pipeline_residency(keep_graphics_pipelines(
        keep_env.as_deref(),
        keep.as_deref(),
    ));
    let threads = palmline_hle::settings::layer_value(&settings, "preload_threads");
    palmline_hle::modules::d3d12x::configure_preload_threads(preload_threads_setting(threads.as_deref()));
    let images = cfg.cache_subdir("images")?;
    palmline_hle::modules::d3d12x::use_shader_cache(cfg.cache_subdir("shaders")?, pipelines_dir(&cfg, title_dir)?);
    // Our replacement shaders, before the title starts.
    crate::open_shader_replacements()?;
    // DirectStorage's decoded results, beside the translations.
    palmline_hle::modules::dstorage::use_cache(cfg.cache_subdir("dstorage")?);
    // Keep an owner in this scope until the watchdog guard has joined its worker.
    let image = Arc::new(palmline_loader::load(&prepared, &images)?);
    // The title's watchdog is fed while a draw or dispatch waits for its
    // pipeline (`palmline_gpu::pipeline`, "wait for every pipeline").
    if let Some(heartbeat) = palmline_loader::watchdog_heartbeat(image.base(), &original_hash) {
        palmline_hle::modules::d3d12x::feed_watchdog_at(heartbeat);
    }

    // The program is mapped from the copy `load` wrote: the file's bytes
    // and their patched copy are not read again, and were held for the
    // whole run (two blocks of 114.7 MB each for the title, in
    // physical memory: one run's memory map).
    drop(prepared);
    palmline_hle::runtime::set_main_image(image.base());
    palmline_hle::runtime::set_image_path(image.base(), exe);
    palmline_hle::modules::kernel::set_title_args(exe, title_args);
    println!(
        "mapped at      {:#x} (preferred {:#x})",
        image.base(),
        image.info().image_base
    );
    let resolver = HleResolver::new(if strict {
        HostPolicy::none()
    } else {
        HostPolicy::default()
    });
    let wanted = |dll: &str| title_dll(&resolver.host, dll);
    // With a multiplayer session the title's saves and storage are a
    // sandbox made anew from the story's (`mp::sandbox`): a session never
    // writes the story's saves.
    let storage = if crate::mp::sandbox::asked(std::env::var("PALMLINE_MP").ok().as_deref()) {
        let story = cfg.data_subdir(&format!("{:08X}", title.id))?;
        let (sandbox, problems) = crate::mp::sandbox::make(&story);
        if problems.is_empty() {
            tracing::info!("multiplayer: saves and storage in the session's sandbox {}, made anew from the story's", sandbox.display());
        } else {
            tracing::warn!(
                "multiplayer: the session's sandbox {} is not a whole copy of the story's ({}); the session goes on in it, the story's saves are not used",
                sandbox.display(),
                problems.join("; ")
            );
        }
        cfg.data_subdir(&format!("{:08X}/{}/storage", title.id, crate::mp::sandbox::FOLDER))?
    } else {
        cfg.data_subdir(&format!("{:08X}/storage", title.id))?
    };
    println!(
        "title          {:08X}, storage {} ({} MB)",
        title.id,
        storage.display(),
        title.storage_bytes >> 20
    );
    // The console's fixed drives: the package as `G:`, temporary files `T:`.
    palmline_hle::modules::files::mount_at('G', title_dir);
    // The console's package is read-only; here it is the player's own copy
    // (`PALMLINE_PACKAGE_READONLY=0` lets the title write there).
    palmline_hle::modules::files::protect(title_dir);
    let temp = cfg.data_subdir(&format!("{:08X}/temp", title.id))?;
    palmline_hle::modules::files::mount_at('T', &temp);
    palmline_hle::runtime::set_title(palmline_hle::runtime::Title { storage, ..title });
    // The command line's console, else the one chosen in the settings menu
    // (kept beside the settings file), else Series X.
    let chosen = palmline_hle::settings::chosen_console(&palmline_hle::runtime::title().settings_file());
    palmline_hle::settings::console_from_command_line(console.is_some());
    let console = console.unwrap_or(if chosen == Some(true) { Console::SeriesS } else { Console::SeriesX });
    palmline_hle::console::set(match console {
        Console::SeriesX => palmline_hle::console::Console::SeriesX,
        Console::SeriesS => palmline_hle::console::Console::SeriesS,
    });
    println!("console        {}", palmline_hle::console::current().name());
    palmline_hle::cardmem::ask(card_budget.map(|mb| mb << 20));
    let dlls = palmline_loader::load_title_dlls(image.info(), title_dir, &images, &wanted)?;
    for (name, dll) in &dlls {
        println!("title dll      {name} at {:#x}", dll.base());
        palmline_hle::runtime::set_image_path(dll.base(), &title_dir.join(name));
    }

    let policy = match unimplemented {
        Unimplemented::Trap => UnimplementedPolicy::Trap,
        Unimplemented::Zero => UnimplementedPolicy::ReturnZero,
    };
    let with_dlls = WithTitleDlls {
        inner: &resolver,
        dlls: &dlls,
    };
    // The title's Bink exports go through the movie skipper when
    // PALMLINE_SKIP_BINK / PALMLINE_SKIP_INTRO ask for it (bound as before otherwise).
    let with_dlls = palmline_hle::modules::bink::SkipMovies { inner: &with_dlls };
    let show = |name: &str, report: BindReport| {
        println!(
            "bound          {name}: {} hle, {} host, {} title, {} missing",
            report.hle,
            report.host,
            report.title,
            report.missing.len()
        );
        for m in &report.missing {
            println!("  missing      {}!{}", m.dll, m.symbol);
        }
    };
    for (name, dll) in &dlls {
        show(name, dll.bind_imports(&with_dlls, policy)?);
    }
    let exe_name = exe.file_name().unwrap_or_default().to_string_lossy();
    show(&exe_name, image.bind_imports(&with_dlls, policy)?);
    if !execute {
        println!("not executing (pass --execute to start the title)");
        return Ok(());
    }

    // Native PlayStation button prompts (Cross / Circle / Square / Triangle / L1-R2 / Touchpad)
    // and PC Keyboard key-cap prompts:
    //   PALMLINE_PROMPTS=auto (default):
    //     PALMLINE_CONTROLS=auto: follow the last device used, prompts already on
    //       screen included (key caps after a key or the mouse; PlayStation
    //       symbols after a DualSense/DS4; Nintendo labels after a Switch Pro
    //       or paired Joy-Con; stock Xbox prompts after another pad). Until
    //       anything is used, as below.
    //     otherwise, chosen once at start:
    //       PALMLINE_CONTROLS=mnk                      -> keyboard key caps
    //       a DualSense/DS4 pad is connected       -> PlayStation prompts
    //       PALMLINE_CONTROLS=pad, or an XInput pad    -> stock Xbox prompts
    //       no controller at all                   -> keyboard key caps
    //   PALMLINE_PROMPTS=playstation|ps|dualsense: force PlayStation prompts
    //   PALMLINE_PROMPTS=keys|keycaps|keyboard|kb: force PC keyboard key-cap prompts
    //   PALMLINE_PROMPTS=nintendo|switch|switch-pro: force Nintendo labels
    //   PALMLINE_PROMPTS=xbox|pad: keep stock Xbox prompts
    {
        use palmline_game::prompts::Style;
        let asked = prompts_asked(std::env::var_os("PALMLINE_PROMPTS").as_deref());
        let at_start = match asked {
            PromptsAsked::Auto => auto_prompt_style(),
            PromptsAsked::Xbox => None,
            PromptsAsked::Forced(style) => Some(style),
        };
        // The pad's prompts show the button the player presses where the
        // controls file's `[pad]` remaps it: the Xbox pictures, otherwise
        // left alone, are then moved too. Key caps stay as they are.
        let at_start = if at_start == Some(Style::KeyCaps) {
            at_start
        } else {
            let sources = palmline_hle::modules::gameinput::prompt_sources();
            let moves = !sources.is_empty() && palmline_game::prompts::use_pad_remap(sources);
            match at_start {
                None if moves => Some(Style::Xbox),
                other => other,
            }
        };
        let live = asked == PromptsAsked::Auto
            && palmline_hle::modules::gameinput::mouse::controls_mode()
                == palmline_hle::modules::gameinput::mouse::ControlsMode::Auto;
        let plan: Option<(Vec<Style>, palmline_game::prompts::hook::Pick, &str)> = if live {
            Some((
                [Style::KeyCaps, Style::PlayStation, Style::Nintendo].into_iter().chain((at_start == Some(Style::Xbox)).then_some(Style::Xbox)).collect(),
                Box::new(move || {
                    follow_last_input(palmline_hle::modules::gameinput::last_input(), at_start)
                }),
                "Following the last device used",
            ))
        } else {
            at_start.map(|style| {
                let label = match style {
                    Style::PlayStation => "PlayStation symbols",
                    Style::Nintendo => "Nintendo labels",
                    Style::KeyCaps => "Keyboard key caps",
                    Style::Xbox => "Xbox pictures, remapped",
                };
                let pick: palmline_game::prompts::hook::Pick = Box::new(move || Some(style));
                (vec![style], pick, label)
            })
        };
        if let Some((styles, pick, label)) = plan {
            if styles.contains(&Style::KeyCaps)
                && palmline_hle::modules::gameinput::mouse::mnk_enabled()
            {
                palmline_game::prompts::use_bound_keys(
                    palmline_hle::modules::gameinput::mouse::bound_keys(),
                );
            }

            if let Some(b) = build {
                match unsafe { palmline_game::prompts::hook::install(&image, b.key_prompts, styles, pick) } {
                    Ok(()) => println!("prompts        {label}: hook placed"),
                    Err(refused) => println!("prompts        {label}: {refused}"),
                }
            }
        }
        palmline_hle::modules::gameinput::install_dualsense_triggers();
    }
    if build.is_some_and(|build| build.blake3 == palmline_game::KNOWN_BUILDS[0].blake3) {
        // The one script-event hook, before any module registers a receiver:
        // the pause menu's entry and Exit Game (#613) share it.
        // SAFETY: the recognized title image is mapped and has not started yet.
        let events = unsafe { palmline_hle::scriptevents::install(&image) };
        if let Err(why) = install_pause_after_dispatcher(events, || {
            // SAFETY: the recognized title image is mapped and has not started yet.
            unsafe { palmline_hle::settings::pause::install(&image) }
        }) {
            tracing::warn!(why, "pause menu: installation skipped");
        }
    }
    // Reserve a virtual-only cushion below 4 GiB before the host D3D12 device
    // (e.g. AMD `amdxc64.dll`) is created, so the title's 32-bit descriptor
    // heap reservation always fits.
    palmline_hle::modules::xmem::reserve_low4g_cushion();
    // Release DualSense adaptive triggers and stop pad rumble if `run` returns
    // normally or unwinds after startup.
    struct PadReleaseGuard;
    impl Drop for PadReleaseGuard {
        fn drop(&mut self) {
            palmline_hle::modules::gameinput::shutdown();
        }
    }
    let _pad_release = PadReleaseGuard;
    // Which processors title threads run on, before anything starts one.
    palmline_hle::modules::placement::start();
    // The settings file before the hooks that read it.
    palmline_hle::settings::load(palmline_hle::runtime::title().settings_file());
    // The recommended settings for this PC are not asked in the game: the
    // launcher's PC check offers them (`palmline recommend`), and F1 keeps its row.
    if let Some(res) = palmline_hle::settings::requested_resolution() {
        let series_s = matches!(console, Console::SeriesS);
        if uses_native_ultrawide(res) {
            let legacy = if palmline_hle::modules::d3d12x::virtual_hud() {
                anyhow::ensure!(!series_s, "experimental virtual HUD requires Series X");
                let size = palmline_hle::modules::d3d12x::selected_virtual_size(res)
                    .context("HUD dimensions exceed supported texture limits")?;
                crate::hud_virtual::install(image.base(), &hash, &original, res)?;
                size
            } else {
                (3840, 2160)
            };
            // SAFETY: the mapped image is live and no title thread has started.
            unsafe { crate::hooks::ultrawide_output(&hash, image.base(), series_s, res, legacy)? };
            let _ = palmline_core::NATIVE_OUTPUT.set(res);
            println!("resolution     native SDR display mode {}x{}", res.0, res.1);
        } else {
            crate::hooks::ui_pool_for_resolution(&hash, image.base(), series_s, res);
        }
    } else if matches!(console, Console::SeriesS) {
        palmline_hle::modules::d3d12x::set_default_present_cap(1920, 1080);
    }
    // The title's own upscaler and its render scale (after the native
    // ultrawide output, which sets that scale itself), and the game clock
    // uncapped.
    switches::render_scale(&hash, image.base());
    switches::title_upscaler(&hash, image.base(), matches!(console, Console::SeriesS));
    switches::title_frame_rate(&hash, image.base());
    switches::title_clock(&hash, image.base());
    drop(original);
    palmline_loader::report_crashes();
    parachute_guard(&hash, image.base());
    // A test of an entity whose model the title does not know counts as no
    // match, and a script call that faults on a null object ends as one
    // returning 0 (`PALMLINE_ENTITY_GUARD=0`, `PALMLINE_SCRIPT_GUARD=0`
    // leave the faults to end the run).
    let (entity, script) = palmline_loader::guard_title_faults(&hash, image.base());
    tracing::info!(entity, script, "title fault guards (PALMLINE_ENTITY_GUARD, PALMLINE_SCRIPT_GUARD)");
    palmline_loader::log_crashes_to(temp.with_file_name("crashes.log"));
    // TrustNo1's Darner ab62c477: the frame-stall watchdog's break is
    // stepped over instead of ending the game.
    crate::hooks::stall_break(&hash, image.base(), image.info().size_of_image as usize);
    // sixm's null-read guards: an object of the old world already gone at
    // a save load or mode change, a ground check whose contacts are gone.
    crate::hooks::world_unload(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::ground_check(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::child_guard(&hash, image.base(), image.info().size_of_image as usize);
    // The frame flip skips deleting an object already torn down (fast
    // teleports; `PALMLINE_FLIP_GUARD=0` leaves it out).
    crate::hooks::frame_flip(&hash, image.base(), image.info().size_of_image as usize);
    // A title job whose object was destroyed while queued is skipped
    // before its lock (`PALMLINE_STALE_JOB_GUARD=0` leaves it out).
    crate::hooks::stale_jobs(&hash, image.base(), image.info().size_of_image as usize);
    // A full element pool gives nothing instead of breaking, and motion
    // vectors follow fast camera turns (`PALMLINE_FULL_POOL_GUARD=0`,
    // `PALMLINE_FAST_TURNS=0` leave them out).
    crate::hooks::full_pool(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::fast_turns(&hash, image.base(), image.info().size_of_image as usize);
    // A person's object with no model info is read as one with no flags
    // (`PALMLINE_MODEL_INFO_GUARD=0` leaves it out).
    crate::hooks::model_info(&hash, image.base(), image.info().size_of_image as usize);
    // A person or vehicle deleted while the title already takes it away is
    // let go (`PALMLINE_LEAVING_GUARD=0` leaves it out).
    crate::hooks::leaving(&hash, image.base(), image.info().size_of_image as usize);
    // A request the title's constant heap has no room for is given from an
    // overflow behind its graphics regions (`PALMLINE_CONSTANT_HEAP_GUARD=0`
    // leaves it out); its free units are said at each new low either way.
    crate::hooks::constant_heap(&hash, image.base(), image.info().size_of_image as usize);
    // A close through the console names itself in the log and crashes.log.
    palmline_hle::outside_close::watch();
    palmline_hle::modules::kernel::report_host_aborts();
    palmline_hle::runtime::use_console_timers();
    palmline_hle::runtime::prioritize_ram();
    // Every thread's stack when the title stops for good (the stall observer).
    palmline_hle::modules::d3d12x::stacks_at_stall(palmline_loader::dump_stacks);
    #[cfg(feature = "diagnostics")]
    diagnostics();
    // The scene queue moved out of `.data` with room behind it, before any hook for the same reason as the
    // recording threads' arrays (`PALMLINE_SCENE_QUEUE_ROOM=0` leaves it).
    crate::hooks::scene_queue(&hash, image.base(), image.info().size_of_image as usize);
    // Before any hook: it aims the title's instructions at moved arrays, and a detour's copy of some would not follow.
    crate::subrender::recording_threads(&hash, image.base()).map_err(anyhow::Error::msg)?;
    bvh_builder(&image, &hash)?;
    crate::hooks::constant_uploads(&hash, image.base());
    crate::hooks::fence_wait(&hash, image.base());
    // The title's queue puts take turns behind a lock (`PALMLINE_QUEUE_PUT_LOCK=0` leaves the title's).
    crate::hooks::queue_put(&hash, image.base());
    crate::hooks::file_log(&hash, image.base());
    crate::hooks::audio_mix_unlock(&hash, image.base());
    crate::hooks::spatial_audio_init(&hash, image.base());
    crate::hooks::capacities(&hash, image.base())?;
    // Upstream's port of the same fix Palmline carried (VIctory #466), keyed
    // by the build's hash; `PALMLINE_RANGE_ALLOCATOR_FIX=0` still leaves the
    // image as it is.
    if std::env::var("PALMLINE_RANGE_ALLOCATOR_FIX").is_ok_and(|v| v.trim() == "0") {
        tracing::info!("range allocator: left as it is (PALMLINE_RANGE_ALLOCATOR_FIX=0)");
    } else {
        crate::hooks::range_allocator(&hash, image.base());
    }
    // larpcity/larp 7141785: long sessions' type-0x1a record sets kept under the
    // 16-bit capacity wrap (`PALMLINE_RECORD_SET_GUARD=0` leaves it out).
    crate::hooks::record_set_guard(&hash, image.base(), image.info().size_of_image as usize);
    // Tim van Oudheusden's VIctory-xmem b0e4d81 and 5056558: a pool scan's
    // null bounds pointer skipped, the pool load phase's workers serialised
    // (`PALMLINE_FWPOOL_GUARD=0` leaves those as they are).
    crate::hooks::pool_bounds(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::fw_pool_worker(&hash, image.base(), image.info().size_of_image as usize);
    // The title's three worker-object pools at twice the size their configuration asks
    // (`PALMLINE_POOL_ROOM=0` keeps the asked sizes), and their line.
    crate::hooks::worker_pools(&hash, image.base(), image.info().size_of_image as usize);
    // The title's pool of draw records twice its size where its first arena
    // has room (`PALMLINE_RECORD_POOL_ROOM=0` keeps the asked size), a full
    // pool's record the none record instead of a null, and its line.
    crate::hooks::record_pool(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::frame_batch_take(&hash, image.base());
    // A frame pool asked at the start before its set-up wrote it waits for
    // the set-up instead of stopping the start.
    crate::hooks::frame_pool_wait(&hash, image.base());
    crate::pieces::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::stream_pager(&hash, image.base(), stream_budget.map(|mb| mb << 20)).map_err(anyhow::Error::msg)?;
    crate::mips::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    crate::hooks::streamed_final(&hash, image.base());
    crate::hooks::render_phases(&hash, image.base());
    crate::hooks::render_phases_create(&hash, image.base());
    // A push onto the title's full render-phase ring waits for room instead
    // of dropping the job (`PALMLINE_PHASE_QUEUE_WAIT=0` leaves the title's).
    crate::hooks::phase_queue_wait(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::reflex(&hash, image.base());
    crate::hooks::mod_tick(&hash, image.base(), image.info().size_of_image as usize);
    // F1 pauses the game by its time scale, asked after the in-game tick hooked above.
    crate::hooks::menu_pause(&hash, image.base(), image.info().size_of_image as usize);
    // The car radio: the player's song folders, heard in a vehicle whose own
    // radio is off, read after the in-game tick hooked above.
    crate::radio::start(&hash, image.base(), image.info().size_of_image as usize, &cfg.data_dir);
    // SDK mods (when one is ready), ticked after the in-game tick hooked
    // above; before the menu, which offers their actions.
    crate::modrun::start(&hash, image.base(), image.info().size_of_image as usize);
    // The trainer (the F2 menu's play pages, `palmline:` slots), checked and
    // armed after the in-game tick hooked above; before the menu.
    crate::trainer::start(&hash, image.base(), image.info().size_of_image as usize);
    // The Raxu menu's lists made from the game once per build, on a thread
    // of their own once the world is there; after the trainer, whose check
    // of the title code it takes.
    crate::raxu_data::start(&hash, image.base(), image.info().size_of_image as usize, title_dir, &cfg.cache_dir);
    // The title's camera for the gps route on the road (`palmline_gpu::gps_line`)
    // and for the distances of our depth of field (`palmline_gpu::custom_dof`,
    // which the menu may switch on while the game runs), whatever upscaler runs
    // (frame generation sets the same source).
    crate::hooks::camera_source(&hash, image.base());
    // Multiplayer (`PALMLINE_MP`, `PALMLINE_MP_GHOST`, `PALMLINE_MP_PROBE`;
    // off by default): after the trainer, whose check of the title code it takes.
    crate::mp::start(&hash, image.base(), image.info().size_of_image as usize);
    crate::modmenu::start();
    // The built-in Achievements mod: notices, the list on its key; after the mod menu, whose
    // input handler hands the list its keys.
    crate::achievements::start();
    // Palmline Social in the game: the launcher's channel, the overlay on its key; after the
    // achievements, whose list is asked for the keys first.
    crate::social::start();
    // Messages in the game's own notice (Social, achievements, mods): after the trainer,
    // whose check of the title code it takes.
    crate::phone::start();
    crate::hooks::global_tables(&hash, image.base());
    crate::hooks::descriptor_tables(&hash, image.base());
    crate::hooks::wcheap_final(&hash, image.base());
    dlss(&hash, &image)?;
    if palmline_hle::modules::d3d12x::virtual_hud()
        && let Some(mode) = palmline_game::hooks::hooks(&hash).and_then(|hooks| hooks.upscaler_mode)
        && let Some(&output) = palmline_core::NATIVE_OUTPUT.get()
        && crate::hooks::frame_reset_for_hud(image.base(), &mode)
    {
        crate::hud_virtual::configure_live(image.base(), image.base() + mode.reset_request, output);
    }
    crate::hooks::view_pool_free(&hash, image.base());
    crate::hooks::stream_band_choice(&hash, image.base());
    crate::hooks::settings(&hash, image.base());
    crate::hooks::lod_scale(&hash, image.base());
    crate::hooks::rt_ultra(&hash, image.base(), image.info().size_of_image as usize);
    crate::hooks::first_person(&hash, image.base());
    crate::hooks::depth_of_field(&hash, image.base());
    crate::hooks::population(&hash, image.base());
    // The vignette switch (F1), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::screenfx::install(&hash, image.base()) };
    // The gameplay camera's field of view (F1), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::fov::install(&hash, image.base()) };
    crate::hooks::rain_height_range(&hash, image.base());
    crate::hooks::frame_wait(&hash, image.base());
    // The stuck weather (the `weather_fix` option, build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::weather::install(&hash, image.base(), image.info().size_of_image as usize) };
    // Game files replaced from the mods folders (build 1.0.2.1 only; nothing is
    // placed without override files), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { crate::file_overrides::install(&hash, image.base(), image.info().size_of_image as usize) };
    // The mouse on the world map (build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::mapmouse::install(image.base()) };
    // The water disturbers' order against their rotation (PALMLINE_WATER_DISTURBER_ORDER,
    // build 1.0.2.1 only), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::water_order::install(&hash, image.base(), image.info().size_of_image as usize) };
    crate::copyback::install(&hash, image.base()).map_err(anyhow::Error::msg)?;
    #[cfg(feature = "diagnostics")]
    crate::hooks::mip_counts(&hash, image.base());
    #[cfg(feature = "diagnostics")]
    crate::hooks::speech(&hash, image.base());
    crate::hooks::video_planes(&hash, image.base());
    crate::heap_events::heap_events(&hash, image.base());
    // Direct 1:1 mouse camera (`PALMLINE_MOUSE_CAMERA=direct`), before the title runs.
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::mousehook::install(image.base()) };
    // Keyboard driving and the vehicle camera auto-center switch (both opt-in).
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe { palmline_hle::vehicle::install(&hash, image.base()) };
    let late = LateDlls {
        host: resolver.host.clone(),
        title_dir: title_dir.to_owned(),
        cache_dir: images,
        policy,
        mapped: std::sync::Mutex::new(dlls.clone()),
        lock: LoaderLock::default(),
    };
    palmline_hle::runtime::set_title_dll_loader(Box::new(move |file| {
        late.load(file, show).map_err(|e| format!("{e:#}"))
    }));
    // SSE4a's insertq/extrq where the image's function table shows them, as
    // calls to native code, on a processor without SSE4a
    // (`PALMLINE_PATCH_INSERTQ`); after every hook, which compare the
    // title's bytes with their build's.
    // SAFETY: the mapped title image; no title thread runs yet.
    let (replaced, found) = unsafe { palmline_loader::replace_console_instructions(image.base()) };
    if found > 0 {
        println!("console code   {replaced} of {found} insertq/extrq replaced by calls to native code");
    }
    // Third-party mods of the BBC mod ABI (`bbc_mod_init`), where their own
    // loaders start them: after all of Palmline's setup and hooks, before the
    // title's first instruction.
    crate::bbc_mods::init_all(image.base(), palmline_loader::title_tls_index());
    // Start only after setup succeeds, immediately before title code can run.
    // The guard joins its worker before the mapped image is released.
    let _title_watchdog = quiet_title_watchdog(image.base(), &original_hash);
    // SAFETY: imports are bound; from here on we run title code.
    let main =
        unsafe { image.clone().spawn_main(dlls, palmline_hle::modules::placement::title_thread)? };
    palmline_hle::playtime::track(&main, settings.with_file_name("playtime.txt"));
    let code = main
        .join()
        .map_err(|_| anyhow::anyhow!("title main thread panicked"))??;
    drop(_title_watchdog);
    println!("title exited with {code}");
    Ok(())
}

fn uses_native_ultrawide(size: (u32, u32)) -> bool {
    matches!(size, (3440, 1440) | (3840, 1200) | (5120, 1440))
}

#[cfg(test)]
#[test]
fn native_ultrawide_modes_are_explicit_startup_choices() {
    use palmline_game::settings::{SETTINGS, When, size_of};

    let setting = SETTINGS.iter().find(|s| s.env == Some("PALMLINE_RESOLUTION")).unwrap();
    assert!(matches!(setting.when, When::Start(_)));
    for (label, size) in [
        ("3840x1200", (3840, 1200)),
        ("3440x1440", (3440, 1440)),
        ("5120x1440", (5120, 1440)),
    ] {
        let choice = setting.choices.iter().find(|c| c.text == label);
        assert_eq!(choice.map(|c| size_of(c.value)), Some(size), "{label}");
        assert!(uses_native_ultrawide(size), "{label}");
    }
    assert!(!uses_native_ultrawide((3840, 2160)));
    assert!(!uses_native_ultrawide((2560, 800)));
    assert!(setting.choices.iter().all(|c| c.text != "2560x800"));
}

/// The folder compiled pipelines are kept in: `PALMLINE_PIPELINE_CACHE_DIR`,
/// else `pipeline_cache_dir` of the title's settings file (read here, before
/// the title starts), else the cache's `pipelines`. A folder asked for that
/// is inside the source tree or cannot be made is said once, and the
/// cache's is used. `title_dir`: the title's folder (its manifest names the
/// settings file).
pub(crate) fn pipelines_dir(cfg: &palmline_core::Config, title_dir: &Path) -> Result<std::path::PathBuf> {
    use palmline_core::config::{PipelinesFrom, cache_dir_at, pipelines_override};
    // The settings file by the manifest's title id, where `run` finds it later.
    let manifest = std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
    let title = palmline_hle::runtime::Title::from_manifest(&manifest);
    let settings = cfg.data_dir.join(format!("{:08X}", title.id)).join("settings.ini");
    let setting = palmline_hle::settings::layer_value(&settings, "pipeline_cache_dir");
    let env = std::env::var_os("PALMLINE_PIPELINE_CACHE_DIR");
    if let Some((dir, from)) = pipelines_override(env.as_deref(), setting.as_deref()) {
        let by = match from {
            PipelinesFrom::Env => "PALMLINE_PIPELINE_CACHE_DIR".to_owned(),
            PipelinesFrom::Settings => format!("pipeline_cache_dir in {}", settings.display()),
        };
        match cache_dir_at(&dir) {
            Ok(dir) => {
                let fixed = from == PipelinesFrom::Env && pipelines_override(None, setting.as_deref()).is_some();
                println!(
                    "pipelines      kept in {} (from {by}){}",
                    dir.display(),
                    if fixed { "; fixed by the environment: pipeline_cache_dir (PALMLINE_PIPELINE_CACHE_DIR)" } else { "" }
                );
                return Ok(dir);
            }
            Err(e) => tracing::warn!(
                "pipeline cache: {} (from {by}) cannot be used ({e:#}); the cache's pipelines folder is used",
                dir.display()
            ),
        }
    }
    cfg.cache_subdir("pipelines")
}

/// Whether warmed graphics pipelines stay resident: `PALMLINE_KEEP_GRAPHICS_PIPELINES`
/// when set, else `keep_graphics_pipelines` in settings.ini. The variable is read
/// trimmed, as `PALMLINE_PRELOAD` is: cmd's `set PALMLINE_KEEP_GRAPHICS_PIPELINES=1 && ...`
/// leaves `1 `, which was read as off with no word. Any value but `0` or `1` is
/// still off, and is now said.
fn keep_graphics_pipelines(env: Option<&std::ffi::OsStr>, setting: Option<&str>) -> bool {
    let Some(value) = env else {
        return setting == Some("on");
    };
    match value.to_str().map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        _ => {
            tracing::warn!(
                value = ?value,
                "PALMLINE_KEEP_GRAPHICS_PIPELINES: not 0 or 1, graphics pipelines are not kept resident"
            );
            false
        }
    }
}

fn install_pause_after_dispatcher(
    dispatcher: Result<(), &'static str>,
    install_pause: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    dispatcher.and_then(|()| install_pause())
}

#[cfg(test)]
#[test]
fn pause_hooks_are_not_installed_without_the_dispatcher() {
    assert_eq!(
        install_pause_after_dispatcher(Err("slot write failed"), || panic!("pause hooks ran")),
        Err("slot write failed"),
    );
    assert_eq!(install_pause_after_dispatcher(Ok(()), || Ok(())), Ok(()));
}

/// `PALMLINE_PARACHUTE_GUARD` from its value: on only for an on word (`1`, `on`,
/// `true`, `yes`); unset, an off word or anything else (said) leaves it off.
fn parachute_guard_asked(value: Option<&std::ffi::OsStr>) -> bool {
    palmline_core::switch::asked_in("PALMLINE_PARACHUTE_GUARD", value).unwrap_or(false)
}

/// The parachute stage's recovery (`palmline_loader::enable_parachute_guard`),
/// where `PALMLINE_PARACHUTE_GUARD` asks for it: only on the Series X 1.0.2.1
/// executable whose code at the fault and at the interpreter's dispatch is as
/// captured. After the crash handlers, before the title runs.
fn parachute_guard(hash: &str, base: usize) {
    if !parachute_guard_asked(std::env::var_os("PALMLINE_PARACHUTE_GUARD").as_deref()) {
        return;
    }
    if palmline_loader::enable_parachute_guard(hash, base) {
        tracing::info!("parachute stage guard enabled (PALMLINE_PARACHUTE_GUARD)");
    } else {
        tracing::warn!("PALMLINE_PARACHUTE_GUARD: not available for this title image, left off");
    }
}

#[cfg(test)]
#[test]
fn the_parachute_guard_is_opt_in() {
    use std::ffi::OsStr;
    assert!(!parachute_guard_asked(None));
    for off in ["", "0", "off", "no", "maybe"] {
        assert!(!parachute_guard_asked(Some(OsStr::new(off))), "{off:?}");
    }
    for on in ["1", "on", " 1 ", "\"1\""] {
        assert!(parachute_guard_asked(Some(OsStr::new(on))), "{on:?}");
    }
}

/// The pipeline worker count `preload_threads` in settings.ini asks for:
/// its trimmed value, or none where it is empty or `default` (the count by
/// processors and memory). Read here, before the title starts, as
/// `keep_graphics_pipelines` is; `PALMLINE_PRELOAD_THREADS` (else
/// `PALMLINE_PRELOAD_CPU`) still wins over it in `palmline_gpu`.
fn preload_threads_setting(setting: Option<&str>) -> Option<String> {
    let value = setting?.trim();
    (!value.is_empty() && !value.eq_ignore_ascii_case("default")).then(|| value.to_owned())
}

#[cfg(test)]
mod pipeline_residency_tests {
    use super::keep_graphics_pipelines;
    use std::ffi::OsStr;

    #[test]
    fn residency_is_opt_in_and_environment_overrides_the_settings_file() {
        assert!(!keep_graphics_pipelines(None, None));
        assert!(!keep_graphics_pipelines(None, Some("default")));
        assert!(!keep_graphics_pipelines(None, Some("off")));
        assert!(keep_graphics_pipelines(None, Some("on")));
        assert!(keep_graphics_pipelines(Some(OsStr::new("1")), Some("off")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("0")), Some("on")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("invalid")), Some("on")));
    }

    #[test]
    fn the_environment_value_is_read_trimmed() {
        // cmd's `set NAME=1 && palmline ...` keeps the space before `&&`.
        assert!(keep_graphics_pipelines(Some(OsStr::new("1 ")), None));
        assert!(keep_graphics_pipelines(Some(OsStr::new(" 1\t")), Some("off")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("0 ")), Some("on")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("")), Some("on")));
        assert!(!keep_graphics_pipelines(Some(OsStr::new("11")), None));
    }
}

#[cfg(test)]
mod preload_threads_tests {
    use super::preload_threads_setting;

    #[test]
    fn the_settings_value_is_asked_for_unless_it_is_default() {
        assert_eq!(preload_threads_setting(None), None);
        assert_eq!(preload_threads_setting(Some("default")), None);
        assert_eq!(preload_threads_setting(Some(" DEFAULT ")), None);
        assert_eq!(preload_threads_setting(Some("")), None);
        assert_eq!(preload_threads_setting(Some("low")), Some("low".to_owned()));
        assert_eq!(preload_threads_setting(Some(" 3 ")), Some("3".to_owned()));
    }
}

/// The title's calls into the console's ray-tracing structure builder
/// (`XboxBvhBuilder.dll`) go to `palmline_gpu::bvh`, which answers the prebuild with the host's
/// sizes and the build, rehydrate and copy calls with host structures alone (the prebuild with
/// the DLL's own when the host has no ray tracing), and the title's structure memory is the
/// layer's buffers (`crate::hooks::bvh_memory`). Only if all four imports are there and both
/// memory functions are detoured; else no import is touched (a detour placed runs the function
/// as it was), and nothing builds the title's structures.
fn bvh_builder(image: &palmline_loader::LoadedImage, hash: &str) -> Result<()> {
    use palmline_hle::bvh;
    const DLL: &str = "xboxbvhbuilder";
    const PREBUILD: &str = "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@";
    let imports = [
        (PREBUILD, bvh::prebuild as *const () as usize),
        ("?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@", bvh::build as *const () as usize),
        ("?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@", bvh::rehydrate as *const () as usize),
        ("?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@", bvh::copy as *const () as usize),
    ];
    // All four first: one missing, or bound to nothing (the prebuild's is called without host
    // ray tracing), leaves every slot as it was.
    let bound = |symbol: &str| image.bound_import(DLL, symbol).is_some_and(|(_, at)| at != 0);
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| !bound(symbol)) {
        tracing::warn!("hook: none for the ray-tracing structure builder: no bound import {missing}");
        return Ok(());
    }
    if !crate::hooks::bvh_memory(hash, image.base()) {
        tracing::warn!("hook: none for the ray-tracing structure builder: its structure memory's functions are not detoured");
        return Ok(());
    }
    let mut console_prebuild = 0;
    for (symbol, entry) in imports {
        let original = image.hook_import(DLL, symbol, entry)?;
        if symbol == PREBUILD {
            console_prebuild = original.unwrap_or(0);
        }
        tracing::debug!("hook: {symbol} (host ray tracing)");
    }
    bvh::now_hooked(console_prebuild);
    Ok(())
}

/// Unless `PALMLINE_UPSCALER=off` (or `0`): the title's FidelityFX upscaler is answered
/// by DLSS, FSR, DittoSR or XeSS (`palmline_gpu::dlss`, `palmline_gpu::fsr`,
/// `palmline_gpu::xess`): the four
/// FidelityFX imports go to the layer and the title's upscaler pick is
/// detoured to the FidelityFX path. Everything is checked first (the build's
/// hooks, the imports, NGX, AMD's runtime and DittoSR's on the host device);
/// each one missing is said, and with none the title is left as it is.
fn dlss(hash: &str, image: &palmline_loader::LoadedImage) -> Result<()> {
    use palmline_hle::dlss;
    const DLL: &str = "amd_fidelityfx_loader_xbox";
    let mode = palmline_game::hooks::hooks(hash).and_then(|h| h.upscaler_mode);
    // The title's own upscaler is in use with the upscaler off and while
    // the settings pick it at a frame reset, so its sizes are hooked
    // whatever is asked at the start.
    if let Some(mode) = mode {
        crate::hooks::own_upscaler_sizes(image.base(), &mode);
    }
    if !dlss::wanted() {
        if let Some(mode) = mode {
            crate::hooks::upscaler_mode_pick_only(image.base(), &mode);
        }
        return Ok(());
    }
    let not_used = |why: &str| {
        println!("dlss           not used: {why}");
        dlss::not_used(why);
        if let Some(mode) = mode {
            crate::hooks::upscaler_mode_pick_only(image.base(), &mode);
        }
    };
    let Some(mode) = mode else {
        println!("dlss           not used: no hooks for this build (the upscaler's pick)");
        dlss::not_used("no hooks for this build (the upscaler's pick)");
        return Ok(());
    };
    let imports = [
        ("ffxCreateContext", dlss::create_context as *const () as usize),
        ("ffxDestroyContext", dlss::destroy_context as *const () as usize),
        ("ffxDispatch", dlss::dispatch as *const () as usize),
        ("ffxQuery", dlss::query as *const () as usize),
    ];
    if let Some((missing, _)) = imports.iter().find(|(symbol, _)| image.bound_import(DLL, symbol).is_none()) {
        not_used(&format!("no import {missing}"));
        return Ok(());
    }
    // Each upscaler readied by itself: one missing leaves the other.
    let mut ready = false;
    let (amd, ditto) = (palmline_hle::ffx::Library::Amd, palmline_hle::ffx::Library::Ditto);
    for (upscaler, name, prepared) in [
        (dlss::DLSS, "DLSS", dlss::prepare()),
        (dlss::FSR, "FSR", palmline_hle::fsr::prepare(amd)),
        (dlss::DITTO, "DittoSR", palmline_hle::fsr::prepare(ditto)),
        // Intel XeSS: `PALMLINE_XESS_PATH` or `xess\` beside the executable (the DLL is
        // not shipped; the launchers look for one an installed game brings).
        (dlss::XESS, "XeSS", palmline_hle::xess::prepare()),
    ] {
        match prepared {
            Ok(line) => {
                println!("dlss           {name}: {line}");
                ready = true;
            }
            Err(why) => {
                println!("dlss           {name} not there: {why}");
                dlss::missing(upscaler, &why);
            }
        }
    }
    if !ready {
        not_used("neither DLSS, FSR, DittoSR nor XeSS is there");
        // #4191: frame generation goes by the layer's upscaler, and the menu
        // still takes it; said here, with what an UPDATE package alone lacks.
        println!("dlss           no frame generation in this run either: it goes by the layer's upscaler");
        if let Some(hint) = std::env::current_exe().ok().as_deref().and_then(Path::parent).and_then(runtimes_hint) {
            println!("dlss           {hint}");
        }
        return Ok(());
    }
    // The imports first: only the FidelityFX path calls them, and it is not
    // taken until the pick is detoured. The console's FidelityFX code is
    // never called.
    for (symbol, entry) in imports {
        image.hook_import(DLL, symbol, entry)?;
        tracing::debug!("hook: {symbol} (PALMLINE_UPSCALER)");
    }
    if crate::hooks::upscaler_mode(image.base(), &mode) {
        // Frame generation goes by the upscaler dispatch's inputs.
        crate::hooks::camera_source(hash, image.base());
        // Each generator's answer: NGX's where DLSS's prepare made it
        // ready, AMD's where its runtime loads (`palmline_hle::ffx::prepare`).
        for line in palmline_hle::dlssfg::prepare() {
            println!("dlss           {line}");
        }
        // How Ray Reconstruction stands as the run starts: asked for or
        // not, and what it lacks (`palmline_gpu::rr`).
        println!("dlss           {}", palmline_gpu::rr::status());
    }
    Ok(())
}

/// What to say where neither the `fsr` nor the `dlss` folder is in
/// `exe_dir` (palmline.exe's): an UPDATE package extracted into a new folder
/// has neither, and then no upscaler or frame generation of the layer's.
fn runtimes_hint(exe_dir: &Path) -> Option<&'static str> {
    (!exe_dir.join("fsr").is_dir() && !exe_dir.join("dlss").is_dir()).then_some(
        "neither an fsr nor a dlss folder is beside palmline.exe: the FULL package carries both, the UPDATE package neither (it goes over a FULL install)",
    )
}

#[cfg(test)]
mod runtimes_hint_tests {
    /// #4191: the UPDATE package alone has no `fsr` folder.
    #[test]
    fn the_hint_is_given_only_where_both_folders_are_missing() {
        let dir = std::env::temp_dir().join(format!("palmline-runtimes-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::runtimes_hint(&dir).is_some());
        std::fs::create_dir_all(dir.join("fsr")).unwrap();
        assert!(super::runtimes_hint(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The debugging aids (README): scheduled stack dumps.
#[cfg(feature = "diagnostics")]
fn diagnostics() {
    palmline_loader::dump_stacks_on_schedule();
    palmline_hle::modules::audio::timing_probe();
}

/// DLLs the host or our runtime provide are never taken from the title.
fn title_dll(host: &palmline_hle::HostPolicy, dll: &str) -> bool {
    !host.allows(dll) && !palmline_hle::registry().iter().any(|m| m.serves(dll))
}

/// Title DLLs the title loads itself (`LoadLibrary`) that nothing imports,
/// e.g. The title's upscaler behind its FidelityFX loader.
struct LateDlls {
    host: palmline_hle::HostPolicy,
    title_dir: std::path::PathBuf,
    cache_dir: std::path::PathBuf,
    policy: palmline_loader::UnimplementedPolicy,
    /// Every title DLL mapped so far, to bind new ones against.
    mapped: std::sync::Mutex<Vec<(String, palmline_loader::LoadedImage)>>,
    lock: LoaderLock,
}

impl LateDlls {
    /// Every `LoadLibrary` of the title comes here first. Returns a title
    /// image called `file`, mapping it and the title DLLs it needs first,
    /// binding them and running their `DllMain` on the calling thread, as
    /// the Windows loader would; `None` if `file` is no title image.
    fn load(
        &self,
        file: &str,
        show: impl Fn(&str, palmline_loader::BindReport),
    ) -> Result<Option<usize>> {
        use palmline_hle::runtime::{forget_image, image_named, set_image_path};
        // Waits while another thread initialises a DLL; a `DllMain` that
        // loads another DLL re-enters.
        self.lock.hold(|| {
            if let Some(base) = image_named(file) {
                return Ok(Some(base));
            }
            let new = {
                let mut mapped = self.mapped.lock().unwrap_or_else(|e| e.into_inner());
                let wanted = |dll: &str| title_dll(&self.host, dll) && image_named(dll).is_none();
                let new = palmline_loader::load_title_dll(
                    file,
                    &self.title_dir,
                    &self.cache_dir,
                    &wanted,
                )?;
                let hle = palmline_hle::HleResolver::new(self.host.clone());
                let old = palmline_loader::WithTitleDlls {
                    inner: &hle,
                    dlls: &mapped,
                };
                let resolver = palmline_loader::WithTitleDlls {
                    inner: &old,
                    dlls: &new,
                };
                // As at startup: Bink imports of DLLs loaded later too.
                let resolver = palmline_hle::modules::bink::SkipMovies { inner: &resolver };
                for (name, dll) in &new {
                    println!(
                        "title dll      {name} at {:#x} (loaded by the title)",
                        dll.base()
                    );
                    show(name, dll.bind_imports(&resolver, self.policy)?);
                    set_image_path(dll.base(), &self.title_dir.join(name));
                }
                // Visible before their `DllMain`s run, which may load more.
                mapped.extend(new.iter().cloned());
                new
            };
            let failed = new.iter().enumerate().find_map(|(i, (name, dll))| {
                // SAFETY: bound above, dependencies attached first.
                let attached = unsafe { dll.attach() };
                attached
                    .err()
                    .map(|e| (i, e.context(format!("attaching {name}"))))
            });
            let Some((i, error)) = failed else {
                return Ok(new.last().map(|(_, dll)| dll.base()));
            };
            // As `LoadLibrary` does when a `DllMain` fails: detach what this
            // load attached (the failed one too) and unmap all of it.
            let bases: Vec<_> = new.iter().map(|(_, d)| d.base()).collect();
            self.mapped
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, d)| !bases.contains(&d.base()));
            for (_, done) in new[..=i].iter().rev() {
                // SAFETY: attached (or failing to) on this thread just now.
                unsafe { done.detach() };
            }
            for (_, dll) in new {
                forget_image(dll.base());
                // SAFETY: detached, and no title code holds it yet.
                unsafe { dll.unload() };
            }
            Err(error)
        })
    }
}

/// The Windows loader lock's shape: one thread at a time, re-entered by
/// the thread that holds it.
#[derive(Default)]
struct LoaderLock {
    owner: std::sync::Mutex<(Option<std::thread::ThreadId>, usize)>,
    free: std::sync::Condvar,
}

impl LoaderLock {
    fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let me = std::thread::current().id();
        let lock = || self.owner.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut owner = lock();
            while owner.0.is_some_and(|o| o != me) {
                owner = self.free.wait(owner).unwrap_or_else(|e| e.into_inner());
            }
            *owner = (Some(me), owner.1 + 1);
        }
        // Released on every path out of `hold`, including a panicking `f`:
        // otherwise a panic inside a DLL load leaves the count at 1 and the
        // owner at a dead thread, and every later `hold` waits forever.
        struct Release<'a>(&'a LoaderLock);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                let mut owner = self.0.owner.lock().unwrap_or_else(|e| e.into_inner());
                owner.1 -= 1;
                if owner.1 == 0 {
                    owner.0 = None;
                    self.0.free.notify_one();
                }
            }
        }
        let _release = Release(self);
        f()
    }
}

#[cfg(test)]
mod loader_lock_tests {
    use super::LoaderLock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    /// A panicking closure inside `hold` must not leak the lock: later
    /// `hold`s from other threads must still get in (pre-fix they hang,
    /// because the owner stays `Some(dead thread)` and the count at 1).
    #[test]
    fn hold_releases_the_lock_when_the_closure_panics() {
        let lock = Arc::new(LoaderLock::default());
        let panicked = {
            let lock = lock.clone();
            // Keep the panic message out of the test log.
            let hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(|_| {}));
            let result = std::thread::spawn(move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lock.hold(|| panic!("dll load failed"))))
            })
            .join()
            .expect("the worker thread itself must not panic");
            std::panic::set_hook(hook);
            result
        };
        assert!(panicked.is_err(), "the panic must propagate out of hold");

        let counter = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let lock = lock.clone();
            let counter = counter.clone();
            std::thread::spawn(move || {
                lock.hold(|| {
                    counter.fetch_add(1, Ordering::SeqCst);
                });
                let _ = tx.send(());
            })
        };
        // Fail rather than hang if the lock leaked.
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "hold() deadlocked after a panicking load"
        );
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        let _ = worker.join();
    }
}

/// What `PALMLINE_PROMPTS` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptsAsked {
    /// `auto`, and unset, empty or unknown: chosen at start.
    Auto,
    /// `xbox`: the title's own prompts.
    Xbox,
    /// `playstation` (`ps`, `dualsense`) or `keys` (`keycaps`, `keyboard`, `kb`).
    Forced(palmline_game::prompts::Style),
}

/// `PALMLINE_PROMPTS`, as [`palmline_core::switch::word`] reads it.
fn prompts_asked(value: Option<&std::ffi::OsStr>) -> PromptsAsked {
    use palmline_game::prompts::Style;
    let words = [
        "auto",
        "playstation",
        "ps",
        "dualsense",
        "nintendo",
        "switch",
        "switch-pro",
        "keys",
        "keycaps",
        "keyboard",
        "kb",
        "xbox",
        "pad",
    ];
    match palmline_core::switch::word_in("PALMLINE_PROMPTS", value, &words) {
        Some("xbox" | "pad") => PromptsAsked::Xbox,
        Some("playstation" | "ps" | "dualsense") => PromptsAsked::Forced(Style::PlayStation),
        Some("nintendo" | "switch" | "switch-pro") => PromptsAsked::Forced(Style::Nintendo),
        Some("keys" | "keycaps" | "keyboard" | "kb") => PromptsAsked::Forced(Style::KeyCaps),
        _ => PromptsAsked::Auto,
    }
}

/// The prompt style `PALMLINE_PROMPTS=auto` picks, once at start: key caps when
/// mouse & keyboard is asked for (`PALMLINE_CONTROLS=mnk`) or no controller is
/// connected, PlayStation symbols for a DualSense/DS4, else the stock Xbox
/// prompts (`None`).
fn auto_prompt_style() -> Option<palmline_game::prompts::Style> {
    use palmline_hle::modules::gameinput::{self, mouse::ControlsMode};
    let mode = gameinput::mouse::controls_mode();
    let style = pick_prompt_style(
        mode,
        gameinput::playstation_pad_present,
        gameinput::xinput_pad_present,
    );
    tracing::info!(
        controls = match mode {
            ControlsMode::Mnk => "mnk",
            ControlsMode::Pad => "pad",
            ControlsMode::Auto => "auto",
        },
        style = match style {
            Some(palmline_game::prompts::Style::KeyCaps) => "key caps",
            Some(palmline_game::prompts::Style::PlayStation) => "PlayStation",
            Some(palmline_game::prompts::Style::Nintendo) => "Nintendo",
            Some(palmline_game::prompts::Style::Xbox) | None => "Xbox",
        },
        "prompts: PALMLINE_PROMPTS=auto picked the button style"
    );
    style
}

/// What `PALMLINE_PROMPTS=auto` shows for the last device used. SDL Switch
/// Pro and paired Joy-Con input selects Nintendo labels. Generic pads
/// retain the existing PlayStation startup fallback; until any input,
/// `at_start` is used.
fn follow_last_input(
    last: Option<palmline_hle::modules::gameinput::LastInput>,
    at_start: Option<palmline_game::prompts::Style>,
) -> Option<palmline_game::prompts::Style> {
    use palmline_game::prompts::Style;
    use palmline_hle::modules::gameinput::LastInput;
    match last {
        None => at_start,
        Some(LastInput::KeyboardMouse) => Some(Style::KeyCaps),
        Some(LastInput::PlayStationPad) => Some(Style::PlayStation),
        Some(LastInput::NintendoPad) => Some(Style::Nintendo),
        Some(LastInput::Pad) => (at_start == Some(Style::PlayStation)).then_some(Style::PlayStation),
    }
}

/// [`auto_prompt_style`]'s choice; the pad checks are asked only when needed
/// (an empty XInput slot is slow to answer).
fn pick_prompt_style(
    mode: palmline_hle::modules::gameinput::mouse::ControlsMode,
    playstation_pad: impl FnOnce() -> bool,
    xinput_pad: impl FnOnce() -> bool,
) -> Option<palmline_game::prompts::Style> {
    use palmline_game::prompts::Style;
    use palmline_hle::modules::gameinput::mouse::ControlsMode;
    if mode == ControlsMode::Mnk {
        Some(Style::KeyCaps)
    } else if playstation_pad() {
        Some(Style::PlayStation)
    } else if mode == ControlsMode::Pad || xinput_pad() {
        None
    } else {
        Some(Style::KeyCaps)
    }
}

#[cfg(test)]
mod prompt_style_tests {
    use super::{PromptsAsked, follow_last_input, pick_prompt_style, prompts_asked};
    use palmline_hle::modules::gameinput::LastInput;
    use palmline_game::prompts::Style;
    use palmline_hle::modules::gameinput::mouse::ControlsMode;
    use std::ffi::OsStr;

    #[test]
    fn prompts_variable_maps_each_word_to_its_style() {
        let asked = |v: &str| prompts_asked(Some(OsStr::new(v)));
        assert_eq!(prompts_asked(None), PromptsAsked::Auto, "unset");
        assert_eq!(asked("auto"), PromptsAsked::Auto);
        assert_eq!(asked("xbox"), PromptsAsked::Xbox);
        assert_eq!(asked("pad"), PromptsAsked::Xbox, "the alias the #1157 thread gives");
        assert_eq!(asked(" Pad "), PromptsAsked::Xbox);
        for v in ["playstation", "ps", "dualsense", " PS "] {
            assert_eq!(asked(v), PromptsAsked::Forced(Style::PlayStation), "{v:?}");
        }
        for v in ["nintendo", "switch", "switch-pro", " Nintendo "] {
            assert_eq!(asked(v), PromptsAsked::Forced(Style::Nintendo), "{v:?}");
        }
        for v in ["keys", "keycaps", "keyboard", "kb", "Keys\r"] {
            assert_eq!(asked(v), PromptsAsked::Forced(Style::KeyCaps), "{v:?}");
        }
    }

    #[test]
    fn prompts_variable_reads_empty_and_unknown_as_auto() {
        for v in ["", "key", "playstation5", "1"] {
            let asked = prompts_asked(Some(OsStr::new(v)));
            assert_eq!(asked, PromptsAsked::Auto, "{v:?}");
        }
    }

    #[test]
    fn mouse_and_keyboard_asked_for_shows_key_caps_even_with_pads() {
        assert_eq!(pick_prompt_style(ControlsMode::Mnk, || true, || true), Some(Style::KeyCaps));
    }

    #[test]
    fn playstation_pad_shows_playstation_symbols() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || true, || false), Some(Style::PlayStation));
        assert_eq!(pick_prompt_style(ControlsMode::Pad, || true, || false), Some(Style::PlayStation));
    }

    #[test]
    fn xbox_pad_or_pad_mode_keeps_xbox_prompts() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || false, || true), None);
        assert_eq!(pick_prompt_style(ControlsMode::Pad, || false, || false), None);
    }

    #[test]
    fn auto_prompts_follow_the_last_device_used() {
        for at_start in [None, Some(Style::KeyCaps), Some(Style::PlayStation), Some(Style::Nintendo)] {
            assert_eq!(follow_last_input(None, at_start), at_start, "nothing used yet");
            assert_eq!(
                follow_last_input(Some(LastInput::KeyboardMouse), at_start),
                Some(Style::KeyCaps),
                "{at_start:?}"
            );
            assert_eq!(
                follow_last_input(Some(LastInput::PlayStationPad), at_start),
                Some(Style::PlayStation),
                "{at_start:?}"
            );
        }
        for previous in [None, Some(Style::KeyCaps), Some(Style::PlayStation), Some(Style::Nintendo)] {
            assert_eq!(follow_last_input(Some(LastInput::NintendoPad), previous), Some(Style::Nintendo));
            assert_eq!(
                follow_last_input(Some(LastInput::Pad), previous),
                (previous == Some(Style::PlayStation)).then_some(Style::PlayStation),
            );
        }
        assert_eq!(follow_last_input(Some(LastInput::Pad), Some(Style::Nintendo)), None);
    }

    #[test]
    fn no_controller_shows_key_caps() {
        assert_eq!(pick_prompt_style(ControlsMode::Auto, || false, || false), Some(Style::KeyCaps));
    }

    #[test]
    fn mnk_never_asks_about_pads() {
        let style = pick_prompt_style(
            ControlsMode::Mnk,
            || panic!("PlayStation check asked"),
            || panic!("XInput check asked"),
        );
        assert_eq!(style, Some(Style::KeyCaps));
    }
}

/// The start options chosen in the settings menu (its own file beside the
/// title's settings file, `palmline_hle::settings`): each variable the
/// environment does not set (or sets blank) is set from it, each budget the command line
/// does not give is taken from it. Run before the advisor, mods and title.
pub fn menu_choices(exe: &Path, stream: Option<u64>, card: Option<u64>) -> (Option<u64>, Option<u64>) {
    // The settings file's folder, where the start settings are by default.
    let settings = palmline_core::Config::load().ok().and_then(|cfg| {
        let title_dir = exe.parent().unwrap_or(Path::new("."));
        let manifest = std::fs::read_to_string(title_dir.join("MicrosoftGame.config")).unwrap_or_default();
        let title = palmline_hle::runtime::Title::from_manifest(&manifest);
        let storage = cfg.data_subdir(&format!("{:08X}/storage", title.id)).ok()?;
        Some(storage.with_file_name("settings.ini"))
    });
    // The launcher's start settings (`palmline-start.ini`) first: each switch
    // not set by hand becomes a variable, `PALMLINE_SAFE` among them. With no
    // data folder, `PALMLINE_START_SETTINGS` alone can name the file.
    match &settings {
        Some(settings) => {
            palmline_hle::settings::apply_start_settings(settings);
        }
        None if std::env::var_os(palmline_hle::settings::start_file::VARIABLE).is_some() => {
            palmline_hle::settings::apply_start_settings(Path::new("settings.ini"));
        }
        None => {}
    }
    // `PALMLINE_SAFE=1` next, as these: before the mods load and before
    // anything reads the variables it sets. (The shader heap's reading is
    // now `main`'s, before this.)
    switches::safe_mode();
    let Some(settings) = settings else { return (stream, card) };
    let value = |key: &str| palmline_hle::settings::menu_value(&settings, key);
    crate::raxu_menu::note_language(&settings);
    let vars: [(&str, &'static str, fn(&str) -> Option<&'static str>); 23] = [
        ("controls", "PALMLINE_CONTROLS", |v| match v {
            "mnk" => Some("mnk"),
            "pad" => Some("pad"),
            _ => None,
        }),
        ("prompts", "PALMLINE_PROMPTS", |v| match v {
            "xbox" => Some("xbox"),
            "playstation" => Some("playstation"),
            "nintendo" => Some("nintendo"),
            "keys" => Some("keys"),
            _ => None,
        }),
        ("ds_triggers", "PALMLINE_DS_TRIGGERS", |v| match v {
            "0" => Some("0"),
            "1" => Some("1"),
            _ => None,
        }),
        ("ds_trigger_strength", "PALMLINE_DS_TRIGGER_STRENGTH", |v| match v {
            "medium" => Some("medium"),
            "weak" => Some("weak"),
            "off" => Some("off"),
            _ => None,
        }),
        ("ds_lightbar", "PALMLINE_DS_LIGHTBAR", |v| match v {
            "off" => Some("off"),
            "blue" => Some("blue"),
            "red" => Some("red"),
            "amber" => Some("amber"),
            "magenta" => Some("magenta"),
            "white" => Some("white"),
            _ => None,
        }),
        ("ds_haptics", "PALMLINE_DS_HAPTICS", |v| match v {
            "0" => Some("0"),
            "1" => Some("1"),
            _ => None,
        }),
        ("haptics_gain", "PALMLINE_HAPTICS_GAIN_DB", |v| match v {
            "0" => Some("0"),
            "4" => Some("4"),
            "6" => Some("6"),
            "8" => Some("8"),
            "10" => Some("10"),
            "12" => Some("12"),
            "14" => Some("14"),
            _ => None,
        }),
        ("ds_speaker", "PALMLINE_DS_SPEAKER", |v| (v == "0").then_some("0")),
        ("ds_speaker_gain", "PALMLINE_DS_SPEAKER_GAIN_DB", |v| match v {
            "-12" => Some("-12"),
            "-6" => Some("-6"),
            "-3" => Some("-3"),
            "3" => Some("3"),
            "6" => Some("6"),
            _ => None,
        }),
        ("ds_police_radio", "PALMLINE_DS_POLICE_RADIO", |v| (v == "0").then_some("0")),
        ("ds_ps5_feel", "PALMLINE_DS_PS5_FEEL", |v| match v {
            "0" => Some("0"),
            "1" => Some("1"),
            _ => None,
        }),
        ("mfg_unlocker", "PALMLINE_MFG_UNLOCKER", |v| (v == "1").then_some("1")),
        ("raxu_menu", crate::raxu_menu::VARIABLE, |v| (v == "0").then_some("0")),
        ("fg_backend", "PALMLINE_FG_BACKEND", |v| (v == "streamline").then_some("streamline")),
        ("perf_overlay", "PALMLINE_PERF_OVERLAY", |v| (v == "0").then_some("0")),
        ("advisor", "PALMLINE_NO_ADVISOR", |v| (v == "0").then_some("1")),
        ("stretch", "PALMLINE_STRETCH", |v| (v == "1").then_some("1")),
        ("display_mode", "PALMLINE_DISPLAY_MODE", |v| (v == "borderless").then_some("borderless")),
        ("panel_corner", "PALMLINE_PANEL_CORNER", |v| match v {
            "top-right" => Some("top-right"),
            "bottom-left" => Some("bottom-left"),
            "bottom-right" => Some("bottom-right"),
            "below-status-bars" => Some("below-status-bars"),
            _ => None,
        }),
        ("panel_opacity", "PALMLINE_PANEL_OPACITY", |v| match v {
            "0" => Some("0"),
            "25" => Some("25"),
            "75" => Some("75"),
            "100" => Some("100"),
            _ => None,
        }),
        ("panel_small_detail", "PALMLINE_PANEL_SMALL_DETAIL", |v| (v == "0").then_some("0")),
        ("panel_scale", "PALMLINE_PANEL_SCALE", |v| match v {
            "50" => Some("50"),
            "60" => Some("60"),
            "70" => Some("70"),
            "80" => Some("80"),
            "90" => Some("90"),
            "110" => Some("110"),
            "120" => Some("120"),
            "130" => Some("130"),
            "140" => Some("140"),
            "150" => Some("150"),
            _ => None,
        }),
        ("panel_color", "PALMLINE_PANEL_COLOR", |v| match v {
            "plum" => Some("plum"),
            "graphite" => Some("graphite"),
            "navy" => Some("navy"),
            "petrol" => Some("petrol"),
            "forest" => Some("forest"),
            "wine" => Some("wine"),
            "violet" => Some("violet"),
            "brown" => Some("brown"),
            "midnight" => Some("midnight"),
            _ => None,
        }),
    ];
    for (key, var, to) in vars {
        if palmline_hle::settings::env_chooses(std::env::var_os(var).as_deref()) {
            continue;
        }
        if let Some(to) = value(key).as_deref().and_then(to) {
            // SAFETY: at the start, before any thread of ours reads the environment.
            unsafe { std::env::set_var(var, to) };
            palmline_hle::settings::set_by_menu(var);
            println!("settings       menu: {var}={to}");
        }
    }
    let budget = |key: &str| value(key).and_then(|v| crate::parse_budget_mb(&v).ok());
    (stream.or_else(|| budget("stream_budget")), card.or_else(|| budget("card_budget")))
}
/// `PALMLINE_TITLE_WATCHDOG=0`: the title's watchdog is told to quit. It ends
/// the process when its heartbeat has not changed for 30 one-second ticks,
/// by writing to address 0 (`+0x23cf683`, which reads as a crash); palmline
/// feeds the heartbeat while a draw waits for its pipeline, but a stall
/// elsewhere (stream-in, a long driver call) still trips it. In
/// VIctory-NVIDIA every run on an RTX 5060 Laptop that ended at
/// `+0x23cf683` had stood 30 s with its frames stopped first. The flag is
/// set again every half second, as the title may clear it while it starts.
/// Off by default: with it a real hang stays a hang instead of ending.
struct QuietTitleWatchdog {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for QuietTitleWatchdog {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(worker) = self.worker.take() {
            // Wake the worker immediately; joining guarantees it can no longer
            // touch the mapped image when run returns and drops it.
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn quiet_title_watchdog(base: usize, hash: &blake3::Hash) -> Option<QuietTitleWatchdog> {
    if !std::env::var("PALMLINE_TITLE_WATCHDOG").is_ok_and(|v| v.trim() == "0") {
        return None;
    }
    let Some(flag) = palmline_loader::watchdog_quit_flag(base, hash) else {
        eprintln!(
            "PALMLINE_TITLE_WATCHDOG=0: the title's watchdog is not where it is in 1.0.2.1; left alone"
        );
        return None;
    };
    eprintln!("PALMLINE_TITLE_WATCHDOG=0: the title's 30 s watchdog is told to quit");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_stop = std::sync::Arc::clone(&stop);
    let worker = std::thread::Builder::new()
        .name("palmline-watchdog-off".to_owned())
        .spawn(move || {
            // SAFETY: the guard joins this worker before the mapped image is
            // dropped, so this writable byte remains valid for the worker's life.
            let byte = unsafe { &*(flag as *const std::sync::atomic::AtomicU8) };
            while !worker_stop.load(std::sync::atomic::Ordering::Acquire) {
                byte.fetch_or(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::park_timeout(std::time::Duration::from_millis(500));
            }
        });
    match worker {
        Ok(worker) => Some(QuietTitleWatchdog {
            stop,
            worker: Some(worker),
        }),
        Err(error) => {
            eprintln!(
                "PALMLINE_TITLE_WATCHDOG=0: the title's watchdog could not be told to quit: {error}"
            );
            None
        }
    }
}

/// Directory containing `exe`. `Path::parent` returns `Some("")` for a bare
/// filename like `game.exe`; map that to `"."` so `std::path::absolute` and
/// `G:` virtual-drive mounting resolve against the current working directory
/// instead of an empty root path.
fn title_dir(exe: &Path) -> &Path {
    exe.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(test)]
mod title_dir_tests {
    use super::title_dir;
    use std::path::Path;

    #[test]
    fn bare_filename_resolves_to_current_directory() {
        let dir = title_dir(Path::new("game.exe"));
        assert_eq!(dir, Path::new("."));
        assert!(
            std::path::absolute(dir).is_ok(),
            "title_dir must be accepted by std::path::absolute for G: mounting"
        );
    }

    #[test]
    fn explicit_directories_are_preserved() {
        assert_eq!(title_dir(Path::new(r".\game.exe")), Path::new("."));
        assert_eq!(title_dir(Path::new(r"sub\game.exe")), Path::new("sub"));
        assert_eq!(title_dir(Path::new(r"D:\titles\game.exe")), Path::new(r"D:\titles"));
        assert_eq!(title_dir(Path::new(r"D:\game.exe")), Path::new(r"D:\"));
    }
}

#[cfg(test)]
mod quiet_title_watchdog_tests {
    use super::QuietTitleWatchdog;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn dropping_the_guard_stops_and_joins_its_worker() {
        let stop = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker_finished = Arc::clone(&finished);
        let worker = std::thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                std::thread::park();
            }
            worker_finished.store(true, Ordering::Release);
        });

        drop(QuietTitleWatchdog {
            stop,
            worker: Some(worker),
        });
        assert!(finished.load(Ordering::Acquire));
    }
}
