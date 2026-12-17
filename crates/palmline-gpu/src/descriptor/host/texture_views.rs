//! Texture views: the levels a view names, the formats the host takes,
//! twins of depth textures, placed textures and the registry's views.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::descriptor::View;
use crate::host::host;

#[cfg(feature = "diagnostics")]
use super::drawstat;
use super::buffer_views::{Kept, format_support, srv_desc};

/// Whether the mips and slices a view names are ones `texture` has.
/// `words` is the view's description in the host's layout, `at` the dword
/// its union starts on (4 for a shader view, 2 for an unordered access
/// view), `unordered` which of the two it is. The console takes a view of
/// a mip its texture does not have; the host makes a view of memory that
/// is not the texture's, and a shader that reads or writes through it
/// stops the card (under vkd3d-proton an MMU fault and a submission that
/// never ends; breadcrumbs named a dispatch of CS_MinMaxDilate5x5 with
/// seven unordered access views of two 128x512 textures).
pub(crate) fn in_texture(texture: &ID3D12Resource, words: &[u32; 10], at: usize, unordered: bool) -> bool {
    // SAFETY: a live resource.
    in_texture_desc(&unsafe { texture.GetDesc() }, words, at, unordered)
}

/// [`in_texture`] of a texture of description `d`.
fn in_texture_desc(d: &D3D12_RESOURCE_DESC, words: &[u32; 10], at: usize, unordered: bool) -> bool {
    let mips = u32::from(d.MipLevels).max(1);
    let depth = u32::from(d.DepthOrArraySize).max(1);
    let within = |first: u32, count: u32, of: u32| first < of && (count == u32::MAX || (count > 0 && count <= of - first));
    let dimension = words[1];
    let ok = if unordered {
        let mip = words[at];
        match dimension {
            // Texture1D, Texture2D.
            2 | 4 => mip < mips,
            // Their arrays.
            3 | 5 => mip < mips && within(words[at + 1], words[at + 2], depth),
            // Texture3D: slices of the mip.
            8 => mip < mips && within(words[at + 1], words[at + 2], (depth >> mip.min(31)).max(1)),
            _ => true,
        }
    } else {
        match dimension {
            // Texture1D, Texture2D, Texture3D, a cube.
            2 | 4 | 8 | 9 => within(words[at], words[at + 1], mips),
            // Texture1D and Texture2D arrays.
            3 | 5 => within(words[at], words[at + 1], mips) && within(words[at + 2], words[at + 3], depth),
            _ => true,
        }
    };
    if !ok {
        static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 64 {
            tracing::warn!(
                unordered,
                view = ?words,
                width = d.Width,
                height = d.Height,
                depth_or_array = d.DepthOrArraySize,
                mips = d.MipLevels,
                format = d.Format.0,
                "texture view: of a mip or slice its host texture does not have, left null"
            );
        }
    }
    ok
}

/// A view's description as dwords.
pub(crate) fn view_words<T>(desc: &T) -> [u32; 10] {
    let mut words = [0u32; 10];
    let n = std::mem::size_of::<T>().min(40);
    // SAFETY: plain data of at most 40 bytes copied into ten dwords.
    unsafe { std::ptr::copy_nonoverlapping(std::ptr::from_ref(desc).cast::<u8>(), words.as_mut_ptr().cast::<u8>(), n) };
    words
}

/// Whether the host can make a shader (or unordered access) view of
/// `texture` in `format` (none: the texture's own). The console allows any
/// view; the host refuses (and removes the device for) views without the
/// resource's permission, of typed depth, and in another format than a
/// typed resource's. A view in a format the texture was made castable to
/// (`casts`, `crate::formatviews`) keeps it. A view of a typed texture in
/// another format of its family takes the texture's format.
/// shortcut: such a view (sRGB of UNORM, say) reads without its
/// conversion; cast with castable formats if colors come out wrong
/// (counted by pair in the format views' line).
pub(super) fn fits(texture: &ID3D12Resource, format: Option<&mut DXGI_FORMAT>, unordered: bool, casts: &[u32]) -> bool {
    // SAFETY: a live resource.
    fits_desc(&unsafe { texture.GetDesc() }, format, unordered, casts)
}

