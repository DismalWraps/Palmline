//! Exports the two data symbols the D3D12 loader reads to pick the Agility
//! SDK's runtime (`src/agility.rs`) and the bridge for a mod's menu
//! (`src/bridge.rs`), gives the program its icon, and compiles the
//! replacement shaders.
//!
//! The icon (`assets/palmline.ico`, the one the window shows, `palmline_gpu`
//! `icon`) is the program's first icon resource, which Explorer and the
//! taskbar show for the file and for its grouped windows: a resource script
//! compiled by the Windows Kits' `rc` and linked in. Without `rc` (another
//! host, no Kits) the program has no icon resource, said as a warning.
//!
//! The replacement shaders (`shaders/replace/`, its `README.md`) are loaded
//! by the layer from `target/shader-replace/`, compiled. They are compiled
//! here so that no build of the program leaves them out or behind their
//! sources: each `<16 hex>.<stage>.hlsl` into `<16 hex>.<stage>.dxil` when
//! that is missing or older than the source, any include (`*.hlsli`, `*.h`
//! under `shaders/`), or the compiler; and a `.views` or `.interface` file
//! beside a source of the same name is copied beside the output. A file that fails,
//! is misnamed, or names no source, and a subdirectory under
//! `shaders/replace`, fails the build.
//!
//! The compiler is dxc: the one `DXC` names, else on a Windows host the
//! newest of the Windows Kits, else `dxc` on the path: the file `PATH` (with
//! `PATHEXT` on Windows) gives for it, as for a bare name in `DXC`
//! (`build_support/dxc_path.rs`). Flags: `-O3` (dxc's
//! default, stated); validation on, which also writes the container's hash
//! (native D3D12 refuses a container without one outside developer mode);
//! `-Qstrip_reflect` drops the reflection part, which no runtime reads;
//! `-Qstrip_debug` defensively ensures no debug container section is emitted
//! (without `-Zi`/`-Zs`, current SDK 10.0.26100 emits none, keeping `.dxil`
//! outputs byte-for-byte identical).
//!
//! The programs of `build_support/opaque_rays.rs` are also built with every
//! ray traced opaque, into `opaque-rays/` (and its `heap-2097152/`) of the
//! output folder, for `PALMLINE_OPAQUE_RAYS=1`: their source is that file's
//! rewrite of the program's, written into `OUT_DIR` and compiled with
//! `shaders/replace` searched for its includes. The builds a run takes
//! without the switch stay as they were.
//!
//! The programs of `build_support/wide_groups.rs` are also built with their
//! wide group shape (`PALMLINE_WIDE_GROUPS` defined), into `wide-groups/`
//! (and its `heap-2097152/`), for `PALMLINE_WIDE_GROUPS=1`, the same way.
//!
//! Every program whose source `build_support/intel_xe2.rs` changes (or that
//! includes a header it changes) is also built for Intel cards, into
//! `intel-xe2/` (and its `heap-2097152/`), for `PALMLINE_INTEL_REPLACEMENTS`:
//! its rewritten source, and the rewritten headers, written into `OUT_DIR`
//! and compiled with `shaders/replace` searched for the other includes.
//!
//! The script runs again when anything under `shaders/` changes, when the
//! resolved dxc.exe does (with `DXC`, and `PATH` and `PATHEXT` when the
//! compiler is found by them; one that is no file cannot be watched, and the
//! build warns), and when the output folder does: a compiled file
//! taken out of it (to see a fault go with a replacement) is put back by the
//! next build. A build that wrote into that folder is therefore followed by
//! one more run of the script, which writes nothing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

/// The commit the program is built from, for the first line of its log
/// (`src/header.rs`): `PALMLINE_COMMIT` where the build sets it (a source
/// archive has no repository), else what git says of the checkout, with
/// `-dirty` when tracked files differ from it. "unknown" without either.
fn source_commit() {
    println!("cargo:rerun-if-env-changed=PALMLINE_COMMIT");
    println!("cargo:rerun-if-env-changed=PALMLINE_BUILD");
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git").args(args).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        (out.status.success() && !text.trim().is_empty()).then(|| text.trim().to_owned())
    };
    // A commit or a checkout moves HEAD's log (a linked worktree has its own).
    for file in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", file]) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let commit = std::env::var("PALMLINE_COMMIT").ok().filter(|c| !c.trim().is_empty()).or_else(|| {
        let commit = git(&["rev-parse", "--short=12", "HEAD"])?;
        let dirty = Command::new("git").args(["diff", "--quiet", "HEAD"]).status().is_ok_and(|s| !s.success());
        Some(if dirty { format!("{commit}-dirty") } else { commit })
    });
    let commit = commit.unwrap_or_else(|| "unknown".to_owned());
    let commit: String = commit.trim().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')).collect();
    println!("cargo:rustc-env=PALMLINE_COMMIT_BUILT={commit}");
}

