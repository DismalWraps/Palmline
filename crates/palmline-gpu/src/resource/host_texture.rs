//! A title texture's host copy ([`HostTexture`]): its description, the
//! layouts of its subresources, and its making.

use crate::resource::formats::depth16_as_32;
use crate::resource::formats::depth_clear_format_for;
use crate::resource::formats::depth_resource_format_for;
use std::ffi::c_void;

use super::{BUFFER, ResourceDesc};
use super::formats::{DEPTH_FORMATS, SRGB, family, pc_format, target_format};
use super::twins::DEPTH_UNORDERED;

/// The flattened subresources a barrier's range `sub` names in a texture of
/// `shape` (mips, slices, planes), none outside it. The range is
/// `[first mip, mips, first slice, slices, first plane, planes]`, where a
/// count of `u32::MAX` is all that remain past the first; a mip count of 0
/// names one subresource, `sub[0]`, by its index (`u32::MAX`: every one).
/// Summed unchecked, a first mip or slice past 0 with all that remain
/// wrapped, and the range then named nothing or the wrong subresources; a
/// single index past the texture went to the host as a copy of a
/// subresource that does not exist.
pub(crate) fn subresources_named(sub: [u32; 6], shape: [u32; 3]) -> Vec<u32> {
    let [mips, slices, planes] = shape;
    let Some(count) = mips.checked_mul(slices).and_then(|n| n.checked_mul(planes)) else {
        return Vec::new();
    };
    if sub[1] == 0 {
        return match sub[0] {
            u32::MAX => (0..count).collect(),
            index if index < count => vec![index],
            _ => Vec::new(),
        };
    }
    let end = |first: u32, n: u32, most: u32| first.saturating_add(n).min(most);
    let (mip_end, slice_end, plane_end) = (end(sub[0], sub[1], mips), end(sub[2], sub[3], slices), end(sub[4], sub[5], planes));
    let mut named = Vec::new();
    for plane in sub[4]..plane_end {
        for slice in sub[2]..slice_end {
            for mip in sub[0]..mip_end {
                named.push(mip + slice * mips + plane * mips * slices);
            }
        }
    }
    named
}

#[cfg(test)]
mod subresources_named_tests {
    use super::subresources_named;

    #[test]
    fn a_barrier_range_names_only_subresources_of_its_texture() {
        // 4 mips, 3 slices, 1 plane.
        let shape = [4, 3, 1];
        assert_eq!(subresources_named([1, 2, 1, 2, 0, 1], shape), [5, 6, 9, 10]);
        // All that remain after a first mip or slice past 0.
        assert_eq!(subresources_named([1, u32::MAX, 0, 1, 0, 1], shape), [1, 2, 3]);
        assert_eq!(subresources_named([0, 1, 1, u32::MAX, 0, 1], shape), [4, 8]);
        assert_eq!(subresources_named([3, u32::MAX, 2, u32::MAX, 0, u32::MAX], shape), [11]);
        // One by its index, inside the texture or not, and every one.
        assert_eq!(subresources_named([11, 0, 0, 0, 0, 0], shape), [11]);
        assert!(subresources_named([12, 0, 0, 0, 0, 0], shape).is_empty());
        assert_eq!(subresources_named([u32::MAX, 0, 0, 0, 0, 0], shape).len(), 12);
        // A second plane follows the first's subresources.
        assert_eq!(subresources_named([0, 1, 0, 1, 1, 1], [2, 2, 2]), [4]);
    }
}

