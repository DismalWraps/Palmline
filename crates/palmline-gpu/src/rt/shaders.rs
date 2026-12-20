//! The HLSL sources of our passes: the packed index decode, the quantised
//! positions, the instance descriptions, the triangles' copy and the pool copy.

/// The console's packed index buffer (DXGI format 53) as 16-bit
/// indices (R16_UINT, what the title's prebuilds are told; an index is one of the buffer's
/// 16-bit values), in triangle order, one pair of triangles a thread: the pair's six indices are
/// three whole dwords at 12 bytes a pair, so no two threads write one dword (a store to a
/// `RWStructuredBuffer<uint>` is of dwords). The last pair of an odd count has a second triangle of
/// 0 0 0, past the build's index count. At `bias` bytes into t0: a 12-byte header (dword 0 bits
/// 16:0 the block records, dword 1 the triangle dwords), the 16-byte block records, a dword per
/// triangle (corners in bits 6:0, 13:7, 20:14, block in 31:21), then the 16-bit indices; a
/// block's base in indices is its record's dword 0 bit 14 << 16 | dword 1 bits 15:0. A triangle
/// past the triangle dwords is 0 0 0. `swap`: corners 0 and 2 change places (the geometry's
/// stride bit 15).
///
/// Bounded (larpcity c5f9a1d, #2004, by egemego): t0 is a root view, which has no bounds, so
/// every read stays inside the `ib_bytes` bytes of the packed buffer, a triangle's block must
/// be one of the header's, and an index must be under the geometry's `vertex_count`; a
/// triangle that is not is 0 0 0, and a buffer whose header does not fit decodes to 0 0 0
/// whole. A packed buffer the title has not finished writing, or a corrupt one, read past
/// the copy or gave indices past the vertices, and the build then hung or lost the device.
pub(super) const DECODE: &str = r"
cbuffer C : register(b0) { uint triangles; uint swap; uint bias; uint vertex_count; uint ib_bytes; };
StructuredBuffer<uint> ib : register(t0);
RWStructuredBuffer<uint> outb : register(u0);
uint u16at(uint o) {
    uint a = bias + o;
    uint w = ib[a >> 2u];
    return (w >> ((a & 2u) * 8u)) & 0xFFFFu;
}
uint3 corners(uint t, uint first, uint words, uint blocks, uint at) {
    if (t >= triangles || t >= words) return uint3(0u, 0u, 0u);
    uint tri = ib[(bias + first + 4u * t) >> 2u];
    uint id = tri >> 21;
    if (id >= blocks) return uint3(0u, 0u, 0u);
    uint rw = (bias + 12u + 16u * id) >> 2u;
    uint2 rec = uint2(ib[rw], ib[rw + 1u]);
    uint base = (((rec.x >> 14) & 1u) << 16) | (rec.y & 0xFFFFu);
    uint c0 = tri & 0x7Fu;
    uint c1 = (tri >> 7) & 0x7Fu;
    uint c2 = (tri >> 14) & 0x7Fu;
    if (swap != 0u) { uint c = c0; c0 = c2; c2 = c; }
    uint max_c = max(c0, max(c1, c2));
    uint max_off = 2u * (base + max_c);
    uint stream_bytes = ib_bytes - at;
    if (stream_bytes < 4u || (max_off & ~3u) > stream_bytes - 4u) return uint3(0u, 0u, 0u);
    uint3 v = uint3(u16at(at + 2u * (base + c0)), u16at(at + 2u * (base + c1)), u16at(at + 2u * (base + c2)));
    if (v.x >= vertex_count || v.y >= vertex_count || v.z >= vertex_count) {
        return uint3(0u, 0u, 0u);
    }
    return v;
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint p = id.x;
    if (2u * p >= triangles) return;
    uint ow = 3u * p;
    // The header's two dwords and every block record inside the buffer, then the triangle
    // dwords; else the pair is 0 0 0.
    if (vertex_count == 0u || ib_bytes < 12u) {
        outb[ow] = 0u;
        outb[ow + 1u] = 0u;
        outb[ow + 2u] = 0u;
        return;
    }
    uint bw = bias >> 2u;
    uint blocks = ib[bw] & 0x1FFFFu;
    uint words = ib[bw + 1u];
    uint first = 12u + 16u * blocks;
    if (first > ib_bytes || words > ((ib_bytes - first) >> 2)) {
        outb[ow] = 0u;
        outb[ow + 1u] = 0u;
        outb[ow + 2u] = 0u;
        return;
    }
    uint at = first + 4u * words;
    uint3 a = corners(2u * p, first, words, blocks, at);
    uint3 b = corners(2u * p + 1u, first, words, blocks, at);
    outb[ow] = a.x | (a.y << 16);
    outb[ow + 1u] = a.z | (b.x << 16);
    outb[ow + 2u] = b.y | (b.z << 16);
}
";

