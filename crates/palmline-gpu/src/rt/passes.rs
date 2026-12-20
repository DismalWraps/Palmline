//! Our compute passes ([`Pass`]): the instance arrays of top levels, the
//! copies of positions, and the barriers between them.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use windows::core::{PCSTR, s};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

use super::Copies;
#[cfg(feature = "diagnostics")]
use super::{C, C_NAMED_ENDED};
use super::blocks::range_at;
use super::calls::Job;
#[cfg(feature = "diagnostics")]
use super::hits::{ENDED, with};
use super::inputs::top_asks;
use super::pool::{POS, Range, X_ARRAYS_MOVED, X_TRIANGLES, X_WRITTEN, allocate, triangles_of};
#[cfg(feature = "diagnostics")]
use super::pool::{NONE, X_WITH, X_WITHOUT};

/// Thread groups a pass of ours dispatches at most in x; its threads step by the threads
/// dispatched (D3D12's limit is 65535).
pub(super) const MOST_GROUPS: u32 = 65535;

/// The top levels' instance arrays by the structure's name, from its first build until the
/// title gives the memory at that name back ([`arrays_end`]). Taken with no other lock of this
/// module held but the pool's inside it.
static ARRAYS: Mutex<BTreeMap<u64, Arc<Range>>> = Mutex::new(BTreeMap::new());

pub(super) fn arrays() -> std::sync::MutexGuard<'static, BTreeMap<u64, Arc<Range>>> {
    ARRAYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title gives `len` bytes of structure memory at `at` back: the instance arrays of the
/// top levels named there go (a list or record that holds one keeps it until it is reset or
/// replaced).
pub(super) fn arrays_end(at: u64, len: u64) {
    let ended: Vec<Arc<Range>> = {
        let mut a = arrays();
        let names: Vec<u64> = a.range(at..at + len.max(1)).map(|(&n, _)| n).collect();
        names.into_iter().filter_map(|n| a.remove(&n)).collect()
    };
    drop(ended);
}

/// The range of top-level `job`'s instance array: one for the structure's name, at one place
/// from its first build on. The structure is built in place at its name, so a list recorded
/// before a build and run after it traces the new structure: the array it bound when it was
/// recorded ([`structure`]) must be the one that build writes, in the same list order. So the
/// array is made for every count the title can build there: the largest count it asked a
/// top-level size for that fits the range it gave the structure ([`TOP_ASKS`]: its capacity),
/// and no less than this build's. A build of more instances than the array holds gets a new
/// one at another place (counted: must be 0; a list recorded before then reads the old one,
/// which is short of the new structure's instances). `None` when the pool has no room
/// (counted): only an empty top level is still built, and the structure there ends where the
/// builds are recorded, in the order of the call's builds.
pub(super) fn instance_array(job: &Job) -> Option<Arc<Range>> {
    let len = u64::from(job.count) * 4;
    if let Some(r) = arrays().get(&job.dest).filter(|r| r.len >= len) {
        return Some(r.clone());
    }
    // (the title's arena entries take a lock of its own: with none of ours held)
    let given = range_at(job.dest).map_or(0, |r| r.range);
    let most = top_asks().range(..=given).map(|(_, &count)| count).max().unwrap_or(0);
    let made = allocate(u64::from(most.max(job.count)) * 4, 0, true)?;
    if arrays().insert(job.dest, made.clone()).is_some() {
        POS[X_ARRAYS_MOVED].fetch_add(1, Ordering::Relaxed);
    }
    Some(made)
}

/// The 16-byte aligned address and the bias from it of a view a position copy reads.
pub(super) fn copy_view(address: u64) -> (u64, u32) {
    (address & !15, (address & 15) as u32)
}