/// A title texture's host copy and the state it is in. The title's barriers
/// name console states (looser than the host's), so we transition from this
/// one. Lists that use the texture hold it until they are reset: the title
/// may release a resource whose commands it recorded but not yet submitted
/// (console memory outlives the object; a host texture must outlive the
/// lists that name it).
pub(crate) struct HostTexture {
    pub(crate) texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    /// For a title texture's host copy: the layout the title's barriers in
    /// the lists submitted so far left each subresource in, as the host
    /// has it (`crate::barriers`; applied as each list is submitted,
    /// `HostList::layouts_submitted`, under the submission lock). What the
    /// layer records of its own on the texture at a submission brackets
    /// from it (`crate::barriers::bracket`).
    layouts: std::sync::Mutex<Layouts>,
    /// Its mips, array slices (one for a volume) and planes.
    shape: [u32; 3],
    /// The bytes the host gives it.
    pub(super) bytes: u64,
    /// The host texture's resource flags, as made (a description never
    /// changes): what the list's moves and [`HostTexture::title_written`]
    /// read in place of asking the texture (`GetDesc`) at every use.
    pub(super) flags: u32,
    /// Whether its contents come from title memory ([`fills`]), for the
    /// memory line ([`census`]).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(super) filled: bool,
    /// Its contents went up at one of the title's events (`crate::texevents`,
    /// the video write-back) since it was made.
    pub(super) fed: std::sync::atomic::AtomicBool,
    /// Diagnostics: a list recorded it in a write state since its last
    /// upload at a lock of a texture the host writes (`crate::texevents`
    /// `lock_written`; set in `HostList::uses`).
    #[cfg(feature = "diagnostics")]
    list_wrote: std::sync::atomic::AtomicBool,
    /// The formats outside its family it was made castable to
    /// (`crate::formatviews`): views in them are made of it
    /// (`crate::descriptor::host` `fits`). Empty for most.
    pub(super) casts: Box<[u32]>,
    /// A view in one of [`HostTexture::casts`] was made of it
    /// ([`cast_at`]): counted while it lives.
    cast_viewed: std::sync::atomic::AtomicBool,
    /// For a texture of the layer's own, which no barrier of the title's
    /// is passed to: the legacy state it is in whenever no command of a
    /// list is using it otherwise. A list that needs another state for a
    /// use moves it there and back before it closes
    /// (`HostList::own_use`), so every list finds it there with no word
    /// from another. A depth texture's twins (unordered access), and the
    /// texture of a loaded handle (`crate::mips`) whose object this is
    /// ([`HostTexture::at_handle`]: the state its uploads' drains leave it
    /// in, which holds the views' reads and the copies out of it). None
    /// for a title texture's host copy.
    rest: Option<u32>,
    /// It lies in the alias pool's heap (`crate::poolheap::pooled`).
    pooled: bool,
}

/// The layouts of a host texture's subresources ([`HostTexture::layouts`]):
/// one for all, or one each (by subresource index: mip, then slice, then
/// plane) once the title named some apart.
pub(crate) struct Layouts {
    all: u32,
    each: Vec<u32>,
}

impl Layouts {
    pub(crate) fn new(layout: u32) -> Self {
        Self { all: layout, each: Vec::new() }
    }

    pub(crate) fn ranges(&self) -> Vec<([u32; 6], u32)> {
        if self.each.is_empty() {
            vec![(crate::barriers::WHOLE, self.all)]
        } else {
            self.each.iter().enumerate().map(|(i, &layout)| ([i as u32, 0, 0, 0, 0, 0], layout)).collect()
        }
    }

    pub(crate) fn stated(&mut self, shape: [u32; 3], sub: [u32; 6], layout: u32) {
        if sub[1] == 0 && sub[0] == u32::MAX {
            self.all = layout;
            self.each.clear();
            return;
        }
        let [mips, slices, planes] = shape;
        let Some(total) = (mips as usize)
            .checked_mul(slices as usize)
            .and_then(|n| n.checked_mul(planes as usize))
        else {
            return;
        };
        if total == 0 {
            return;
        }
        if sub[1] == 0 {
            let index = sub[0] as usize;
            if index >= total {
                return;
            }
            if self.each.is_empty() {
                if self.all == layout {
                    return;
                }
                self.each = vec![self.all; total];
            }
            if let Some(l) = self.each.get_mut(index) {
                *l = layout;
            }
        } else {
            // Enhanced-barrier counts can be `u32::MAX` (all remaining), so clamp
            // with saturating addition before comparing against shape bounds.
            let p_end = sub[4].saturating_add(sub[5]).min(planes);
            let s_end = sub[2].saturating_add(sub[3]).min(slices);
            let m_end = sub[0].saturating_add(sub[1]).min(mips);
            if sub[4] >= p_end || sub[2] >= s_end || sub[0] >= m_end {
                return;
            }
            if sub[4] == 0 && p_end == planes && sub[2] == 0 && s_end == slices && sub[0] == 0 && m_end == mips {
                self.all = layout;
                self.each.clear();
                return;
            }
            if self.each.is_empty() {
                if self.all == layout {
                    return;
                }
                self.each = vec![self.all; total];
            }
            let mips_len = mips as usize;
            let plane_stride = mips_len * (slices as usize);
            for plane in sub[4]..p_end {
                for slice in sub[2]..s_end {
                    let row = (slice as usize) * mips_len + (plane as usize) * plane_stride;
                    for mip in sub[0]..m_end {
                        if let Some(l) = self.each.get_mut(row + (mip as usize)) {
                            *l = layout;
                        }
                    }
                }
            }
        }
        if self.each.iter().all(|&l| l == layout) {
            self.all = layout;
            self.each.clear();
        }
    }
}