/// Bytes of vertex format 16's header before the vertex buffer ([`POSITIONS`]).
pub(super) const HEADER: u64 = 32;

/// [`POSITIONS`] on the CPU, for the report: one vertex (dwords `d0`, `d1`) with its geometry's
/// header (8 dwords).
#[cfg(feature = "diagnostics")]
pub(super) fn quantised(header: &[u32; 8], d0: u32, d1: u32) -> [f64; 3] {
    let q = [d0 >> 8, ((d1 & 0xFFFF) << 8) | (d0 & 0xFF), d1 >> 16];
    let p: [f32; 3] = std::array::from_fn(|i| q[i] as f32 * f32::from_bits(header[4 + i]) + f32::from_bits(header[i]));
    let p = p.map(f64::from);
    match header[3] {
        0 => [p[2], p[1], p[0]],
        1 => [p[1], p[2], p[0]],
        _ => p,
    }
}

/// The console's vertex format 16, a quantised position of 8 bytes, as the console's builder
/// decodes it (`LeafRehydration` block 404), written as R32G32B32_FLOAT
/// for every vertex of a geometry, one vertex a thread. [`HEADER`] bytes before the vertex
/// buffer (at `bias` bytes into t0): the offset (3 floats) and a mode dword, then the scale (3
/// floats) at -16. A vertex is two dwords d0, d1 at the stride's step: a = d0 bits 31:8, b = d1
/// bits 15:0 << 8 | d0 bits 7:0, c = d1 bits 31:16, as unsigned integers;
/// p = (a, b, c) * scale + offset per component. The mode orders p's components as x, y, z:
/// 0 (p2, p1, p0), 1 (p1, p2, p0), any other (p0, p1, p2).
///
/// A vertex with a component that is NaN, infinite or of magnitude over 1e10 (bits over
/// 0x501502F9) is written as a quiet NaN in all three: a triangle with a NaN vertex is an
/// inactive one in a D3D12 build, where infinities and huge boxes could stall or break the
/// build (larpcity c5f9a1d, #2004).
pub(super) const POSITIONS: &str = r"
cbuffer C : register(b0) { uint vertices; uint stride; uint bias; uint unused; };
StructuredBuffer<uint> vb : register(t0);
RWStructuredBuffer<uint> outb : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x;
    if (v >= vertices) return;
    uint hw = bias >> 2u;
    uint4 head = uint4(vb[hw], vb[hw + 1u], vb[hw + 2u], vb[hw + 3u]);
    float3 offset = asfloat(head.xyz);
    uint sw = (bias + 16u) >> 2u;
    float3 scale = asfloat(uint3(vb[sw], vb[sw + 1u], vb[sw + 2u]));
    uint dw = (bias + 32u + stride * v) >> 2u;
    uint2 d = uint2(vb[dw], vb[dw + 1u]);
    float3 q = float3(float(d.x >> 8), float(((d.y & 0xFFFFu) << 8) | (d.x & 0xFFu)), float(d.y >> 16));
    float3 p = q * scale + offset;
    float3 o = head.w == 0u ? p.zyx : (head.w == 1u ? p.yzx : p);
    uint3 u = asuint(o);
    uint3 m = u & 0x7FFFFFFFu;
    // Map NaN, +/-Inf, or |coord| > 1e10 (0x501502F9) to quiet NaN (DXR inactive triangle).
    if (m.x > 0x501502F9u || m.y > 0x501502F9u || m.z > 0x501502F9u) {
        u = uint3(0x7FC00000u, 0x7FC00000u, 0x7FC00000u);
    }
    uint ow = 3u * v;
    outb[ow] = u.x;
    outb[ow + 1u] = u.y;
    outb[ow + 2u] = u.z;
}
";