/// [`fits`] for a texture of description `d`.
fn fits_desc(d: &D3D12_RESOURCE_DESC, mut format: Option<&mut DXGI_FORMAT>, unordered: bool, casts: &[u32]) -> bool {
    use crate::resource::{DEPTH_FORMATS, family};
    let allowed = if unordered {
        d.Flags.0 & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0 != 0
    } else {
        d.Flags.0 & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 == 0
    };
    let own = d.Format.0 as u32;
    if !allowed || DEPTH_FORMATS.iter().any(|&(typed, _)| typed == own) {
        if unordered {
            crate::resource::DEPTH_UNORDERED[3].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        once!(
            unordered,
            format = own,
            flags = d.Flags.0,
            "texture view: the host does not allow it for its texture, not made"
        );
        return false;
    }
    // Every family has more than one format, its typeless one first.
    let typeless = family(own) == own && family(own + 1) == own;
    if let Some(format) = format.as_deref_mut()
        && unordered
        && let Some(&(_, linear)) = crate::resource::SRGB
            .iter()
            .find(|&&(s, _)| s == format.0 as u32)
    {
        format.0 = linear as i32;
    }
    let view = format.as_ref().map_or(0, |f| f.0 as u32);
    let view = if own == 39 {
        let mapped = crate::resource::depth_view_cast_for(view, crate::resource::depth16_as_32());
        if mapped != view
            && let Some(fmt) = format.as_deref_mut()
        {
            fmt.0 = mapped as i32;
        }
        mapped
    } else {
        view
    };
    if view == 0 {
        return !typeless && stores(own, unordered);
    }
    if view != own && casts.contains(&view) {
        return stores(view, unordered);
    }
    // A view of a target whose format the host refuses, in the title's
    // format: in the stand-in the host copy has.
    if view != own && crate::resource::target_format(view) == own {
        if let Some(format) = format {
            *format = d.Format;
        }
        return stores(own, unordered);
    }
    if family(view) != family(own) {
        crate::formatviews::add(crate::formatviews::N::OtherFamily, 1);
        once!(view, own, "texture view: its format is of another family than its texture's, not made");
        return false;
    }
    if let Some(format) = format
        && !typeless
    {
        #[cfg(feature = "diagnostics")]
        if view != own {
            crate::formatviews::same_family(own, view);
        }
        *format = d.Format;
        return stores(own, unordered);
    }
    stores(view, unordered)
}

/// Whether the host supports typed unordered access views in `format`
/// ([`format_support`], asked once a format).
fn typed_store(format: u32) -> bool {
    let Ok(format) = i32::try_from(format) else { return false };
    format_support(DXGI_FORMAT(format)).0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 != 0
}

/// Whether an unordered view in `format` can be made (any other view can):
/// a host without typed stores to that format removes the device for one
/// (NVIDIA and B5G5R5A1_UNORM: DXGI_ERROR_INVALID_CALL). Such a view is null
/// instead: its writes are dropped.
fn stores(format: u32, unordered: bool) -> bool {
    if !unordered || typed_store(format) {
        return true;
    }
    once!(format, "unordered texture view: in a format the host cannot store, its writes are dropped");
    false
}

/// The title's unordered access view of a depth texture, as a view of the
/// texture's colour twin `twin` ([`crate::resource::Twin`]): the same mip
/// and slices, in the colour format of the twin's family for a depth or
/// typeless format (R16_UNORM for 16-bit depth, R32_FLOAT for 32-bit; the
/// bits are the same). Without a description: mip 0 of every slice.
/// The twin of a stencil plane (R8) stands for the views of that plane
/// only, which become R8_UINT views of its one plane; `None` for a view of
/// the depth plane, which the twin does not stand for. The depth plane has
/// a twin of its own, viewed as a depth texture's without stencil: a view
/// in the format of the depth plane of a depth-stencil format (21, 46)
/// takes the twin's colour format too.
pub(super) fn twin_uav(
    twin: &ID3D12Resource,
    desc: Option<&D3D12_UNORDERED_ACCESS_VIEW_DESC>,
) -> Option<D3D12_UNORDERED_ACCESS_VIEW_DESC> {
    // SAFETY: a live resource.
    let d = unsafe { twin.GetDesc() };
    let mut desc = desc.cloned().unwrap_or_else(|| {
        let mut all = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            ..Default::default()
        };
        if d.DepthOrArraySize > 1 {
            all.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            all.Anonymous.Texture2DArray = D3D12_TEX2D_ARRAY_UAV {
                ArraySize: u32::from(d.DepthOrArraySize),
                ..Default::default()
            };
        }
        all
    });
    // A stencil plane's twin (R8 typeless, 60): the title's view is of the
    // stencil plane if it names plane 1 or a stencil view format (22, 47).
    if d.Format.0 == 60 {
        let mut plane = 0;
        match desc.ViewDimension {
            D3D12_UAV_DIMENSION_TEXTURE2D => {
                // SAFETY: the member the dimension names.
                let mut view = unsafe { desc.Anonymous.Texture2D };
                plane = std::mem::take(&mut view.PlaneSlice);
                desc.Anonymous.Texture2D = view;
            }
            D3D12_UAV_DIMENSION_TEXTURE2DARRAY => {
                // SAFETY: the member the dimension names.
                let mut view = unsafe { desc.Anonymous.Texture2DArray };
                plane = std::mem::take(&mut view.PlaneSlice);
                desc.Anonymous.Texture2DArray = view;
            }
            _ => {}
        }
        if plane != 1 && !matches!(desc.Format.0, 22 | 47) {
            return None;
        }
        desc.Format.0 = 62;
        return Some(desc);
    }
    // None, typeless and depth formats (R16: 0, 53, 55; R32: 0, 39, 40),
    // and those of a depth-stencil format's depth plane (19 to 21, 44 to
    // 46), for the twin of such a plane.
    desc.Format.0 = match (desc.Format.0, d.Format.0) {
        (0 | 53 | 55 | 19..=21 | 44..=46, 53) => 56,
        (0 | 39 | 40 | 19..=21 | 44..=46, 39) => 41,
        (53 | 55, 39) if crate::resource::depth16_as_32() => 41,
        (f, 39) if crate::resource::depth16_as_32() => {
            crate::resource::depth_view_cast_for(f as u32, true) as i32
        }
        (other, _) => other,
    };
    Some(desc)
}