/// Records [`TRIANGLES`] for each bottom level of `writes` (its job in `jobs`, its range):
/// one dispatch a geometry, from the geometry descriptions as the build takes them (the
/// decoded indices and positions in place of the console's formats).
pub(super) fn write_copies(copies: &Copies, l: &HostList, jobs: &[Job], writes: &[(usize, Arc<Range>)]) {
    l.used_pipeline("[layer: position copies]");
    crate::cardzones::own(l, "layer: position copies for the builds");
    copies.triangles.bind(l);
    for (k, range) in writes {
        let job = &jobs[*k];
        let geometries = job.geometries.len() as u32;
        let mut first = 0u32;
        for (g, d) in job.geometries.iter().enumerate() {
            let triangles = triangles_of(d);
            // SAFETY: triangle descriptions (`geometry` makes only those).
            let t = unsafe { d.Anonymous.Triangles };
            let index_size = match t.IndexFormat {
                DXGI_FORMAT_R16_UINT => 2,
                DXGI_FORMAT_R32_UINT => 4,
                _ => 0,
            };
            // (a view nothing reads, where a geometry has no such buffer: the vertices', or the
            // pool's)
            let any = if t.VertexBuffer.StartAddress != 0 { t.VertexBuffer.StartAddress } else { copies.gpu };
            let (vb, vbias) = copy_view(any);
            let (ib, ibias) = copy_view(if index_size != 0 && t.IndexBuffer != 0 { t.IndexBuffer } else { any });
            let (tf, tbias) = copy_view(if t.Transform3x4 != 0 { t.Transform3x4 } else { any });
            let groups = triangles.div_ceil(64).clamp(1, MOST_GROUPS);
            let constants = [
                triangles,
                first,
                g as u32,
                geometries,
                t.VertexFormat.0 as u32,
                t.VertexBuffer.StrideInBytes as u32,
                t.VertexCount,
                vbias,
                index_size,
                ibias,
                u32::from(t.Transform3x4 != 0),
                tbias,
                groups * 64,
                0,
                0,
                0,
            ];
            // SAFETY: an open list; the inputs live while the list holds them (their copies, the
            // call's decode buffer), the pool as long as the process.
            unsafe {
                l.list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
                l.list.SetComputeRootShaderResourceView(1, vb);
                l.list.SetComputeRootShaderResourceView(2, ib);
                l.list.SetComputeRootShaderResourceView(3, tf);
                l.list.SetComputeRootUnorderedAccessView(4, copies.gpu + range.at);
                l.list.Dispatch(groups, 1, 1);
            }
            first += triangles;
        }
        l.hold(Box::new(range.clone()));
        POS[X_WRITTEN].fetch_add(1, Ordering::Relaxed);
        POS[X_TRIANGLES].fetch_add(u64::from(first), Ordering::Relaxed);
    }
}

/// Counts (diagnostics) the instances of a top-level build (`described`, as the call read them)
/// whose bottom level has a copy, and those whose bottom level has a host structure without
/// one, by the instance pass's table of (title, host) pairs and the copies' offsets beside it;
/// and those that name no host structure at an address whose structure ended with its memory
/// ([`ENDED`]).
#[cfg(feature = "diagnostics")]
pub(super) fn count_instances(described: &[[u32; 16]], table: &[u64], offsets: &[u32]) {
    let (mut with, mut without) = (0u64, 0u64);
    let mut unnamed: Vec<u64> = Vec::new();
    for d in described {
        let bottom = u64::from(d[14]) | u64::from(d[15]) << 32;
        if bottom == 0 {
            continue;
        }
        // (the table's title addresses are sorted, as the pass searches them)
        let (mut lo, mut hi) = (0, offsets.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if table[2 * mid] < bottom {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < offsets.len() && table[2 * lo] == bottom {
            if offsets[lo] != NONE {
                with += 1;
            } else {
                without += 1;
            }
        } else {
            unnamed.push(bottom);
        }
    }
    POS[X_WITH].fetch_add(with, Ordering::Relaxed);
    POS[X_WITHOUT].fetch_add(without, Ordering::Relaxed);
    if !unnamed.is_empty() {
        let n = self::with(&ENDED, |e| unnamed.iter().filter(|a| e.contains_key(a)).count());
        C[C_NAMED_ENDED].fetch_add(n as u64, Ordering::Relaxed);
    }
}

/// Records the wait `wait` on one side of a structure copy, under Wine only.
/// vkd3d-proton turns the UAV barriers around the copy into a barrier on the
/// build and trace stages. The Vulkan spec allows that, but on NVIDIA's
/// driver it did not hold the copy back: loads that compact many structures
/// faulted the card (an MMU fault at an address never mapped) until a barrier
/// named the copy stage. On Windows the UAV barriers are enough, and nothing
/// is recorded.
pub(super) fn structure_copy_wait(l: &HostList, wait: crate::barriers::Wait) {
    if crate::host::on_wine() {
        crate::barriers::wait(l, wait);
    }
}

pub(super) fn uav_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
        },
    }
}