#[path = "build_support/shader_sources.rs"]
mod shader_sources;
#[path = "build_support/dxc_path.rs"]
mod dxc_path;
#[path = "build_support/opaque_rays.rs"]
mod opaque_rays;
#[path = "build_support/wide_groups.rs"]
mod wide_groups;
#[path = "build_support/intel_xe2.rs"]
mod intel_xe2;
use shader_sources::source_files;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    source_commit();
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
        // The bridge a mod's menu finds by `GetProcAddress` on the program (`src/bridge.rs`).
        println!("cargo:rustc-link-arg-bins=/EXPORT:palmline_bridge_v1");
        // A `winmm.dll` proxy beside the program is loaded by `mods::load_all`,
        // not while Windows starts the process: mods that read the host's
        // name then see `PALMLINE_HOST_NAME` (`src/host_name.rs`).
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:winmm.dll");
        // Windows reads `D3D12SDKVersion` when `d3d12.dll` is loaded: on
        // its first use, after `agility::choose` set it in `main`.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:d3d12.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
        icon();
    }
    replacements();
}

/// The icon resource (module comment), linked into the program.
fn icon() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let ico = manifest.join("../../assets/palmline.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    let Some(rc) = kit_tool("rc.exe") else {
        println!("cargo:warning=no rc.exe of the Windows Kits: the program is built without its icon resource");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets it"));
    let script = out.join("palmline.rc");
    let res = out.join("palmline.res");
    let ico = ico.canonicalize().unwrap_or(ico);
    // rc reads a quoted path with doubled backslashes; a verbatim prefix it does not know.
    let path = ico.display().to_string().trim_start_matches(r"\\?\").replace('\\', r"\\");
    std::fs::write(&script, format!("1 ICON \"{path}\"\n")).expect("the resource script is written");
    let status = Command::new(&rc).args(["/nologo", "/fo"]).arg(&res).arg(&script).status();
    match status {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res.display()),
        other => println!("cargo:warning=rc.exe did not compile the icon resource ({other:?}): built without it"),
    }
}

/// A replacement's stage names and dxc's target profiles.
const STAGES: [(&str, &str); 4] = [("compute", "cs_6_6"), ("pixel", "ps_6_6"), ("vertex", "vs_6_6"), ("mesh", "ms_6_6")];

/// The target profile of a file named `<16 hex>.<stage>` (without its
/// extension); `None` for any other name.
fn profile(name: &str) -> Option<&'static str> {
    let (hash, stage) = name.split_once('.')?;
    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    STAGES.iter().find(|(s, _)| *s == stage).map(|(_, p)| *p)
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Walks `dir` for the shaders' inputs: a rerun line for every file the
/// compile reads (sources, includes, and the `.views`/`.interface` copies),
/// and the newest include's modification time, since every `.hlsl` output
/// depends on any include.
fn shader_inputs(dir: &Path, newest: &mut Option<SystemTime>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            shader_inputs(&path, newest);
            continue;
        }
        let Some(kind) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(kind, "hlsl" | "hlsli" | "h" | "views" | "interface") {
            continue;
        }
        println!("cargo:rerun-if-changed={}", path.display());
        if matches!(kind, "hlsli" | "h") {
            *newest = (*newest).max(modified(&path));
        }
    }
}

