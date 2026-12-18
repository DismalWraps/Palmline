//! The title's present: the generator and count taken up ([`switch`]), the
//! frame's pictures made and handed to the pacer, and the swap chain's resize.

use crate::dlssfg::{FEATURES, LATE};
use crate::dlssfg::FSR_RUNS;
use crate::dlssfg::NGX_INVALID_PARAMETER;
use crate::dlssfg::PRESENTED;
use crate::dlssfg::availability::warn_if_dlss_version_mismatch;
use crate::dlssfg::presenting::finish_proxy_show;
use std::sync::Mutex;
use std::time::Duration;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Once, OnceLock};
use std::time::Instant;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;

use crate::dlss::succeeded;
use crate::host::{Host, transition};

use super::{
    DROPPED, FAILED, GENERATED, Generator, NO_CAMERA, NO_INPUTS, OVER_REST, Over, PICTURE_REST,
    RESETS, STEPPED_ASIDE, TITLE_FRAMES,
};
use super::asking::{GENERATED_EACH, RUNNING, generated_each, held, running, wanted};
use super::availability::dlssg_version;
use super::camera::{View, single};
use super::features::{Evaluation, evaluate, evaluation_failure, make_feature};
use super::give_up::{failures_in_a_row, give_up, gives_up, to_try};
use super::inputs::{SUBMITTED, forget_inputs};
use super::midframe;
use super::pacing::{clamp_step, pace_from_made, pacer};
use super::presenting::{CARD_KEPT, Made, Of, PRESENTING, Presenting, Shown, take_drained, wake_pacer};

/// Takes up `wanted`, the generator and count asked for, at this present
/// of the title's where they are not the ones in use (the module's comment
/// says what each change does). The presenting side, locked, while
/// frame generation is on after it; None: the frame is presented plainly.
fn switch(
    host: &Host,
    swap_chain: &IDXGISwapChain3,
    window: ([u32; 2], DXGI_FORMAT),
    (generator, wanted): (Generator, u32),
) -> Option<std::sync::MutexGuard<'static, Option<Presenting>>> {
    let current = generated_each();
    if wanted == 0 || current == 0 {
        // Off, the slot may still hold an earlier presenting side whose
        // lists were not seen to finish: read again at each present, also
        // before frame generation is turned on again. It goes only when
        // the fence says its lists ran; the pacer is kept out meanwhile.
        let drained = take_drained(&PRESENTING, |p| {
            if current != 0 {
                // The last frame's own picture before the caller presents
                // this one; then nothing of ours runs when all of it goes.
                p.catch_up(host);
            }
            p.wait()
        });
        if current != 0 {
            forget_inputs();
            GENERATED_EACH.store(0, Relaxed);
            RUNNING.store(0, Relaxed);
            tracing::info!("frame generation: off; the title's frames are presented as they are");
        }
        if let Some(mut p) = drained.ok()? {
            p.land();
            if midframe::midframe_on() {
                let step = p.interval / (current.max(1) + 1);
                p.mid.drain(&p.fence, step);
            }
        }
        if wanted == 0 {
            return None;
        }
    }
    let mut presenting = held(&PRESENTING);
    if wanted == current && running() == Some(generator) {
        return Some(presenting);
    }
    match presenting.as_mut() {
        Some(p) => {
            p.anew = true;
            p.earlier = None;
            p.failures = 0;
            // What the midframe pacer saw belongs to the count before.
            midframe::disarm();
            p.mid.forget();
        }
        None => {
            // Of frames before it was on, and maybe of one long before.
            forget_inputs();
            let made = match Presenting::new(host, swap_chain, window) {
                Ok(made) => made,
                Err(why) => {
                    give_up(generator, format_args!("{why}"), || None);
                    return None;
                }
            };
            // Without its pacer no generated frame would be shown: the
            // title's frames go out as they are instead.
            static PACER: OnceLock<std::io::Result<()>> = OnceLock::new();
            let started = PACER.get_or_init(|| {
                std::thread::Builder::new().name("palmline-frame-pacer".into()).spawn(pacer).map(drop)
            });
            if let Err(error) = started {
                give_up(generator, format_args!("could not start the frame pacer: {error}"), || None);
                return None;
            }
            *presenting = Some(made);
        }
    }
    GENERATED_EACH.store(wanted, Relaxed);
    RUNNING.store(generator.index() as u32 + 1, Relaxed);
    tracing::info!(
        generated_each = wanted,
        "{} frame generation: on, {wanted} generated to each frame of the title ({}x)",
        generator.name(),
        wanted + 1
    );
    Some(presenting)
}