/// Host textures alive (the title's and the twins) and the bytes the host
/// gives them, for the memory line.
pub(crate) static HOST_TEXTURES: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The bytes the host allocates for a texture described by `desc`.
fn host_bytes(desc: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC) -> u64 {
    let Some(host) = crate::host::host() else {
        return 0;
    };
    // SAFETY: a plain query on a live device.
    unsafe { host.device.GetResourceAllocationInfo(0, &[desc]).SizeInBytes }
}

impl HostTexture {
    /// The host copy of a title texture, made in host layout `layout`.
    pub(super) fn new(texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource, layout: u32) -> HostTexture {
        use std::sync::atomic::Ordering::Relaxed;
        // SAFETY: a plain query on a live resource.
        let desc = unsafe { texture.GetDesc() };
        let bytes = host_bytes(desc);
        HOST_TEXTURES[0].fetch_add(1, Relaxed);
        HOST_TEXTURES[1].fetch_add(bytes, Relaxed);
        HostTexture {
            layouts: std::sync::Mutex::new(Layouts::new(layout)),
            shape: shape_of(&texture, &desc),
            pooled: crate::poolheap::pooled(&texture),
            texture,
            bytes,
            flags: desc.Flags.0 as u32,
            filled: false,
            fed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            list_wrote: std::sync::atomic::AtomicBool::new(false),
            casts: Box::default(),
            cast_viewed: std::sync::atomic::AtomicBool::new(false),
            rest: None,
        }
    }

    /// A texture of the layer's own that rests in legacy state `rest`
    /// ([`HostTexture::rest`]).
    pub(super) fn own(texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource, rest: u32) -> HostTexture {
        let mut own = HostTexture::new(texture, crate::barriers::LAYOUT_COMMON);
        own.rest = Some(rest);
        own
    }

    /// The host copy of a resource object at a loaded handle
    /// (`crate::mips`): the handle's own texture, which rests in `rest`
    /// ([`HostTexture::rest`]). Its bytes on the card are counted with the
    /// handle's texture (`crate::texevents`), not here.
    pub(super) fn at_handle(texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource, rest: u32) -> HostTexture {
        use std::sync::atomic::Ordering::Relaxed;
        let mut own = HostTexture::own(texture, rest);
        HOST_TEXTURES[1].fetch_sub(own.bytes, Relaxed);
        own.bytes = 0;
        own
    }

    /// The state it rests in, if it is a texture of the layer's own
    /// ([`HostTexture::rest`]).
    pub(crate) fn rest(&self) -> Option<u32> {
        self.rest
    }

    /// Whether it lies in the alias pool's heap, where its memory may be
    /// other members' too.
    pub(crate) fn pooled(&self) -> bool {
        self.pooled
    }

    /// The layout each of its subresources has after the lists submitted
    /// so far ([`HostTexture::layouts`]), as barrier ranges: the whole
    /// texture, or each subresource by its index.
    pub(crate) fn layouts(&self) -> Vec<([u32; 6], u32)> {
        self.layouts.lock().unwrap_or_else(|e| e.into_inner()).ranges()
    }