/// The compiler: a file's path wherever one can be told, so that it is
/// watched (`replacements`) and the file watched is the file run.
fn dxc() -> PathBuf {
    let named = std::env::var_os("DXC").filter(|d| !d.is_empty());
    if let Some(named) = &named
        && !dxc_path::is_bare(named)
    {
        return named.into();
    }
    if cfg!(windows)
        && named.is_none()
        && let Some(newest) = kit_tool("dxc.exe")
    {
        return newest;
    }
    // A bare name (`DXC=dxc`, or no `DXC` and no Windows Kits) is looked for
    // on the path here, not left to the system when dxc is started: cargo
    // watches files, so only a file found now can be watched, and a path
    // that changes gives another one.
    println!("cargo:rerun-if-env-changed=PATH");
    println!("cargo:rerun-if-env-changed=PATHEXT");
    let name = named.unwrap_or_else(|| "dxc".into());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let pathext = cfg!(windows).then(|| std::env::var("PATHEXT").unwrap_or_default());
    dxc_path::on_path(&name, &path, pathext.as_deref(), Path::is_file).unwrap_or_else(|| name.into())
}

/// The newest of the Windows Kits' x64 tools named `exe`; `None` on a host
/// without them.
fn kit_tool(exe: &str) -> Option<PathBuf> {
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<PathBuf> = std::fs::read_dir(kits)
        .into_iter()
        .flatten()
        .flatten()
        .map(|version| version.path().join("x64").join(exe))
        .filter(|tool| tool.is_file())
        .collect();
    found.sort();
    found.pop()
}

/// One file compiled; written beside the output and renamed, so a reader
/// never sees half a file, and on failure the old output stays.
/// `includes`, where given, is searched for `#include` (a source written
/// away from its folder).
fn compile(
    dxc: &Path,
    from: &Path,
    to: &Path,
    profile: &str,
    heap_size: Option<u32>,
    opt_flag: &str,
    includes: Option<&Path>,
) -> Result<(), String> {
    let part = to.with_extension("dxil.part");
    let mut command = Command::new(dxc);
    command.args(["-nologo", "-T", profile, "-E", "main", "-HV", "2021", "-enable-16bit-types", opt_flag, "-Qstrip_reflect", "-Qstrip_debug"]);
    if let Some(dir) = includes {
        command.arg("-I").arg(dir);
    }
    if let Some(size) = heap_size {
        // No -validator-version pin: dxc 1.8 (the current Windows SDK) rejects
        // 1.9, and the DXIL it emits is what every existing replacement uses.
        command.arg(format!("-DLARP_VIEW_HEAP_SIZE={size}u"));
    }
    let run = command
        .arg(from)
        .arg("-Fo")
        .arg(&part)
        .output()
        .map_err(|e| format!("dxc ({}) did not start: {e}; name the compiler in DXC", dxc.display()))?;
    if !run.status.success() {
        return Err(format!("{}:\n{}", from.display(), String::from_utf8_lossy(&run.stderr)));
    }
    std::fs::rename(&part, to).map_err(|e| format!("{}: {e}", to.display()))
}

/// How many dxc runs go at once. Large sources need no serial pass: dxc peaks
/// near 260 MB on the largest (3 MiB) source and near 110 MB on
/// `191ecaed66eea3b1`, so the default four workers stay near 1 GB. (#249 is the
/// driver's compiler at runtime, not dxc.)
fn parallel_jobs() -> usize {
    if let Ok(val) = std::env::var("PALMLINE_DXC_JOBS")
        && let Ok(n) = val.trim().parse::<usize>()
    {
        return n.clamp(1, 16);
    }
    std::thread::available_parallelism().map_or(2, |n| n.get().min(4))
}

/// The first line of a replacement source that is a structured build needing no `-Od` guard
/// (`shaders/replace/191ecaed66eea3b1.compute.hlsl`); the same text as `palmline-gpu`'s
/// `shader_replace::STRUCTURED_MARKER`, which reads the marker file this writes.
const STRUCTURED_MARKER: &str = "// palmline: structured tiled shadow, unguarded at -O3 on Blackwell 616-620 drivers";