pub(super) fn uav_barrier_for(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
            }),
        },
    }
}

// ---- our passes ----

/// A compute pass of ours.
pub(super) struct Pass {
    pub(crate) root: ID3D12RootSignature,
    pub(crate) pso: ID3D12PipelineState,
}

impl Pass {
    pub(super) fn bind(&self, l: &HostList) {
        // SAFETY: an open list; the objects live as long as the process.
        unsafe {
            l.list.SetComputeRootSignature(&self.root);
            l.list.SetPipelineState(&self.pso);
        }
    }
}

/// Root parameters: `constants` constants at b0, then root SRVs and UAVs from register 0 each.
pub(super) struct RootShape {
    constants: u32,
    srvs: u32,
    uavs: u32,
}

impl RootShape {
    /// Its root constants.
    #[cfg(test)]
    pub(super) fn constants(&self) -> u32 {
        self.constants
    }
}

/// [`super::shaders::DECODE`]: triangles, swap, bias, vertex count, bytes.
pub(super) const DECODE_ROOT: RootShape = RootShape { constants: 5, srvs: 1, uavs: 1 };

/// [`super::shaders::POSITIONS`]: vertices, stride, bias, one unused.
pub(super) const POSITIONS_ROOT: RootShape = RootShape { constants: 4, srvs: 1, uavs: 1 };

/// [`INSTANCES`]: the copies' offsets beside the table (t2), the instance array (u2).
pub(super) const INSTANCES_ROOT: RootShape = RootShape { constants: 4, srvs: 3, uavs: 3 };

pub(super) const TRIANGLES_ROOT: RootShape = RootShape { constants: 16, srvs: 3, uavs: 1 };

pub(super) const COPY_ROOT: RootShape = RootShape { constants: 4, srvs: 0, uavs: 1 };

/// `super::hold`'s fallbacks of held outputs: dwords, value, step; the output (u0).
pub(super) const FILL_ROOT: RootShape = RootShape { constants: 3, srvs: 0, uavs: 1 };

/// Whether a failed compile of a pass of ours, `errors` its error text, is the compiler's
/// failing and not our source's. Microsoft's 2013 compiler says `unrecognized compiler target`
/// (it does not know `cs_5_1`). A Wine builtin (vkd3d-shader) lacks `RWByteAddressBuffer`
/// methods and says `Method 'Load4' is not defined on type …` or `Method 'InterlockedAdd' is not
/// defined on type …`: the `is not defined on type` match catches both, and `Load4` is also
/// matched by name. Wine 9's builtin fails every compile with E_NOTIMPL and no error text.
pub(crate) fn compiler_hint(errors: Option<&str>) -> bool {
    errors.is_none_or(|e| {
        e.trim().is_empty()
            || e.contains("unrecognized compiler target")
            || e.contains("is not defined on type")
            || e.contains("Load4")
    })
}

/// One of our passes, `source` compiled for a root signature of `shape`.
pub(super) fn pass(device: &ID3D12Device, what: &str, source: &str, shape: &RootShape) -> Option<Pass> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if compiled.is_err() {
        let text = errors.map(|e| {
            // SAFETY: the blob's own bytes.
            let b = unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) };
            String::from_utf8_lossy(b).into_owned()
        });
        if compiler_hint(text.as_deref()) && crate::host::on_wine() {
            tracing::warn!(
                what,
                errors = text.unwrap_or_default(),
                "host ray tracing: a pass of ours does not compile (run `linux/setup.sh` to install or update the compiler. If this error persists with a Wine builtin, retry with `--force-d3dcompiler`)"
            );
        } else {
            tracing::warn!(what, errors = text.unwrap_or_default(), "host ray tracing: a pass of ours does not compile");
        }
        return None;
    }
    let code = code?;
    let mut params = vec![crate::host::root_param_constants(0, shape.constants)];
    params.extend((0..shape.srvs).map(|r| crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, r)));
    params.extend((0..shape.uavs).map(|r| crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, r)));
    let root = crate::host::root_signature_from_params(device, &params).ok()?;
    // SAFETY: the blob's own bytes; the root signature outlives the call.
    let pso = unsafe {
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
            ..Default::default()
        })
    };
    match pso {
        Ok(pso) => Some(Pass { root, pso }),
        Err(e) => {
            tracing::warn!(what, error = %e, "host ray tracing: a pass of ours has no pipeline");
            None
        }
    }
}