    /// A barrier of the title's in a list now submitted leaves the
    /// subresources `sub` (a barrier's range) in host layout `layout`.
    pub(crate) fn stated(&self, sub: [u32; 6], layout: u32) {
        self.layouts.lock().unwrap_or_else(|e| e.into_inner()).stated(self.shape, sub, layout);
    }

    /// The layout of flattened subresource `subresource` after the lists
    /// submitted so far, or `None` if out of range for `self.shape`.
    pub(crate) fn layout_of(&self, subresource: u32) -> Option<u32> {
        let [mips, slices, planes] = self.shape;
        let total = mips.checked_mul(slices)?.checked_mul(planes)?;
        if subresource >= total {
            return None;
        }
        let layouts = self.layouts.lock().unwrap_or_else(|e| e.into_inner());
        if layouts.each.is_empty() {
            Some(layouts.all)
        } else {
            layouts.each.get(subresource as usize).copied()
        }
    }

    /// Its mips, array slices and planes.
    pub(crate) fn shape(&self) -> [u32; 3] {
        self.shape
    }

    /// The formats outside its family it was made castable to
    /// ([`HostTexture::casts`]).
    pub(crate) fn casts(&self) -> &[u32] {
        &self.casts
    }

    /// A view in one of its castable formats was made of it: counted once.
    pub(crate) fn note_cast_view(&self) {
        if !self.cast_viewed.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::formatviews::add(crate::formatviews::N::AliveViewed, 1);
        }
    }

    /// The host texture's resource flags ([`HostTexture::flags`]).
    pub(crate) fn flags(&self) -> u32 {
        self.flags
    }

    /// Whether its contents come from title memory: the host GPU neither
    /// renders to it nor writes it (no target, depth or unordered access
    /// flag), as `crate::texture::title_written` asks the texture.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn title_written(&self) -> bool {
        const TARGET_DEPTH_UNORDERED: u32 = 0x7;
        self.flags & TARGET_DEPTH_UNORDERED == 0
    }

    /// Whether its contents go up at the title's events ([`HostTexture::fed`]).
    pub(crate) fn fed(&self) -> bool {
        self.fed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Its contents go up at the title's events from now on; whether they
    /// did before.
    pub(crate) fn feed(&self) -> bool {
        self.fed.swap(true, std::sync::atomic::Ordering::Relaxed)
    }

    /// Diagnostics: a list records it in a write state ([`HostTexture::list_wrote`]).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn note_list_write(&self) {
        self.list_wrote.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Diagnostics: whether a list recorded it in a write state since the
    /// last ask.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn take_list_write(&self) -> bool {
        self.list_wrote.swap(false, std::sync::atomic::Ordering::Relaxed)
    }
}

impl HostTexture {
    /// A host copy of `texture` for tests, with no device: one subresource,
    /// no bytes counted.
    #[cfg(test)]
    pub(crate) fn for_test(texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource) -> HostTexture {
        HOST_TEXTURES[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        HostTexture {
            texture,
            layouts: std::sync::Mutex::new(Layouts::new(0)),
            shape: [1; 3],
            bytes: 0,
            flags: 0,
            filled: false,
            fed: false.into(),
            #[cfg(feature = "diagnostics")]
            list_wrote: false.into(),
            casts: Box::default(),
            cast_viewed: false.into(),
            rest: None,
            pooled: false,
        }
    }
}

impl Drop for HostTexture {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        HOST_TEXTURES[0].fetch_sub(1, Relaxed);
        HOST_TEXTURES[1].fetch_sub(self.bytes, Relaxed);
        if !self.casts.is_empty() {
            use crate::formatviews::{N, sub};
            sub(N::Alive, 1);
            sub(N::AliveBytes, self.bytes);
            if self.cast_viewed.load(Relaxed) {
                sub(N::AliveViewed, 1);
            }
        }
    }
}