fn replacements() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
    let shaders = repo.join("shaders");
    let sources = shaders.join("replace");
    let out = repo.join("target").join("shader-replace");
    println!("cargo:rerun-if-changed={}", shaders.display());
    println!("cargo:rerun-if-changed={}", out.display());
    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-env-changed=PALMLINE_DXC_JOBS");
    // The compiler is an input too: a newer dxc can emit different DXIL, and
    // an output kept from the old one would never be rebuilt. The compiler's
    // file is watched (`dxc` finds the one a bare name has on the path, and
    // watches `PATH` then); `DXC` itself is watched above. One that is no
    // file cannot be watched: say so, since its outputs are not rebuilt when
    // it is replaced.
    let compiler = dxc();
    if compiler.is_file() {
        println!("cargo:rerun-if-changed={}", compiler.display());
    } else {
        println!(
            "cargo:warning=dxc ({}) is not a file found by DXC, the Windows Kits or PATH: the compiler is not \
             cache-tracked, so replacing it does not rebuild target/shader-replace; name its file in DXC",
            compiler.display()
        );
    }
    let mut files = source_files(&sources).unwrap_or_else(|e| {
        panic!(
            "{e}; include `shaders/replace` (also in sparse checkouts); refusing incomplete build"
        )
    });
    // `source_files` lists one directory: a subdirectory under it would be
    // skipped without a word, so refuse it instead of building a smaller set.
    for path in &files {
        if path.is_dir() {
            panic!(
                "{}: subdirectories under shaders/replace are not compiled; move its files up",
                path.display()
            );
        }
    }
    files.sort();
    std::fs::create_dir_all(&out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    let mut include = None;
    shader_inputs(&shaders, &mut include);
    // The compiler is an input like an include: an output older than the
    // compiler is rebuilt, so a dxc update does not keep stale DXIL.
    if compiler.is_file() {
        include = include.max(modified(&compiler));
    }
    let mut failed: Vec<String> = Vec::new();
    let mut jobs: Vec<(PathBuf, PathBuf, &'static str, Option<u32>, &'static str, Option<&Path>)> = Vec::new();
    for path in &files {
        let (Some(name), Some(kind)) =
            (path.file_stem().and_then(|s| s.to_str()), path.extension().and_then(|e| e.to_str()))
        else {
            continue;
        };
        if !matches!(kind, "hlsl" | "views" | "interface") {
            continue;
        }
        let Some(profile) = profile(name) else {
            failed.push(format!("{}: not named <16 hex digits>.<compute|pixel|vertex|mesh>.{kind}", path.display()));
            continue;
        };
        let from = modified(path);
        if kind != "hlsl" {
            // A `.views`/`.interface` is data for the `.hlsl` of the same
            // name (the stem): one without it would be copied for nothing.
            let source = sources.join(format!("{name}.hlsl"));
            if !source.is_file() {
                failed.push(format!(
                    "{}: no source named {}",
                    path.display(),
                    source.display()
                ));
                continue;
            }
            let to = out.join(format!("{name}.{kind}"));
            if modified(&to) < from
                && let Err(e) = std::fs::copy(path, &to)
            {
                failed.push(format!("{}: {e}", to.display()));
            }
            continue;
        }
        let source = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let uses_layout = source.lines().any(|line| {
            line.trim_start().starts_with("#include") && line.contains("view_heap_layout.hlsli")
        });
        // A source whose first line is the marker is a structured build that needs no `-Od`
        // guard: the marker file beside its `-O3` build says so to the runtime
        // (`palmline-gpu` `shader_replace`), which cannot see the source. Taken away again
        // when the source loses it, so a flat build is never let through unguarded.
        let marker = out.join(format!("{name}.structured"));
        if source.lines().next().is_some_and(|line| line.trim_end() == STRUCTURED_MARKER) {
            if std::fs::read_to_string(&marker).ok().as_deref().map(str::trim_end) != Some(STRUCTURED_MARKER)
                && let Err(e) = std::fs::write(&marker, format!("{STRUCTURED_MARKER}\n"))
            {
                failed.push(format!("{}: {e}", marker.display()));
            }
        } else if marker.is_file()
            && let Err(e) = std::fs::remove_file(&marker)
        {
            failed.push(format!("{}: {e}", marker.display()));
        }
        // (built for any source of this program, structured or not, for now: the runtime
        // takes it only for a flat build, or when `PALMLINE_NVIDIA_SHADOW_REPLACE=od` asks)
        let needs_nvidia_od = name == "191ecaed66eea3b1.compute";
        let variants: Vec<(PathBuf, Option<u32>, &str)> = [
            (out.clone(), uses_layout.then_some(1_000_000), "-O3"),
        ]
        .into_iter()
        .chain(uses_layout.then(|| (out.join("heap-2097152"), Some(2_097_152), "-O3")))
        .chain(needs_nvidia_od.then(|| (out.join("nvidia-od"), uses_layout.then_some(1_000_000), "-Od")))
        .chain((needs_nvidia_od && uses_layout).then(|| {
            (out.join("nvidia-od").join("heap-2097152"), Some(2_097_152), "-Od")
        }))
        .collect();
        for (dir, heap_size, opt_flag) in variants {
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
            let to = dir.join(format!("{name}.dxil"));
            if modified(&to).is_some_and(|made| Some(made) >= from && Some(made) >= include) {
                continue;
            }
            jobs.push((path.clone(), to, profile, heap_size, opt_flag, None));
        }
    }
    let opaque = Rewrite {
        folder: "opaque-rays",
        script: "opaque_rays.rs",
        programs: &opaque_rays::OPAQUE_RAY_PROGRAMS,
        rewrite: |source| opaque_rays::opaque_variant(source).ok_or_else(|| "no ray query to trace opaque".to_owned()),
    };
    let wide = Rewrite {
        folder: "wide-groups",
        script: "wide_groups.rs",
        programs: &wide_groups::WIDE_GROUP_PROGRAMS,
        rewrite: wide_groups::wide_variant,
    };
    for rewrite in [opaque, wide] {
        rewritten_builds(&rewrite, &sources, &out, include, &mut jobs, &mut failed);
    }
    intel_builds(&sources, &files, &out, include, &mut jobs, &mut failed);
    if !jobs.is_empty() {
        // Every job runs in the pool (see `parallel_jobs`), largest first, so
        // the longest compiles never start last and run alone.
        jobs.sort_by_cached_key(|(from, ..)| std::cmp::Reverse(std::fs::metadata(from).map_or(0, |m| m.len())));
        let workers = parallel_jobs().min(jobs.len());
        let next = AtomicUsize::new(0);
        let compile_failed = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(ref from, ref to, profile, heap_size, opt_flag, includes)) = jobs.get(index) else {
                            break;
                        };
                        if let Err(e) = compile(&compiler, from, to, profile, heap_size, opt_flag, includes) {
                            compile_failed.lock().unwrap().push((index, e));
                        }
                    }
                });
            }
        });
        let mut compile_failed = compile_failed.into_inner().unwrap();
        compile_failed.sort_by_key(|(index, _)| *index);
        failed.extend(compile_failed.into_iter().map(|(_, e)| e));
    }
    assert!(failed.is_empty(), "replacement shaders:\n{}", failed.join("\n"));
}