/// The title's instance descriptions (64 bytes, the bottom level's title address at +56) with
/// that address replaced by its host structure's, found in the table of (title, host) pairs
/// sorted by title address, and with the flags byte (+55) cut to the four D3D12 instance flags
/// (the title's `rt_instance_flags_to_d3d12` can set 0xC0 there, which is no D3D12 flag). An instance whose structure is not there gets mask 0 and no
/// structure (it stays in its place, so instance indices do not move), and is counted. An
/// instance whose transform holds a value that is no number, infinite or past 1e10, or that
/// flattens it to nothing (a ray goes into an instance by the transform's inverse, and that one
/// has none), gets mask 0 and the identity: a top level built over one sends rays into boxes
/// that are no numbers, and cards were reported to stop for good in the passes that trace it.
/// It keeps its structure, so that an update finds it as the build left it.
///
/// With `NO_HITS` defined ([`instances_source`], `PALMLINE_RT_NO_HITS`) every instance gets
/// mask 0.
///
/// Beside the table, a dword an entry (t2), the pool
/// offset of the entry's copy or [`NONE`]; instance i's goes to dword i of the instance array
/// (u2), [`NONE`] for an instance that names no bottom level or one with no host structure.
pub(super) const INSTANCES: &str = r"
cbuffer C : register(b0) { uint count; uint entries; uint bias; uint unused; };
StructuredBuffer<uint> src : register(t0);
StructuredBuffer<uint> table : register(t1);
RWStructuredBuffer<uint> outb : register(u0);
RWStructuredBuffer<uint> misses : register(u1);
StructuredBuffer<uint> copies : register(t2);
RWStructuredBuffer<uint> arrayb : register(u2);
bool before(uint2 a, uint2 b) { return a.y < b.y || (a.y == b.y && a.x < b.x); }
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= count) return;
    uint sw = (bias + 64u * i) >> 2u;
    uint4 d0 = uint4(src[sw], src[sw + 1u], src[sw + 2u], src[sw + 3u]);
    uint4 d1 = uint4(src[sw + 4u], src[sw + 5u], src[sw + 6u], src[sw + 7u]);
    uint4 d2 = uint4(src[sw + 8u], src[sw + 9u], src[sw + 10u], src[sw + 11u]);
    uint4 d3 = uint4(src[sw + 12u], src[sw + 13u], src[sw + 14u], src[sw + 15u]);
    // Of the flags byte only the four D3D12 instance flags: the title's can hold 0xC0.
    d3.y &= 0x0FFFFFFFu;
    // (0x501502F9: 1e10, as the positions' pass has it)
    bool bad = any((d0 & 0x7FFFFFFFu) > 0x501502F9u) || any((d1 & 0x7FFFFFFFu) > 0x501502F9u)
        || any((d2 & 0x7FFFFFFFu) > 0x501502F9u);
    if (!bad) bad = abs(dot(asfloat(d0.xyz), cross(asfloat(d1.xyz), asfloat(d2.xyz)))) < 1e-20;
    if (bad) {
        d0 = asuint(float4(1.0, 0.0, 0.0, 0.0));
        d1 = asuint(float4(0.0, 1.0, 0.0, 0.0));
        d2 = asuint(float4(0.0, 0.0, 1.0, 0.0));
        d3.x &= 0x00FFFFFFu;
    }
#ifdef NO_HITS
    d3.x &= 0x00FFFFFFu;
#endif
    uint2 blas = d3.zw;
    uint copy = 4294967295u;
    if (blas.x != 0u || blas.y != 0u) {
        uint lo = 0u;
        uint hi = entries;
        while (lo < hi) {
            uint mid = (lo + hi) / 2u;
            uint tw = 4u * mid;
            if (before(uint2(table[tw], table[tw + 1u]), blas)) lo = mid + 1u; else hi = mid;
        }
        bool found = false;
        if (lo < entries) {
            uint tw = 4u * lo;
            uint2 k = uint2(table[tw], table[tw + 1u]);
            found = k.x == blas.x && k.y == blas.y;
        }
        if (found) {
            uint tw = 4u * lo;
            d3.zw = uint2(table[tw + 2u], table[tw + 3u]);
            copy = copies[lo];
        } else {
            d3.x &= 0x00FFFFFFu;
            d3.zw = uint2(0u, 0u);
            uint was;
            InterlockedAdd(misses[0], 1u, was);
        }
    }
    uint ow = 16u * i;
    outb[ow] = d0.x; outb[ow + 1u] = d0.y; outb[ow + 2u] = d0.z; outb[ow + 3u] = d0.w;
    outb[ow + 4u] = d1.x; outb[ow + 5u] = d1.y; outb[ow + 6u] = d1.z; outb[ow + 7u] = d1.w;
    outb[ow + 8u] = d2.x; outb[ow + 9u] = d2.y; outb[ow + 10u] = d2.z; outb[ow + 11u] = d2.w;
    outb[ow + 12u] = d3.x; outb[ow + 13u] = d3.y; outb[ow + 14u] = d3.z; outb[ow + 15u] = d3.w;
    arrayb[i] = copy;
}
";