/// The mips, array slices (one for a volume) and planes of host texture
/// `texture`, of description `desc`.
fn shape_of(
    texture: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    desc: &windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC,
) -> [u32; 3] {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FEATURE_DATA_FORMAT_INFO, D3D12_FEATURE_FORMAT_INFO, D3D12_RESOURCE_DIMENSION_TEXTURE3D, ID3D12Device,
    };
    let mut info = D3D12_FEATURE_DATA_FORMAT_INFO { Format: desc.Format, PlaneCount: 1 };
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: plain queries: the texture's device, and a format's planes
    // into a structure of the given size.
    unsafe {
        if texture.GetDevice(&mut device).is_ok()
            && let Some(device) = &device
        {
            let asked =
                device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_INFO, (&raw mut info).cast(), size_of_val(&info) as u32);
            if asked.is_err() {
                info.PlaneCount = 1;
            }
        }
    }
    let slices = if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(desc.DepthOrArraySize) };
    [u32::from(desc.MipLevels).max(1), slices.max(1), u32::from(info.PlaneCount).max(1)]
}

/// The host's description of the texture the title describes with `desc`:
/// what [`host_texture`] makes it with.
pub(super) fn host_desc(desc: &ResourceDesc) -> ResourceDesc {
    host_desc_with(desc, depth16_as_32())
}

pub(crate) fn host_desc_with(desc: &ResourceDesc, promote_d16: bool) -> ResourceDesc {
    const PC_FLAGS: u32 = 0xf; // render target, depth, UAV, no shader access
    let mut d = *desc;
    d.layout = 0;
    d.alignment = 0;
    d.flags &= PC_FLAGS;
    // PC refuses depth targets that are also unordered-access (the console
    // allows both; the title's shadow maps ask for it).
    // The host copy loses the unordered access: shaders write a colour
    // twin instead ([`Twin`]).
    const DEPTH: u32 = 2;
    const UNORDERED: u32 = 4;
    if d.flags & DEPTH != 0 {
        d.flags &= !UNORDERED;
    }
    d.format = pc_format(d.format);
    const TARGET: u32 = 1;
    if d.flags & (TARGET | UNORDERED) != 0 {
        d.format = target_format(d.format);
    }
    d.format = depth_resource_format_for(d.format, d.flags, promote_d16);
    const DENY_SHADER_RESOURCE: u32 = 8;
    if d.flags & DENY_SHADER_RESOURCE == 0
        && let Some(&(_, typeless)) = DEPTH_FORMATS.iter().find(|&&(f, _)| f == d.format)
    {
        d.format = typeless;
    }
    // The host has no sRGB unordered access: such textures are typeless,
    // their unordered access views plain UNORM.
    if d.flags & UNORDERED != 0 && SRGB.iter().any(|&(srgb, _)| srgb == d.format) {
        d.format = family(d.format);
    }
    d
}

/// The clear value (format, then colour: [`host_texture`]) of a texture placed
/// in the alias pool with host description `d`: the title's own (`title`)
/// where it gave one; else zero in the texture's format where the layer's
/// clear gives it its zeros ([`crate::barriers::zeroed_by_clear`]), so that
/// clear is the one the host made the texture for. None for any other: D3D12
/// refuses a clear value on a texture that is no target, and one of a
/// typeless format.
fn pool_clear_value(title: Option<[u32; 5]>, d: &ResourceDesc) -> Option<[u32; 5]> {
    const TARGET: u32 = 1;
    title.or_else(|| {
        crate::barriers::zeroed_by_clear(d.flags & TARGET != 0, d.format, d.sample_count)
            .then_some([d.format, 0, 0, 0, 0])
    })
}