/// Builds of some compute programs from a rewrite of their source, into a
/// folder of their own (module comment): the opaque-ray builds and the
/// wide-group builds.
struct Rewrite {
    /// The folder of the builds, in the output folder (and in `OUT_DIR`, of the sources).
    folder: &'static str,
    /// The file in `build_support/` that rewrites.
    script: &'static str,
    /// The programs, by hash.
    programs: &'static [&'static str],
    /// The rewritten source of a program's, or why it has none.
    rewrite: fn(&str) -> Result<String, String>,
}

/// The builds of `r` (module comment): each program's rewritten source into
/// `OUT_DIR`, and its compiles, for both view heaps as the program's own,
/// added to `jobs` where the output is missing or older than the source, an
/// include or the rewrite's file.
fn rewritten_builds<'a>(
    r: &Rewrite,
    sources: &'a Path,
    out: &Path,
    include: Option<SystemTime>,
    jobs: &mut Vec<(PathBuf, PathBuf, &'static str, Option<u32>, &'static str, Option<&'a Path>)>,
    failed: &mut Vec<String>,
) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("build_support").join(r.script);
    println!("cargo:rerun-if-changed={}", script.display());
    let newest = include.max(modified(&script));
    let work = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join(r.folder);
    std::fs::create_dir_all(&work).unwrap_or_else(|e| panic!("{}: {e}", work.display()));
    for hash in r.programs {
        let name = format!("{hash}.compute");
        let path = sources.join(format!("{name}.hlsl"));
        let Some(from) = modified(&path) else {
            failed.push(format!("{}: missing (named in build_support/{})", path.display(), r.script));
            continue;
        };
        let source = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                failed.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        let variant = match (r.rewrite)(&source) {
            Ok(variant) => variant,
            Err(why) => {
                failed.push(format!("{}: {why} (build_support/{})", path.display(), r.script));
                continue;
            }
        };
        let uses_layout = source
            .lines()
            .any(|line| line.trim_start().starts_with("#include") && line.contains("view_heap_layout.hlsli"));
        let variants = [(out.join(r.folder), uses_layout.then_some(1_000_000))]
            .into_iter()
            .chain(uses_layout.then(|| (out.join(r.folder).join("heap-2097152"), Some(2_097_152))));
        let mut written = None;
        for (dir, heap_size) in variants {
            std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
            let to = dir.join(format!("{name}.dxil"));
            if modified(&to).is_some_and(|made| made >= from && Some(made) >= newest) {
                continue;
            }
            let at = written.get_or_insert_with(|| {
                let at = work.join(format!("{name}.hlsl"));
                std::fs::write(&at, &variant).map(|()| at.clone()).map_err(|e| format!("{}: {e}", at.display()))
            });
            match at {
                Ok(at) => jobs.push((at.clone(), to, "cs_6_6", heap_size, "-O3", Some(sources))),
                Err(e) => {
                    failed.push(e.clone());
                    break;
                }
            }
        }
    }
}