/// The title presents `shown` (a title texture's host copy of `size`)
/// with the planes `over` it, in a window of `window`; `format` is the
/// swap chain's, which fits `shown`. True: its picture is shown by us,
/// after the frames generated before it. False: the caller presents it as
/// it always did (`plain`: it has to, the frame is read back at once), and
/// nothing of ours waits to be shown.
pub(crate) fn present(
    host: &Host,
    swap_chain: &IDXGISwapChain3,
    shown: &crate::resource::HostTexture,
    over: &[Over],
    size: [u32; 2],
    window: [u32; 2],
    format: DXGI_FORMAT,
    plain: bool,
    mut proxy: Option<&mut crate::fsrfg::Proxy>,
) -> bool {
    // The frame's colour without the interface: this present's texture joins the
    // ring of textures the title presents, and the first copy submitted for it
    // since its last present, if any, is it (`crate::hudless`). Consumed
    // here whether or not this frame is generated: a copy of an earlier
    // frame's composite is never taken for a later one's.
    let hudless = crate::hudless::presented(&shown.texture);
    let target = wanted();
    if target.1 == 0
        && let Some(proxy) = proxy.as_deref_mut()
    {
        proxy.disable(swap_chain.as_raw());
    }
    let _zone = palmline_tracy::zone!("frame generation: present");
    let Some(mut presenting) = switch(host, swap_chain, (window, format), target) else {
        return false;
    };
    let (generator, each) = target;
    let Some(p) = presenting.as_mut() else { return false };
    if p.swap_chain != *swap_chain {
        p.swap_chain = swap_chain.clone();
    }
    // (A frame that steps aside below records no list of ours.)
    p.land();
    // What still waits is shown in the window as it was when it was made.
    p.catch_up(host);
    p.window = (window, format);
    TITLE_FRAMES.fetch_add(1, Relaxed);
    let now = Instant::now();
    if let Some(last) = p.last.replace(now) {
        p.step = now.duration_since(last);
        #[cfg(feature = "diagnostics")]
        if p.step <= Duration::from_millis(100) {
            p.long_interval_reported = false;
        }
        // Half the last step and half the one before: one long frame does
        // not double the next frame's steps.
        let step = clamp_step(p.step);
        p.interval = (p.interval + step) / 2;
    }
    let inputs = held(&SUBMITTED).take();
    // Why this frame is presented as it is, if it is.
    let aside = |p: &mut Presenting, counter: &AtomicU64| {
        counter.fetch_add(1, Relaxed);
        p.anew = true;
        p.earlier = None;
        false
    };
    if plain {
        return aside(p, &STEPPED_ASIDE);
    }
    let Some(inputs) = inputs else { return aside(p, &NO_INPUTS) };
    if generator == Generator::Mvfg
        && !super::inputs::input_sizes_fit(inputs.render, inputs.vectors_size, inputs.copies.made_for)
    {
        return aside(p, &NO_INPUTS);
    }
    let Some(view) = inputs.camera.as_ref().and_then(|camera| View::of(camera, &inputs)) else {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(
                camera = ?inputs.camera,
                planes = ?inputs.planes,
                fov = inputs.fov,
                "frame generation: the title's viewport record is not the camera of its upscaler dispatch (no \
                 record, axes not of length one and at right angles, or other planes or field of view); such frames \
                 are presented as they are (said once; counted)"
            );
        }
        return aside(p, &NO_CAMERA);
    };
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::debug!(
                camera = ?inputs.camera,
                render = format_args!("{}x{}", inputs.render[0], inputs.render[1]),
                motion_vectors = format_args!("{}x{} scale {} {}", inputs.vectors_size[0], inputs.vectors_size[1], inputs.vectors_scale[0], inputs.vectors_scale[1]),
                jitter = format_args!("{} {}", inputs.jitter[0], inputs.jitter[1]),
                depth_inverted = inputs.depth_inverted,
                picture = format_args!("{}x{} format {}", size[0], size[1], format.0),
                window = format_args!("{}x{}", window[0], window[1]),
                planes_over = over.len(),
                "frame generation: the first frame with inputs"
            );
        }
    }
    let failed = &FAILED[generator.index()];
    let use_proxy = proxy.is_some()
        && generator == Generator::Fsr
        && each == 1
        && format == DXGI_FORMAT_R8G8B8A8_UNORM
        && window == size
        && !crate::planes::exposure_active()
        && crate::planes::aspect_viewport(window).is_none();
    if let Some(proxy) = proxy.as_deref_mut().filter(|_| !use_proxy) {
        if generator == Generator::Fsr {
            static LOGGED_FALLBACK: AtomicBool = AtomicBool::new(false);
            if !LOGGED_FALLBACK.swap(true, Relaxed) {
                tracing::info!(
                    window = format_args!("{}x{}", window[0], window[1]),
                    size = format_args!("{}x{}", size[0], size[1]),
                    format = format.0,
                    over_planes = over.len(),
                    "FSR proxy: using manual pacer for this frame state (said once)"
                );
            }
        }
        proxy.disable(p.swap_chain.as_raw());
    }
    let picture = (size[0], size[1], format.0);
    let wanted = Made {
        generator,
        picture,
        render: generator.input_size(inputs.render, inputs.vectors_size),
        flags: match generator {
            Generator::Dlss | Generator::Mvfg => 0,
            Generator::Fsr | Generator::Ditto => {
                crate::fsrfg::flags(inputs.depth_inverted, inputs.vectors_jittered, inputs.vectors_at_output, format)
            }
        },
    };
    if p.refused == Some(wanted) {
        return aside(p, failed);
    }
    let generated_count = if use_proxy { 0 } else { each as usize };
    let Some(pictures) = p.pictures_for(size, format, generated_count, over) else {
        give_up(
            generator,
            format_args!("no textures for the generated frames"),
            || None,
        );
        return aside(p, failed);
    };
    let reset = p.anew || inputs.reset || p.earlier.is_none();
    let earlier = p.earlier.unwrap_or(view);
    let mut feature = if use_proxy { None } else { p.feature.clone().filter(|f| f.made_for == wanted) };
    let mut made = None;
    // Why the generation failed, if it did.
    let mut failure: Option<String> = None;
    let mut eval_invalid_param = false;
    let swap_chain = p.swap_chain.as_raw();
    let frame_ms = p.step.as_secs_f32() * 1000.0;
    #[cfg(feature = "diagnostics")]
    if let Some(gap) = p
        .last_generated_shown
        .map(|last| now.saturating_duration_since(last))
        && gap > Duration::from_millis(100)
        && !p.generated_gap_reported
    {
        tracing::info!(
            shown_gap_ms = gap.as_secs_f32() * 1000.0,
            frame_ms,
            reset,
            anew = p.anew,
            inputs_reset = inputs.reset,
            has_earlier = p.earlier.is_some(),
            "frame generation: first dispatch after a gap in shown generated pictures"
        );
        p.generated_gap_reported = true;
    }
    #[cfg(feature = "diagnostics")]
    if p.step > Duration::from_millis(100) && !p.long_interval_reported {
        tracing::info!(
            frame_ms,
            reset,
            anew = p.anew,
            inputs_reset = inputs.reset,
            has_earlier = p.earlier.is_some(),
            "frame generation: long present interval before generation"
        );
        p.long_interval_reported = true;
    }
    let p = if let Some(proxy) = proxy.as_deref_mut().filter(|_| use_proxy)
        && proxy.needs_generator(size, inputs.render, format, wanted.flags)
    {
        // A `PREPARE_V2` list in flight may still use the context: it is
        // replaced only after a drain that saw our lists run. `catch_up`
        // emptied the pacer; as for a resize, the presenting side stays
        // out of the slot until the wait and the proxy's drain are over.
        let mut owner = presenting.take().expect("presenting side in use");
        drop(presenting);
        let result = proxy.ensure_generator(size, inputs.render, format, wanted.flags, swap_chain, owner.wait());
        presenting = held(&PRESENTING);
        let p = presenting.insert(owner);
        match result {
            Ok(Some((provider, memory))) => {
                FEATURES[generator.index()].fetch_add(1, Relaxed);
                *held(&FSR_RUNS) = Some(provider.clone());
                tracing::info!(
                    picture = format_args!("{}x{} format {}", size[0], size[1], format.0),
                    render = format_args!("{}x{}", inputs.render[0], inputs.render[1]),
                    flags = format_args!("{:#x}", wanted.flags), version = %provider,
                    card_memory_mb = memory / (1 << 20), "FSR frame generation (proxy): context made"
                );
            }
            // Not drained: presented plainly, tried again at the next one.
            Ok(None) => return aside(p, failed),
            Err(why) => {
                tracing::error!(
                    picture = format_args!("{}x{} format {}", size[0], size[1], format.0),
                    render = format_args!("{}x{}", inputs.render[0], inputs.render[1]),
                    flags = format_args!("{:#x}", wanted.flags),
                    "FSR frame generation (proxy): {why}; the title's frames are presented as they are"
                );
                p.refused = Some(wanted);
                return aside(p, failed);
            }
        }
        p
    } else {
        p
    };
    // The colour without the interface is only wanted where the interface is no
    // plane of the present ([`crate::hudless`]).
    let hudless = if over.is_empty() && !use_proxy { hudless } else { None };
    let mut replaced_history = None;
    let ran = p.run(host, CARD_KEPT, |list, zones| {
        if !use_proxy && feature.is_none() {
            made = Some(make_feature(list, wanted).map(Arc::new));
            feature = made.clone().flatten();
        }
        // SAFETY: an open list of ours; the title's textures, read where
        // the layouts they have hold a copy's read or bracketed to where
        // one does (`crate::barriers::bracket`); our pictures and copies in
        // their states of rest, which they are left in.
        unsafe {
            let (mut read, mut unread) = crate::barriers::bracket(shown, crate::barriers::ACCESS_COPY_SOURCE);
            for plane in over {
                let (there, from) = crate::barriers::bracket(plane.0, crate::barriers::ACCESS_COPY_SOURCE);
                read.extend(there);
                unread.extend(from);
            }
            crate::barriers::record_textures(list, &read);
            list.ResourceBarrier(&[transition(&pictures.kept, PICTURE_REST, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.CopyResource(&pictures.kept, &shown.texture);
            for ((ours, _), plane) in pictures.over.iter().zip(over) {
                list.ResourceBarrier(&[transition(ours, OVER_REST, D3D12_RESOURCE_STATE_COPY_DEST)]);
                list.CopyResource(ours, &plane.0.texture);
                list.ResourceBarrier(&[transition(ours, D3D12_RESOURCE_STATE_COPY_DEST, OVER_REST)]);
            }
            crate::barriers::record_textures(list, &unread);
            if let Some(proxy) = proxy.as_deref_mut().filter(|_| use_proxy) {
                list.ResourceBarrier(&[transition(&pictures.kept, D3D12_RESOURCE_STATE_COPY_DEST, PICTURE_REST)]);
                zones.mark(list, Generator::Fsr.card_name());
                let [right, up, forward, position] = view.axes();
                let frame = crate::fsrfg::Frame {
                    swap_chain, depth: &inputs.copies.depth, vectors: &inputs.copies.vectors,
                    picture: &pictures.kept, output: None, size, format, render: inputs.render,
                    jitter: inputs.jitter, vectors_scale: inputs.vectors_scale, planes: inputs.planes,
                    fov: inputs.fov, frame_ms, reset, position, up, right, forward, hudless: None,
                };
                failure = proxy.prepare(list, &frame, wanted.flags).err();
                return;
            }
            list.ResourceBarrier(&[transition(
                &pictures.kept,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            )]);
            if let Some(feature) = &feature {
                let to_write: Vec<_> = pictures
                    .generated
                    .iter()
                    .map(|g| transition(g, PICTURE_REST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS))
                    .collect();
                list.ResourceBarrier(&to_write);
                // The colour without the interface, read by the evaluation
                // (ours, a copy's destination at rest).
                if let Some(hudless) = &hudless {
                    list.ResourceBarrier(&[transition(
                        hudless,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                    )]);
                }
                zones.mark(list, feature.made_for.generator.card_name());
                match &feature.of {
                    Of::Ngx(ngx) => {
                        let evaluation = Evaluation {
                            feature: ngx,
                            pictures: &pictures,
                            inputs: &inputs,
                            view: &view,
                            clip_to_earlier: single(&view.clip_to_clip_of(&earlier)),
                            earlier_to_clip: single(&earlier.clip_to_clip_of(&view)),
                            reset,
                            count: each,
                            hudless: hudless.as_ref(),
                        };
                        for index in 1..=each {
                            let result = evaluate(list, &evaluation, index);
                            if !succeeded(result) {
                                eval_invalid_param = result == NGX_INVALID_PARAMETER;
                                failure = Some(evaluation_failure(result));
                                break;
                            }
                        }
                    }
                    Of::Fsr(context) => {
                        // DittoSR's generation ignores the picture without the
                        // interface its configuration names, and moves all it is
                        // given: it is given that picture, and the interface is
                        // put back over its frame, unmoved ([`crate::mvfg::interface`]).
                        let bare = hudless.as_ref().filter(|h| {
                            context.library() == crate::ffx::Library::Ditto && crate::mvfg::interface_ready() && {
                                let (a, b) = (h.GetDesc(), pictures.kept.GetDesc());
                                (a.Width, a.Height, a.Format) == (b.Width, b.Height, b.Format)
                            }
                        });
                        let [right, up, forward, position] = view.axes();
                        let frame = crate::fsrfg::Frame {
                            swap_chain,
                            depth: &inputs.copies.depth,
                            vectors: &inputs.copies.vectors,
                            picture: bare.unwrap_or(&pictures.kept),
                            output: Some(&pictures.generated[0]),
                            size,
                            format,
                            render: inputs.render,
                            jitter: inputs.jitter,
                            vectors_scale: inputs.vectors_scale,
                            planes: inputs.planes,
                            fov: inputs.fov,
                            frame_ms,
                            reset,
                            position,
                            up,
                            right,
                            forward,
                            hudless: hudless.as_ref(),
                        };
                        failure = context.generate(list, &frame).err();
                        if let (None, Some(bare)) = (&failure, bare) {
                            let generated = &pictures.generated[..1];
                            if let Err(why) = crate::mvfg::interface(list, &pictures.kept, bare, generated, size, format) {
                                static SAID: AtomicBool = AtomicBool::new(false);
                                if !SAID.swap(true, Relaxed) {
                                    tracing::warn!("DittoSR frame generation: the interface not put back ({why})");
                                }
                            }
                        }
                    }
                    Of::Mvfg(context) => {
                        let frame = crate::mvfg::Frame {
                            depth: &inputs.copies.depth,
                            vectors: &inputs.copies.vectors,
                            picture: &pictures.kept,
                            outputs: &pictures.generated,
                            size,
                            format,
                            render: feature.made_for.render,
                            depth_size: inputs.render,
                            vectors_scale: inputs.vectors_scale,
                            planes: inputs.planes,
                            depth_inverted: inputs.depth_inverted,
                            reset,
                        };
                        match context.generate(list, &frame) {
                            Ok(old) => replaced_history = old,
                            Err(why) => failure = Some(why),
                        }
                    }
                }
                let to_show: Vec<_> = pictures
                    .generated
                    .iter()
                    .map(|g| transition(g, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, PICTURE_REST))
                    .collect();
                list.ResourceBarrier(&to_show);
                if let Some(hudless) = &hudless {
                    list.ResourceBarrier(&[transition(
                        hudless,
                        D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                }
            }
            list.ResourceBarrier(&[transition(&pictures.kept, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, PICTURE_REST)]);
        }
    });
    // What the list names, until it has run.
    p.retire(Box::new((pictures.clone(), inputs.copies.clone(), feature.clone(), hudless.clone())));
    // A history MVFG replaced in this list: earlier lists may still name it.
    if let Some(old) = replaced_history {
        p.retire(Box::new(old));
    }
    match made {
        Some(Some(new)) => {
            if let Of::Mvfg(context) = &new.of {
                let [w, h] = new.made_for.render;
                tracing::info!(
                    picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
                    render = format_args!("{w}x{h}"),
                    card_memory_mb = context.memory() / (1 << 20),
                    generated_each = super::generated_each(),
                    "MVFG frame generation: context made"
                );
            }
            if let Some(old) = p.feature.replace(new) {
                p.retire(Box::new(old));
            }
        }
        Some(None) => p.refused = Some(wanted),
        None => {}
    }
    if !ran {
        if let Some(proxy) = proxy.as_deref_mut() {
            proxy.disable(swap_chain);
        }
        // Nothing of ours ran: the caller's copy shows the frame.
        give_up(
            generator,
            format_args!("a list of ours did not run"),
            || None,
        );
        return aside(p, failed);
    }
    if (!use_proxy && feature.is_none()) || failure.is_some() {
        if let Some(proxy) = proxy.as_deref_mut() {
            proxy.disable(swap_chain);
        }
        failed.fetch_add(1, Relaxed);
        if let Some(why) = failure {
            if eval_invalid_param {
                warn_if_dlss_version_mismatch();
            }
            static SAID: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
            if !SAID[generator.index()].swap(true, Relaxed) {
                tracing::error!(
                    "{} frame generation: {why}; the frame is presented as it is (said once; counted)",
                    generator.name()
                );
            }
            p.failures += 1;
            if gives_up(p.failures) {
                give_up(
                    generator,
                    format_args!("{}", failures_in_a_row(&why)),
                    || {
                        to_try(
                            generator,
                            crate::dlss::model_folder().is_some(),
                            dlssg_version,
                        )
                    },
                );
            }
        }
        // The title's picture is in ours: shown from there, once.
        p.anew = true;
        p.earlier = None;
        p.show(host, Shown::Kept);
        return true;
    }
    if let Some(proxy) = proxy.as_deref_mut().filter(|_| use_proxy) {
        let outcome = p.show_proxy(host, proxy);
        return finish_proxy_show(
            outcome,
            p,
            |p, ui_separate| {
                p.failures = 0;
                p.anew = false;
                p.earlier = Some(view);
                RESETS.fetch_add(u64::from(reset), Relaxed);
                crate::host::frames_generated();
                log_fsr_status(true, over.len(), ui_separate, &p.swap_chain);
            },
            |p| {
                proxy.disable(swap_chain);
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) {
                    tracing::warn!(
                        "FSR frame generation (proxy): present failed; disabling proxy and falling back to manual presentation (said once; counted)"
                    );
                }
                p.failures += 1;
                if gives_up(p.failures) {
                    give_up(
                        generator,
                        format_args!("{}", failures_in_a_row("proxy present failed")),
                        || {
                            to_try(
                                generator,
                                crate::dlss::model_folder().is_some(),
                                dlssg_version,
                            )
                        },
                    );
                }
                aside(p, failed);
            },
        );
    }
    p.failures = 0;
    p.anew = false;
    p.earlier = Some(view);
    RESETS.fetch_add(u64::from(reset), Relaxed);
    GENERATED[generator.index()].fetch_add(u64::from(each), Relaxed);
    crate::host::frames_generated();
    // The first generated frame now; the others and the title's own at
    // even steps of its frame time.
    let before = p.sent;
    p.show(host, Shown::Generated(0));
    // On the queue from here; `now`, the title's present, is a generation's
    // preparation earlier and stays the start of the pictures' times.
    let sent = std::time::Instant::now();
    // At 2x on one graphics queue: the title's picture at a point of the
    // next frame's lists (`midframe::graphics_submitted`), not while the
    // card's queue is short.
    if midframe::midframe_on() {
        let lists = midframe::LISTS.swap(0, Relaxed);
        let target = p.mid.arm(lists, each);
        if p.sent > before && each == 1 {
            p.mid.watch(p.sent, sent, true, false);
            midframe::TARGET.store(p.mid.target_for_present(target), std::sync::atomic::Ordering::Release);
        } else {
            midframe::disarm();
        }
    }
    // The steps start when the card has made that picture (`pacer`).
    p.anchor = pace_from_made().then_some(super::pacing::Anchor { value: p.sent, since: now, sent });
    let step = p.interval / (each + 1);
    for k in 1..each {
        p.waiting.push_back((now + step * k, Shown::Generated(k as usize)));
    }
    p.waiting.push_back((now + step * each, Shown::Kept));
    drop(presenting);
    wake_pacer();
    true
}

/// The swap chain's buffers are about to be made again: nothing of ours
/// waits to be shown, and no list of ours that names a buffer still runs.
/// On a timeout the swap chain is kept and the change is tried again at the
/// title's next present (`None`).
pub(crate) fn before_resize() -> Option<()> {
    let Ok(drained) = take_for_resize() else {
        let _ = super::for_streamline(false);
        return None;
    };
    *held(&PRESENTING) = drained;
    Some(())
}

/// The swap chain is about to be made again: the presenting side is drained,
/// then `disable_proxy` lets the host disable a proxy while its interface
/// resources are still alive, and the presenting side goes with its
/// reference to the old swap chain (DXGI makes no other flip-model swap
/// chain for the window while one is left). The next present of the title
/// makes it again. On a timeout the presenting side and its proxy stay as
/// they are for another attempt (`None`).
pub(crate) fn before_swap_chain_recreate(disable_proxy: impl FnOnce()) -> Option<()> {
    let Ok(old) = take_for_resize() else {
        let _ = super::for_streamline(false);
        return None;
    };
    // Otherwise `switch`'s path for unchanged settings would not make it again.
    GENERATED_EACH.store(0, Relaxed);
    RUNNING.store(0, Relaxed);
    disable_proxy();
    if old.is_some() {
        forget_inputs();
    }
    drop(old);
    Some(())
}

/// The host has title presents take turns with resizes and retirement.
/// Taking the presenting side out of its slot stops the pacer and midframe
/// submissions while the wait runs without the lock of [`PRESENTING`]. A
/// timeout puts it back as it was, for either caller.
fn take_for_resize() -> Result<Option<Presenting>, ()> {
    midframe::disarm();
    // A drain that does not see our lists run (a timeout, a failed wait or a
    // removed device) puts the side back as it was: the buffers are not
    // safe to let go of, and the change is tried again at the next frame.
    let mut drained = take_drained(&PRESENTING, |p| {
        p.mid.observe.clear();
        DROPPED.fetch_add(p.waiting.len() as u64, Relaxed);
        p.waiting.clear();
        p.let_go_of_anchor();
        p.anew = true;
        p.earlier = None;
        p.wait()
    })?;
    if let Some(p) = &mut drained {
        p.land();
    }
    Ok(drained)
}

/// Logs a 10 s FSR frame-generation heartbeat without clearing `diagnostics` counters.
fn log_fsr_status(proxy: bool, over_planes: usize, ui_separate: bool, swap_chain: &IDXGISwapChain3) {
    // `(at, proxy, title, generated, presented, dxgi_presents, late, dropped, no_inputs, no_camera, failed)`.
    static LAST: Mutex<Option<(Instant, bool, [u64; 8], Option<u32>)>> = Mutex::new(None);
    let mut slot = held(&LAST);
    let now = Instant::now();
    if slot.as_ref().is_some_and(|s| s.1 == proxy && now.duration_since(s.0) < Duration::from_secs(10)) {
        return;
    }
    let idx = Generator::Fsr.index();
    let (proxy_gen, proxy_fail) = crate::fsrfg::proxy_stats();
    let cur = [
        TITLE_FRAMES.load(Relaxed),
        if proxy { proxy_gen } else { GENERATED[idx].load(Relaxed) },
        PRESENTED.load(Relaxed),
        LATE.load(Relaxed),
        DROPPED.load(Relaxed),
        NO_INPUTS.load(Relaxed),
        NO_CAMERA.load(Relaxed),
        FAILED[idx].load(Relaxed).saturating_add(proxy_fail),
    ];
    // SAFETY: live swap chain under the presenter lock.
    let dxgi = unsafe { swap_chain.GetLastPresentCount() }.ok();
    if let Some((t0, was_proxy, prev, prev_dxgi)) = slot.replace((now, proxy, cur, dxgi))
        && was_proxy == proxy
    {
        let secs = now.duration_since(t0).as_secs_f64();
        if secs <= 0.5 {
            return;
        }
        let d = |i: usize| cur[i].saturating_sub(prev[i]);
        let pres_d = match (proxy, dxgi, prev_dxgi) {
            (true, Some(c), Some(p)) if c.wrapping_sub(p) <= i32::MAX as u32 => u64::from(c.wrapping_sub(p)),
            _ => d(2),
        };
        tracing::info!(
            mode = if proxy { "proxy" } else { "pacer" }, over_planes, ui_separate,
            title_fps = format_args!("{:.1}", d(0) as f64 / secs),
            generated_fps = format_args!("{:.1}", d(1) as f64 / secs),
            presented_fps = format_args!("{:.1}", pres_d as f64 / secs),
            late = d(3), dropped = d(4), no_inputs = d(5), no_camera = d(6), failed = d(7),
            "FSR frame generation: running"
        );
    }
}