/// [`INSTANCES`], with its `NO_HITS` defined or not.
pub(super) fn instances_source(no_hits: bool) -> String {
    format!("{}{INSTANCES}", if no_hits { "#define NO_HITS 1\n" } else { "" })
}

/// A bottom level's copy of its triangles' positions ([`Range`]), one geometry a dispatch,
/// from the inputs its build reads: vertices at `vbias` bytes into t0 (stride, count, the DXGI
/// format the build takes: the decoded format 16 is R32G32B32_FLOAT), indices at `ibias` into
/// t1 (2 or 4 bytes; 0: none, the vertices in threes), the Transform3x4 at `tbias` into t2
/// (when `transform`), into u0 from the range's start. A vertex is decoded as D3D12 reads it:
/// UNORM n / (2^b - 1), SNORM max(n / (2^(b-1) - 1), -1), a two-component format's z 0, a
/// fourth component not read. An index past the vertices reads the last vertex (a root view
/// has no bounds). Thread 0 writes the geometry's dword of the header (and the first
/// geometry's the count, the last's the total); the threads step by `threads`.
pub(super) const TRIANGLES: &str = r"
cbuffer C : register(b0) {
    uint triangles; uint first; uint geometry; uint geometries;
    uint format; uint stride; uint vertices; uint vbias;
    uint index_size; uint ibias; uint transform; uint tbias;
    uint threads; uint unused0; uint unused1; uint unused2;
};
StructuredBuffer<uint> vb : register(t0);
StructuredBuffer<uint> ib : register(t1);
StructuredBuffer<uint> tf : register(t2);
RWStructuredBuffer<uint> outb : register(u0);
uint byte_at(uint a) { return (vb[a >> 2u] >> ((a & 3u) * 8u)) & 0xFFu; }
uint half_at(uint a) { return (vb[a >> 2u] >> ((a & 2u) * 8u)) & 0xFFFFu; }
float unorm16(uint h) { return float(h) / 65535.0; }
float snorm16(uint h) { return max(float(asint(h << 16u) >> 16) / 32767.0, -1.0); }
float unorm8(uint b) { return float(b) / 255.0; }
float snorm8(uint b) { return max(float(asint(b << 24u) >> 24) / 127.0, -1.0); }
float3 vertex(uint v) {
    // A geometry with no vertices (its indices still counted): no clamp is left, and the read
    // through the root view would leave the buffer (a page fault removes the device). A NaN
    // vertex makes the triangle an inactive one.
    if (vertices == 0u) return asfloat(uint3(0x7FC00000u, 0x7FC00000u, 0x7FC00000u));
    uint a = vbias + stride * min(v, vertices - 1u);
    if (format == 6u) {
        uint w = a >> 2u;
        return asfloat(uint3(vb[w], vb[w + 1u], vb[w + 2u]));
    }
    if (format == 10u) return f16tof32(uint3(half_at(a), half_at(a + 2u), half_at(a + 4u)));
    if (format == 34u) return float3(f16tof32(uint2(half_at(a), half_at(a + 2u))), 0.0);
    if (format == 13u) return float3(snorm16(half_at(a)), snorm16(half_at(a + 2u)), snorm16(half_at(a + 4u)));
    if (format == 37u) return float3(snorm16(half_at(a)), snorm16(half_at(a + 2u)), 0.0);
    if (format == 11u) return float3(unorm16(half_at(a)), unorm16(half_at(a + 2u)), unorm16(half_at(a + 4u)));
    if (format == 35u) return float3(unorm16(half_at(a)), unorm16(half_at(a + 2u)), 0.0);
    if (format == 24u) {
        uint w = vb[a >> 2u];
        return float3(float(w & 0x3FFu), float((w >> 10) & 0x3FFu), float((w >> 20) & 0x3FFu)) / 1023.0;
    }
    if (format == 28u) return float3(unorm8(byte_at(a)), unorm8(byte_at(a + 1u)), unorm8(byte_at(a + 2u)));
    if (format == 31u) return float3(snorm8(byte_at(a)), snorm8(byte_at(a + 1u)), snorm8(byte_at(a + 2u)));
    if (format == 49u) return float3(unorm8(byte_at(a)), unorm8(byte_at(a + 1u)), 0.0);
    if (format == 51u) return float3(snorm8(byte_at(a)), snorm8(byte_at(a + 1u)), 0.0);
    return float3(0.0, 0.0, 0.0);
}
uint index_of(uint k) {
    if (index_size == 0u) return k;
    if (index_size == 2u) {
        uint a = ibias + 2u * k;
        return (ib[a >> 2u] >> ((a & 2u) * 8u)) & 0xFFFFu;
    }
    return ib[(ibias + 4u * k) >> 2u];
}
float3 placed(float3 p, float4 r0, float4 r1, float4 r2) {
    if (transform == 0u) return p;
    return float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x == 0u) {
        if (geometry == 0u) outb[0u] = geometries;
        outb[1u + geometry] = first;
        if (geometry + 1u == geometries) outb[2u + geometry] = first + triangles;
    }
    float4 r0 = float4(0.0, 0.0, 0.0, 0.0);
    float4 r1 = float4(0.0, 0.0, 0.0, 0.0);
    float4 r2 = float4(0.0, 0.0, 0.0, 0.0);
    if (transform != 0u && id.x < triangles) {
        uint tw = tbias >> 2u;
        r0 = asfloat(uint4(tf[tw], tf[tw + 1u], tf[tw + 2u], tf[tw + 3u]));
        r1 = asfloat(uint4(tf[tw + 4u], tf[tw + 5u], tf[tw + 6u], tf[tw + 7u]));
        r2 = asfloat(uint4(tf[tw + 8u], tf[tw + 9u], tf[tw + 10u], tf[tw + 11u]));
    }
    uint area = geometries + 2u;
    for (uint t = id.x; t < triangles; t += threads) {
        float3 p0 = placed(vertex(index_of(3u * t)), r0, r1, r2);
        float3 p1 = placed(vertex(index_of(3u * t + 1u)), r0, r1, r2);
        float3 p2 = placed(vertex(index_of(3u * t + 2u)), r0, r1, r2);
        uint ow = area + 9u * (first + t);
        uint3 u0 = asuint(p0);
        uint3 u1 = asuint(p1);
        uint3 u2 = asuint(p2);
        outb[ow] = u0.x; outb[ow + 1u] = u0.y; outb[ow + 2u] = u0.z;
        outb[ow + 3u] = u1.x; outb[ow + 4u] = u1.y; outb[ow + 5u] = u1.z;
        outb[ow + 6u] = u2.x; outb[ow + 7u] = u2.y; outb[ow + 8u] = u2.z;
    }
}
";

/// A range of the pool copied to another: `quads` 16-byte units from byte `source` to byte
/// `dest` of u0, the threads stepping by `threads`.
///
/// Uses `RWStructuredBuffer<uint>` (like `indirect.rs` and `host.rs`) instead of
/// `RWByteAddressBuffer::Load4`: Wine's builtin `d3dcompiler_47` (vkd3d-shader) does not
/// implement `Load4` on `RWByteAddressBuffer`, which otherwise fails compilation and disables
/// host ray tracing on Linux/Proton unless native Microsoft `d3dcompiler_47.dll` is installed.
pub(super) const COPY: &str = r"
cbuffer C : register(b0) { uint source; uint dest; uint quads; uint threads; };
RWStructuredBuffer<uint> pool : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint s = source >> 2;
    uint d = dest >> 2;
    for (uint q = id.x; q < quads; q += threads) {
        uint off = 4u * q;
        pool[d + off]      = pool[s + off];
        pool[d + off + 1u] = pool[s + off + 1u];
        pool[d + off + 2u] = pool[s + off + 2u];
        pool[d + off + 3u] = pool[s + off + 3u];
    }
}
";