/// Writes `text` to `path` unless the file holds it already (its time then stays).
fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).is_ok_and(|held| held == text) {
        return Ok(());
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The Intel builds (module comment, `build_support/intel_xe2.rs`): the rewritten headers
/// and sources into `OUT_DIR`, and their compiles, for both view heaps as the program's
/// own, added to `jobs` where the output is missing or older than the source, an include or
/// the rewrite's file. An Intel build left from a source that no longer needs one is taken
/// out, so a run never reads a stale one.
fn intel_builds<'a>(
    sources: &'a Path,
    files: &[PathBuf],
    out: &Path,
    include: Option<SystemTime>,
    jobs: &mut Vec<(PathBuf, PathBuf, &'static str, Option<u32>, &'static str, Option<&'a Path>)>,
    failed: &mut Vec<String>,
) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("build_support").join("intel_xe2.rs");
    println!("cargo:rerun-if-changed={}", script.display());
    let newest = include.max(modified(&script));
    let work = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("intel-xe2");
    std::fs::create_dir_all(&work).unwrap_or_else(|e| panic!("{}: {e}", work.display()));
    let dir = out.join("intel-xe2");
    let wide = dir.join("heap-2097152");
    for at in [&dir, &wide] {
        std::fs::create_dir_all(at).unwrap_or_else(|e| panic!("{}: {e}", at.display()));
    }
    if let Err(e) = write_if_changed(&work.join(intel_xe2::GUARDS_HEADER_NAME), intel_xe2::GUARDS_HEADER) {
        failed.push(e);
        return;
    }
    // The headers the rewrite changes, written beside the rewritten sources so that their
    // `#include` finds those first.
    let mut headers = Vec::new();
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "hlsli")) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                failed.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        if let Some(variant) = intel_xe2::guard_committed(&text) {
            if let Err(e) = write_if_changed(&work.join(name), &variant) {
                failed.push(e);
            }
            headers.push(name.to_owned());
        }
    }
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "hlsl")) {
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        let Some(profile) = profile(name) else { continue };
        let (Some(from), Ok(source)) = (modified(path), std::fs::read_to_string(path)) else {
            failed.push(format!("{}: unreadable", path.display()));
            continue;
        };
        let includes_changed = source.lines().any(|line| {
            line.trim_start().starts_with("#include") && headers.iter().any(|h| line.contains(h.as_str()))
        });
        let variant = intel_xe2::intel_variant(&source);
        let outputs = [dir.join(format!("{name}.dxil")), wide.join(format!("{name}.dxil"))];
        if variant.is_none() && !includes_changed {
            for stale in &outputs {
                let _ = std::fs::remove_file(stale);
            }
            continue;
        }
        let at = work.join(format!("{name}.hlsl"));
        if let Err(e) = write_if_changed(&at, variant.as_deref().unwrap_or(&source)) {
            failed.push(e);
            continue;
        }
        let uses_layout = source
            .lines()
            .any(|line| line.trim_start().starts_with("#include") && line.contains("view_heap_layout.hlsli"));
        let [own, wide_to] = outputs;
        if !uses_layout {
            let _ = std::fs::remove_file(&wide_to);
        }
        let variants = [(own, uses_layout.then_some(1_000_000))]
            .into_iter()
            .chain(uses_layout.then_some((wide_to, Some(2_097_152))));
        for (to, heap_size) in variants {
            if modified(&to).is_some_and(|made| made >= from && Some(made) >= newest) {
                continue;
            }
            jobs.push((at.clone(), to, profile, heap_size, "-O3", Some(sources)));
        }
    }
}