/// A host texture like the title's: same description, in GPU memory,
/// without the console's layout and flags. With the formats outside its
/// family it is castable to (`crate::formatviews::casts_for`; `title`: the
/// title's own castable list, none for a texture that is never castable: one
/// made for views placed in memory). A title texture's is made through
/// `ID3D12Device10` in host layout `state` (the title's barriers name it,
/// `crate::barriers`), with that list where the host casts, and without it
/// (and none) where it does not or refuses it; one made for views placed in
/// memory is the layer's own, placed in a heap in legacy state `state`.
/// `at`: the address of a title's object at an address (0: none): one in
/// the alias pool is placed in the pool's heap where its host copies share
/// memory (`crate::poolheap`), else and otherwise committed.
pub(super) fn host_texture(
    desc: &ResourceDesc,
    state: u32,
    clear: *const c_void,
    title: Option<&[u32]>,
    at: usize,
) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, Box<[u32]>)> {
    // (The description it is made with: [`host_desc`].)
    use windows::Win32::Graphics::Direct3D12::*;
    if desc.dimension == BUFFER {
        return None;
    }
    let host = crate::host::host()?;
    let d = host_desc(desc);
    const TARGET: u32 = 1;
    const DEPTH: u32 = 2;
    const UNORDERED: u32 = 4;
    if desc.flags & DEPTH != 0 && desc.flags & UNORDERED != 0 {
        DEPTH_UNORDERED[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    // The clear value names the format too: format, then color or depth
    // and stencil (5 words).
    let clear_value = (!clear.is_null()).then(|| {
        // SAFETY: the title passes a whole clear value.
        let mut value = unsafe { clear.cast::<[u32; 5]>().read_unaligned() };
        value[0] = depth_clear_format_for(pc_format(value[0]), d.flags, depth16_as_32());
        if d.flags & (TARGET | UNORDERED) != 0 {
            value[0] = target_format(value[0]);
        }
        value
    });
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    // For `crate::host::note_texture`: a title's texture object, or one made
    // for a texture the title placed in memory itself.
    let what = if title.is_some() { "texture" } else { "placed texture" };
    let name = |t: &ID3D12Resource, castable: bool| {
        crate::host::name(t, || {
            format!(
                "texture {}x{} f{} flags {:#x}{}",
                d.width,
                d.height,
                d.format,
                d.flags,
                if castable { " castable" } else { "" }
            )
        });
    };
    // A texture the title placed ([`placed_host_texture`]): a piece of a
    // heap that stays (`crate::texheap`), not a committed texture of its
    // own, which the title's streaming would make by the thousand a second.
    let Some(title) = title else {
        let _zone = palmline_tracy::zone!("host texture: placed in a heap");
        let state = D3D12_RESOURCE_STATES(crate::host::legal_for(d.flags, crate::host::texture_state(state)) as i32);
        let texture = crate::texheap::texture(host, (&raw const d).cast(), state)?;
        name(&texture, false);
        crate::host::note_texture(what, &texture);
        return Some((texture, Box::default()));
    };
    let device = host.device10()?;
    let mut casts = crate::formatviews::casts_for(d.format, d.flags, d.sample_count, title);
    if !casts.is_empty() && crate::formatviews::casting().is_none() {
        crate::formatviews::add(crate::formatviews::N::NoCap, 1);
        casts.clear();
    }
    // SAFETY: the description has the host layout (checked size, same
    // fields).
    let plain = unsafe { std::ptr::from_ref(&d).cast::<D3D12_RESOURCE_DESC>().read() };
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: plain.Dimension,
        Alignment: plain.Alignment,
        Width: plain.Width,
        Height: plain.Height,
        DepthOrArraySize: plain.DepthOrArraySize,
        MipLevels: plain.MipLevels,
        Format: plain.Format,
        SampleDesc: plain.SampleDesc,
        Layout: plain.Layout,
        Flags: plain.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let pooled = std::cell::Cell::new(false);
    // One placed in a heap of its own instead of committed
    // (`crate::placedrt`): that heap.
    let own_heap: std::cell::Cell<Option<ID3D12Heap>> = std::cell::Cell::new(None);
    // Placed in a piece of a heap of `crate::texheap`'s (`title_piece`).
    let in_heap = std::cell::Cell::new(false);
    let in_pool = if at != 0 { crate::poolheap::texture(at, &plain) } else { None };
    // (For the pool's placement alone: the committed fallbacks keep the
    // title's own.)
    let pool_clear = pool_clear_value(clear_value, &d);
    let make = |casts: &[u32]| {
        let formats: Vec<windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT> =
            casts.iter().map(|&f| windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(f as i32)).collect();
        let mut texture: Option<ID3D12Resource> = None;
        if let Some((pool_heap, offset, placement)) = &in_pool {
            let _zone = palmline_tracy::zone!("host texture: CreatePlacedResource2");
            // SAFETY: as the committed creation below, in a live heap at
            // an offset of its layout's.
            let made = unsafe {
                device.CreatePlacedResource2(
                    pool_heap,
                    *offset,
                    &desc1,
                    D3D12_BARRIER_LAYOUT(state as i32),
                    pool_clear.as_ref().map(|v| std::ptr::from_ref(v).cast()),
                    (!formats.is_empty()).then_some(formats.as_slice()),
                    &mut texture,
                )
            };
            match (made, texture.take()) {
                (Ok(()), Some(t)) if crate::poolheap::hold(&t, pool_heap, Some(*placement)) => {
                    pooled.set(true);
                    if crate::poolheap::init_on() {
                        crate::poolheap::to_init(&t, state);
                    }
                    return Ok(Some(t));
                }
                (made, _) => {
                    crate::poolheap::refused();
                    static SAID: std::sync::Once = std::sync::Once::new();
                    SAID.call_once(|| {
                        tracing::warn!(
                            error = ?made.err(),
                            desc = ?d,
                            offset,
                            "a texture of the alias pool could not be placed in the pool's heap: committed instead (said \
                             once; counted)"
                        );
                    });
                }
            }
        }
        if crate::placedrt::enabled() && crate::placedrt::eligible(&plain) {
            let _zone = palmline_tracy::zone!("host texture: placed in a heap of its own");
            let clear = clear_value.as_ref().map(|v| std::ptr::from_ref(v).cast());
            if let Some(p) =
                crate::placedrt::make(host, device, &plain, &desc1, state, clear, casts)
            {
                own_heap.set(Some(p.heap));
                return Ok(Some(p.texture));
            }
        }
        // In a piece of a heap that stays, where it fits one: a late read of
        // the title's after its end finds memory (`crate::texheap::title_piece`).
        let mut placed_desc = desc1;
        if let Some(piece) = crate::texheap::title_piece(host, &mut placed_desc, casts) {
            let _zone = palmline_tracy::zone!("host texture: CreatePlacedResource2 in a heap");
            // SAFETY: as the committed creation below, in a piece of a live
            // heap of the size and alignment the device gave for this
            // description and these formats.
            let made = unsafe {
                device.CreatePlacedResource2(
                    piece.heap(),
                    piece.offset(),
                    &placed_desc,
                    D3D12_BARRIER_LAYOUT(state as i32),
                    clear_value.as_ref().map(|v| std::ptr::from_ref(v).cast()),
                    (!formats.is_empty()).then_some(formats.as_slice()),
                    &mut texture,
                )
            };
            match (made, texture.take()) {
                (Ok(()), Some(t)) => {
                    if piece.attach(&t) {
                        in_heap.set(true);
                        return Ok(Some(t));
                    }
                    drop(t);
                    static SAID: std::sync::Once = std::sync::Once::new();
                    SAID.call_once(|| {
                        tracing::warn!(
                            "title textures: a texture placed in a heap could not hold its piece: committed \
                             instead (said once)"
                        );
                    });
                }
                (made, _) => {
                    static SAID: std::sync::Once = std::sync::Once::new();
                    SAID.call_once(|| {
                        tracing::warn!(
                            error = ?made.err(),
                            desc = ?d,
                            "title textures: the host refused a texture placed in a heap: committed instead (said once)"
                        );
                    });
                }
            }
        }
        let _zone = palmline_tracy::zone!("host texture: CreateCommittedResource3");
        // SAFETY: a description of the host's layout, a clear value of the
        // same (format, then color or depth and stencil), the formats as
        // many as given; the out pointer is ours.
        let made = unsafe {
            device.CreateCommittedResource3(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc1,
                D3D12_BARRIER_LAYOUT(state as i32),
                clear_value.as_ref().map(|v| std::ptr::from_ref(v).cast()),
                None::<&ID3D12ProtectedResourceSession>,
                (!formats.is_empty()).then_some(formats.as_slice()),
                &mut texture,
            )
        };
        made.map(|()| texture)
    };
    let mut made = make(&casts);
    if !casts.is_empty() && !matches!(made, Ok(Some(_))) {
        crate::formatviews::add(crate::formatviews::N::Failed, 1);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?made.as_ref().err(),
                desc = ?d,
                ?casts,
                "format views: the host refused a castable texture; made without the list, its views in another \
                 format copied into (said once; counted)"
            );
        });
        casts.clear();
        made = make(&casts);
    }
    match made {
        Ok(Some(t)) => {
            // (One placed in the alias pool's heap is counted with the heap,
            // one in a piece of `crate::texheap`'s with its heaps.)
            if !pooled.get() && !in_heap.get() {
                // (One placed in a heap of its own: the heap is its memory,
                // freed with it, and takes its residency priority.)
                let own_heap = own_heap.take();
                match &own_heap {
                    Some(h) => crate::hostmem::heap(crate::hostmem::Pool::Textures, h),
                    None => crate::hostmem::committed(crate::hostmem::Pool::Textures, &heap, &t),
                }
                if let Some(priority) = crate::residency::for_texture_flags(d.flags) {
                    match &own_heap {
                        Some(h) => crate::residency::set_heap(&host.device, h, priority),
                        None => crate::residency::set_resource(&host.device, &t, priority),
                    }
                }
            }
            name(&t, !casts.is_empty());
            crate::host::note_texture(what, &t);
            Some((t, casts.into_boxed_slice()))
        }
        made => {
            tracing::warn!(error = ?made.err(), desc = ?d, layout = state, "no host texture");
            None
        }
    }
}