/// The host view of a placed texture of `crate::texevents`: of its entry's
/// texture, with the view's levels moved to those it holds; with the entry's
/// texture. `None` (a null view): no entry of the view's description at its
/// address, or a view the host refuses.
pub(super) fn make_event(
    view: &View,
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> Option<(Kept, std::sync::Arc<crate::texevents::Hosted>)> {
    make_event_found(at, crate::texevents::lookup(view), false)
}

/// [`make_event`] of what the registry had for the view when it was read
/// (`crate::texevents` `lookup`; a title slot's making, `judged`: what
/// `crate::texevents::hold` judged).
pub(super) fn make_event_found(
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    found: Result<(std::sync::Arc<crate::texevents::Hosted>, [u32; 10]), crate::texevents::Miss>,
    judged: bool,
) -> Option<(Kept, std::sync::Arc<crate::texevents::Hosted>)> {
    let (hosted, words) = match found {
        Ok(found) => found,
        Err(_miss) => {
            #[cfg(feature = "diagnostics")]
            crate::nullviews::made(match _miss {
                crate::texevents::Miss::NoEntry => crate::nullviews::NO_ENTRY,
                crate::texevents::Miss::Other => crate::nullviews::OTHER_DESC,
                crate::texevents::Miss::NoMemory => crate::nullviews::NO_MEMORY,
                crate::texevents::Miss::Creation => crate::nullviews::CREATION,
            });
            return None;
        }
    };
    // (Made here if neither the texture thread nor a drain needed it yet;
    // none: the host had no memory for it.)
    let Some(texture) = hosted.texture(crate::texevents::Maker::Slot) else {
        #[cfg(feature = "diagnostics")]
        crate::nullviews::made(crate::nullviews::REFUSED);
        return None;
    };
    let kept = make_event_texture(at, &hosted, texture, &words, judged)?;
    Some((kept, hosted))
}

/// Makes the host SRV at `at` for an already-created registry texture `texture`.
/// Separated from [`make_event_found`] so the off-lock `By::Ahead` path can run
/// `GetDesc` and `CreateShaderResourceView` with neither `SHADER_HEAPS` nor
/// `made_locks` held.
pub(super) fn make_event_texture(
    at: D3D12_CPU_DESCRIPTOR_HANDLE,
    hosted: &crate::texevents::Hosted,
    texture: &ID3D12Resource,
    words: &[u32; 10],
    judged: bool,
) -> Option<Kept> {
    let host = host()?;
    let mut desc = srv_desc(words);
    if !event_view_fits(texture, &mut desc) {
        #[cfg(feature = "diagnostics")]
        crate::nullviews::made(crate::nullviews::REFUSED);
        return None;
    }
    #[cfg(feature = "diagnostics")]
    crate::nullviews::made(if hosted.ready() { 0 } else { crate::nullviews::NOT_FILLED });
    // SAFETY: a live texture and a slot of our heap.
    unsafe { host.device.CreateShaderResourceView(texture, Some(&desc), at) };
    // The view's age at this write (`crate::texevents::view_age`): a view
    // first made here is noted now. A title slot's is counted by its age
    // (lists already on the card read the slot); a view first made in a
    // list's own slot is counted apart (only lists recorded after this
    // read that slot, `super::stage`).
    if crate::texevents::view_age_watched() {
        use std::sync::atomic::Ordering::Relaxed;
        let (started, finished) = (crate::host::started(), crate::host::finished());
        // (A view made after a note that none would be, which the same
        // checks above rule out, is noted as made now and counted young.)
        let stamp = match hosted.view_note(words) {
            Some(crate::texevents::ViewNote::Made(stamp)) => Some(stamp),
            Some(crate::texevents::ViewNote::NoView) | None => None,
        };
        if stamp.is_none() {
            hosted.view_noted(words, crate::texevents::ViewNote::Made(started));
        }
        if judged {
            let age = if finished >= started {
                2
            } else if stamp.is_some_and(|s| finished >= s) {
                0
            } else {
                1
            };
            crate::texevents::VIEW_AGES[age].fetch_add(1, Relaxed);
        } else if stamp.is_none() {
            crate::texevents::VIEWS_BY_LISTS.fetch_add(1, Relaxed);
        }
    }
    crate::shows::wrote(at, Some(texture), "as a view of a placed texture");
    Some(Some(texture.clone()))
}

/// Whether the host can make the shader view `desc` of a registry texture
/// ([`fits`], which may change its format, then [`in_texture`]): both judged
/// from one description of `texture`, asked of the runtime once.
pub(super) fn event_view_fits(texture: &ID3D12Resource, desc: &mut D3D12_SHADER_RESOURCE_VIEW_DESC) -> bool {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    fits_desc(&d, Some(&mut desc.Format), false, &[]) && in_texture_desc(&d, &view_words(desc), 4, false)
}

/// The host view a slot's record of `hosted` with the view `words` is made
/// of ([`make_event_found`]), made now in a slot of a heap no list reads,
/// if it was not made yet (`crate::texevents::view_age`): the host keeps a
/// texture's views by description, so the slot's write later finds this
/// one. Noted with the number of the last submission started; words that
/// slot's write makes no view of (the same checks) are noted so
/// (`crate::texevents::ViewNote::NoView`), and checked again at every
/// call: a view made of them after all is noted as made then. Left without
/// a note only if the view could not be made here: a title slot then waits
/// and this is tried again (`crate::texevents::hold`). `by`: who asks, if
/// the texture is made now.
pub(crate) fn preview(hosted: &crate::texevents::Hosted, words: &[u32; 10], by: crate::texevents::Maker) {
    struct Scratch(ID3D12DescriptorHeap);
    // SAFETY: D3D12 heaps are free-threaded; the slot is written under the lock.
    unsafe impl Send for Scratch {}
    static SCRATCH: std::sync::Mutex<Option<Scratch>> = std::sync::Mutex::new(None);
    use crate::texevents::ViewNote;
    if matches!(hosted.view_note(words), Some(ViewNote::Made(_))) {
        return;
    }
    let Some(host) = host() else { return };
    let Some(texture) = hosted.texture(by) else {
        hosted.view_noted(words, ViewNote::NoView);
        return;
    };
    let mut desc = srv_desc(words);
    if !event_view_fits(texture, &mut desc) {
        hosted.view_noted(words, ViewNote::NoView);
        return;
    }
    let mut scratch = SCRATCH.lock().unwrap_or_else(|e| e.into_inner());
    if matches!(hosted.view_note(words), Some(ViewNote::Made(_))) {
        return;
    }
    if scratch.is_none() {
        // SAFETY: a plain heap of one view, not shader visible.
        let heap: windows::core::Result<ID3D12DescriptorHeap> = unsafe {
            host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        };
        let Ok(heap) = heap else { return };
        *scratch = Some(Scratch(heap));
    }
    let Some(Scratch(heap)) = scratch.as_ref() else { return };
    // SAFETY: a live texture and the scratch heap's one slot, under its lock.
    unsafe {
        host.device.CreateShaderResourceView(texture, Some(&desc), heap.GetCPUDescriptorHandleForHeapStart());
    }
    hosted.view_noted(words, ViewNote::Made(crate::host::started()));
    PREVIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Views made ahead by [`preview`].
pub(crate) static PREVIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A shader view of a texture the title placed in memory itself, as a view
/// of the resource made for that memory (on first use); one in another
/// format, of the memory of a texture the host writes, that the pair table
/// casts (`crate::formatviews`), as a view of that texture.
pub(crate) fn placed_texture(view: &View) -> Option<View> {
    placed_texture_with(view, false)
}

/// [`placed_texture`]; `making`: for the making of a slot, counted.
pub(super) fn placed_texture_with(view: &View, making: bool) -> Option<View> {
    const BUFFER: u32 = 1;
    use crate::formatviews::{N, add};
    let View::Placed(false, resource, desc) = view else {
        return None;
    };
    // The registry's views lie where no texture the host writes does
    // (`crate::texevents::takes`): none of them is a cast view.
    if resource[0] == BUFFER || crate::texevents::takes(view) {
        return None;
    }
    let address = u64::from(desc[10]) | u64::from(desc[11]) << 32;
    let words: Option<[u32; 10]> = desc[..10].try_into().ok();
    // The view's format, or the description's if it names none.
    let format = if desc[0] != 0 { desc[0] } else { resource[8] };
    match crate::resource::cast_at(address, resource, format) {
        Some(Ok((written, copy))) => {
            if making {
                add(N::Views, 1);
                copy.note_cast_view();
            }
            return Some(View::Shader(written as usize, words));
        }
        Some(Err(why)) if making => add(
            match why {
                crate::resource::Left::Shape => N::LeftShape,
                crate::resource::Left::NotCastable => N::LeftNotCastable,
            },
            1,
        ),
        _ => {}
    }
    let texture = crate::resource::texture_at(address, resource)?;
    Some(View::Shader(texture as usize, words))
}

/// What a use of a texture view finds the view to be (`crate::draw`'s
/// `readable`): the view a placed one stands for, and that view's texture on
/// the host. A staged view of a texture keeps it from its making
/// (`crate::descriptor::stage`'s `Kept`), and a use of it does only what belongs to the
/// list. It is a property of the view while the staged view answers:
/// - a placed view's answer, a cast, an alias and whether the title's
///   events take the view are found by what lies at the view's address (a
///   texture the host writes, a texture object), and each change there is
///   told (`crate::resource`'s `object_changed`), which makes the staged
///   views of that address again (`crate::descriptor::stage::changed`);
/// - a host copy is made once, with its twin, before the staged view's own
///   host view is made of it, and is kept until the title releases the
///   texture, which ends the views of it (`crate::descriptor::stage::forgot`; the
///   textures made for placed views are kept for the run).
pub(crate) struct TextureUse {
    /// A view the title placed, as a view of the texture made for its
    /// memory or cast over it ([`placed_texture`]); none for any other view.
    pub(crate) placed: Option<View>,
    /// The host side of the view (as placed).
    pub(crate) side: TextureSide,
}

/// A texture view's host side, as a use asks for it ([`TextureUse`]).
#[derive(Default)]
pub(crate) struct TextureSide {
    /// A view the title placed in another format that is a view of the
    /// texture the host writes there (`crate::formatviews`).
    pub(crate) cast: bool,
    /// The texture's host copy.
    pub(crate) copy: Option<std::sync::Arc<crate::resource::HostTexture>>,
    /// Of an unordered view of a depth texture: its colour twin, which the
    /// writes go to (`crate::resource::Twin`).
    pub(crate) twin: Option<std::sync::Arc<crate::resource::Twin>>,
    /// Of a shader view of a texture made for a placed view: the texture the
    /// host writes in the same memory, whose texels it shows
    /// (`crate::resource::alias_of`).
    pub(crate) alias: Option<usize>,
}

impl TextureSide {
    /// Of `view`, a view as [`placed_texture`] leaves it (`placed`: one it
    /// gave), found as a use finds it: the host copy is made if it is not
    /// yet. Empty for a view of neither kind.
    pub(crate) fn of(view: &View, placed: bool) -> Self {
        match view {
            View::Shader(resource, _) => {
                let this = *resource as crate::object::This;
                TextureSide {
                    cast: placed && !crate::resource::made_for_views(this),
                    copy: crate::resource::host_side(this).map(|(copy, _)| copy),
                    twin: None,
                    alias: crate::resource::alias_of(this).map(|source| source as usize),
                }
            }
            View::Unordered(resource, ..) => match crate::resource::host_side(*resource as crate::object::This) {
                Some((copy, twin)) => TextureSide { copy: Some(copy), twin, ..TextureSide::default() },
                None => TextureSide::default(),
            },
            _ => TextureSide::default(),
        }
    }

    /// Whether `other` is the same host side.
    #[cfg(feature = "diagnostics")]
    fn same(&self, other: &TextureSide) -> bool {
        fn same<T>(a: &Option<std::sync::Arc<T>>, b: &Option<std::sync::Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        self.cast == other.cast
            && same(&self.copy, &other.copy)
            && same(&self.twin, &other.twin)
            && self.alias == other.alias
    }
}

/// What a use of `view` finds it to be ([`TextureUse`]), asked as a use asks,
/// if it is a view of a texture: a shader or unordered view of one, or a
/// view the title placed in a texture's memory. None for a view of a buffer
/// and of nothing.
pub(crate) fn texture_use(view: &View) -> Option<TextureUse> {
    const BUFFER: u32 = 1;
    let placed = placed_texture(view);
    let shown = placed.as_ref().unwrap_or(view);
    let texture = match shown {
        View::Shader(r, _) | View::Unordered(r, ..) => {
            *r != 0 && crate::resource::buffer_bytes(*r as crate::object::This).is_none()
        }
        View::Placed(false, resource, _) => resource[0] != BUFFER,
        _ => false,
    };
    if !texture {
        return None;
    }
    let side = TextureSide::of(shown, placed.is_some());
    Some(TextureUse { placed, side })
}

/// Diagnostics builds: at every use of a
/// staged view's kept [`TextureUse`], it is compared with the one a use
/// finds now ([`texture_use`]); differences counted (`drawstat`), the first
/// few said. What a use finds now is asked as a use asks: the host copy of
/// a texture the kept one does not name is made if it is not yet, as the
/// use would have made it without the kept one.
#[cfg(feature = "diagnostics")]
pub(crate) mod texture_check {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::{TextureUse, View, drawstat};

    /// `kept`, a staged view's of `view`, against what a use finds now.
    pub(crate) fn compare(view: &View, kept: &TextureUse) {
        drawstat::add(drawstat::TEXTURE_CHECK_COMPARED, 1);
        let fresh = super::texture_use(view);
        if fresh.as_ref().is_some_and(|f| f.placed == kept.placed && f.side.same(&kept.side)) {
            return;
        }
        drawstat::add(drawstat::TEXTURE_CHECK_DIFFERENT, 1);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let describe = |t: Option<&TextureUse>| match t {
                Some(t) => format!(
                    "placed {:?}, cast {}, copy {:?}, twin {}, alias {:x?}",
                    t.placed,
                    t.side.cast,
                    t.side.copy.as_ref().map(std::sync::Arc::as_ptr),
                    t.side.twin.is_some(),
                    t.side.alias,
                ),
                None => "no texture".into(),
            };
            tracing::warn!(
                ?view,
                "bind path check: a staged view kept another texture than a use finds now: kept {}, found {} \
                 (the first 16 are said)",
                describe(Some(kept)),
                describe(fresh.as_ref()),
            );
        }
    }
}