/// The bytes [`DECODE`] writes for `triangles` triangles, on 256 bytes: 12 a pair.
pub(super) fn decoded_indices(triangles: u32) -> u64 {
    (u64::from(triangles.div_ceil(2)) * 12).next_multiple_of(256)
}

/// The resources a structure copy ([`copied`](super::calls::copied)) needs a UAV barrier on
/// before it, each once: the source, the destination where it is another buffer (a buffer the
/// list built into or read before), and the positions pool when the copy also copies positions.
/// The first `len` of the array count.
pub(super) fn pre_copy_uav_targets<T: Copy + Eq>(from: T, dest: T, pool: Option<T>) -> ([T; 3], usize) {
    let mut out = [from; 3];
    let mut len = 1;
    if dest != from {
        out[len] = dest;
        len += 1;
    }
    if let Some(p) = pool
        && !out[..len].contains(&p)
    {
        out[len] = p;
        len += 1;
    }
    (out, len)
}

#[cfg(test)]
mod decode_pass_tests {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::core::{PCSTR, s};

    use super::super::shaders::{DECODE, POSITIONS};
    use super::{DECODE_ROOT, POSITIONS_ROOT, RootShape};

    /// The dwords of a pass's `cbuffer C` (all `uint`).
    fn constants_of(source: &str) -> u32 {
        let line = source.lines().find(|l| l.starts_with("cbuffer C")).expect("a cbuffer C");
        line.matches("uint ").count() as u32
    }

    /// The bounded decode and the sanitising positions pass compile as the host compiles
    /// them, and each root shape gives its pass as many constants as its cbuffer has
    /// (larpcity c5f9a1d: the decode has 5, the positions keep 4).
    #[test]
    fn decode_and_positions_compile_with_their_root_constants() {
        for (name, source, shape) in [("DECODE", DECODE, &DECODE_ROOT), ("POSITIONS", POSITIONS, &POSITIONS_ROOT)] {
            let RootShape { constants, srvs, uavs } = shape;
            assert_eq!(*constants, constants_of(source), "{name}");
            assert_eq!((*srvs, *uavs), (1, 1), "{name}");
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            // SAFETY: static source and literals live for the call; out pointers ours.
            let res = unsafe {
                D3DCompile(
                    source.as_ptr().cast(),
                    source.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            let text = errors.map(|e| {
                // SAFETY: the blob's own bytes.
                let b = unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) };
                String::from_utf8_lossy(b).into_owned()
            });
            assert!(res.is_ok(), "{name} does not compile: {res:?} {text:?}");
        }
        assert_eq!(constants_of(DECODE), 5);
        assert_eq!(constants_of(POSITIONS), 4);
    }

    /// The positions pass's bound is 1e10's bits: a larger magnitude, an infinity or a NaN
    /// is over it.
    #[test]
    fn the_positions_bound_is_1e10() {
        assert_eq!(1e10f32.to_bits(), 0x5015_02F9);
        assert!(POSITIONS.contains("0x501502F9u"));
        for x in [f32::INFINITY, f32::NAN, 1.0001e10, -2e10] {
            assert!(x.to_bits() & 0x7FFF_FFFF > 0x5015_02F9, "{x}");
        }
        for x in [0.0f32, -0.0, 1e10, -1e10, 12345.678, f32::MIN_POSITIVE] {
            assert!(x.to_bits() & 0x7FFF_FFFF <= 0x5015_02F9, "{x}");
        }
    }
}

#[cfg(test)]
mod pre_copy_tests {
    use super::pre_copy_uav_targets;

    #[test]
    fn a_copy_waits_on_source_destination_and_pool_each_once() {
        let (t, n) = pre_copy_uav_targets(1u32, 2, Some(3));
        assert_eq!(&t[..n], &[1, 2, 3]);
        let (t, n) = pre_copy_uav_targets(1u32, 2, None);
        assert_eq!(&t[..n], &[1, 2]);
        // Source and destination in one buffer.
        let (t, n) = pre_copy_uav_targets(1u32, 1, Some(3));
        assert_eq!(&t[..n], &[1, 3]);
        let (t, n) = pre_copy_uav_targets(1u32, 1, None);
        assert_eq!(&t[..n], &[1]);
        let (t, n) = pre_copy_uav_targets(1u32, 2, Some(2));
        assert_eq!(&t[..n], &[1, 2]);
    }
}