#[cfg(test)]
mod pool_clear_value_tests {
    use super::*;

    fn desc(flags: u32) -> ResourceDesc {
        ResourceDesc {
            dimension: 3,
            alignment: 0,
            width: 160,
            height: 90,
            depth_or_array_size: 1,
            mip_levels: 1,
            format: 26,
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags,
        }
    }

    /// The pool gives a target the layer clears to zero that clear value in
    /// the texture's own format.
    #[test]
    fn a_pooled_target_with_no_clear_value_is_made_for_the_zero_clear() {
        const TARGET: u32 = 1;
        const UNORDERED: u32 = 4;
        assert_eq!(pool_clear_value(None, &desc(TARGET)), Some([26, 0, 0, 0, 0]));
        assert_eq!(pool_clear_value(None, &desc(TARGET | UNORDERED)), Some([26, 0, 0, 0, 0]));
        // The texture's format, not a fixed one.
        assert_eq!(pool_clear_value(None, &ResourceDesc { format: 10, ..desc(TARGET) }), Some([10, 0, 0, 0, 0]));
    }

    /// The title's clear value stands, whatever its format and colour.
    #[test]
    fn a_clear_value_of_the_titles_is_never_replaced() {
        const TARGET: u32 = 1;
        const DEPTH: u32 = 2;
        let colour = [26, 1.0f32.to_bits(), 0.5f32.to_bits(), 0, 1.0f32.to_bits()];
        assert_eq!(pool_clear_value(Some(colour), &desc(TARGET)), Some(colour));
        let depth = [40, 1.0f32.to_bits(), 0, 0, 0];
        assert_eq!(pool_clear_value(Some(depth), &ResourceDesc { format: 39, ..desc(DEPTH) }), Some(depth));
    }

    /// D3D12 refuses a clear value on a texture that is no target and one of
    /// a typeless format, and no clear of the layer's zeroes these.
    #[test]
    fn a_pooled_texture_the_layer_does_not_clear_gets_no_clear_value() {
        const TARGET: u32 = 1;
        const DEPTH: u32 = 2;
        const UNORDERED: u32 = 4;
        let none = |what: &str, d: ResourceDesc| assert_eq!(pool_clear_value(None, &d), None, "{what}");
        none("no target", desc(UNORDERED));
        none("no flags", desc(0));
        none("depth", ResourceDesc { format: 40, ..desc(DEPTH) });
        none("typeless", ResourceDesc { format: 27, ..desc(TARGET | UNORDERED) });
        none("several samples", ResourceDesc { sample_count: 4, ..desc(TARGET) });
    }
}
