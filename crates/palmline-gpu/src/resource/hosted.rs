//! A title texture's host side ([`Hosted`]): how it came to be, whether the
//! title fills it, and its host copy made at first use.

use std::ffi::c_void;

use crate::object::This;

use crate::object;

use super::{BUFFER, Backing, DEPTH_FORMATS, ResourceDesc, TEXTURE_3D, family, resource};
use super::at_address::{ADDRESSED, object_changed};
use super::methods::resource_release;
use super::placed::TARGETS_AT;
use super::formats::footprint;
use super::host_texture::{HostTexture, host_texture};
use super::placed::PLACED_TEXTURES;
use super::twins::{Twin, twin_texture};

/// What a title texture has on the host: its host copy and, for a depth
/// texture shaders also write, the colour twin.
pub(crate) type Made = (std::sync::Arc<HostTexture>, Option<std::sync::Arc<Twin>>);

/// A title texture's host side. The host copy is made when something first
/// uses the texture, not when the title creates it: the title
/// had created 3,871 textures (9.2 GB on the host) before its world's first
/// frame, of which a frame's lists name some hundreds, on a card
/// with 12 GB. A title texture is memory the title has either way; its host
/// copy is the card's.
pub(super) struct Hosted {
    /// The host copy (and twin) once made. Taken out again only when the
    /// title releases the resource.
    pub(super) made: std::sync::Mutex<Option<Made>>,
    /// The layout (a `D3D12_BARRIER_LAYOUT`; for a creation with a legacy
    /// state, the layout of that state) and clear value the title created
    /// the texture with.
    pub(super) layout: u32,
    pub(super) clear: Option<[u32; 5]>,
    /// The host refused to make it: not tried again.
    pub(super) refused: std::sync::atomic::AtomicBool,
    /// A texture of [`PLACED_TEXTURES`].
    pub(super) placed: std::sync::atomic::AtomicBool,
    /// Its contents come from the title's events (`crate::texevents`). Its
    /// host copy is filled whole from title memory when it is made (the
    /// last event left the memory as it is) and again at each event (an
    /// Unmap after a write lock, the video write-back).
    /// Set at the creation of a texture object the title fills, and for a
    /// texture [`texture_at`] makes for views placed at such an object's
    /// memory.
    pub(super) evented: std::sync::atomic::AtomicBool,
    /// The host wrote it by a copy or resolve (`crate::texture::host_written`):
    /// its contents are on the host, not in title memory.
    pub(super) host_written: std::sync::atomic::AtomicBool,
    /// The title wrote it by a lock although its contents are the host's
    /// (its flags, or `host_written`): from that Unmap on its lock writes
    /// are its content events (`crate::texevents` `lock_written`), and a host
    /// copy made after one is filled from its memory. It stays the host's
    /// otherwise.
    pub(super) locked: std::sync::atomic::AtomicBool,
    /// It left the tables others find it in ([`unlist`]), for good.
    pub(super) unlisted: std::sync::atomic::AtomicBool,
    /// The formats the title's own castable list names (device 0x3f8,
    /// [`create_committed3`]): its host copy is made castable to them too
    /// (`crate::formatviews`).
    pub(super) casts: Box<[u32]>,
}

/// How a title texture came to be, for the texture events' counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Creation {
    /// The title's object at an address of its own (device 0x428): its
    /// initial data is tiled there before the call.
    Address,
    /// A committed resource (0x3f8): memory of ours, zeros until the title
    /// writes it through a Map.
    Committed,
    /// Placed in a heap (memory of ours).
    Heap,
    /// Made by [`texture_at`] for views placed at an object's memory.
    PlacedView,
}

impl Creation {
    pub(crate) fn index(self) -> usize {
        self as usize
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn name(self) -> &'static str {
        match self {
            Creation::Address => "the title's object at an address",
            Creation::Committed => "committed",
            Creation::Heap => "placed in a heap",
            Creation::PlacedView => "made for placed views at an object's memory",
        }
    }
}

/// How `this` (a texture) came to be.
pub(crate) fn creation(this: This) -> Creation {
    let r = resource(this);
    match r.backing {
        Backing::Committed(_) => Creation::Committed,
        Backing::Placed { .. } => Creation::Heap,
        Backing::Address(_) if r.host.placed.load(std::sync::atomic::Ordering::Relaxed) => Creation::PlacedView,
        // (An object at a loaded handle is the title's object at its
        // texture's place; it has no memory and no events.)
        Backing::Address(_) | Backing::Handle(_) => Creation::Address,
    }
}

/// Whether `this` takes its contents from the title's texture events
/// ([`Hosted::evented`]).
pub(crate) fn evented(this: This) -> bool {
    !this.is_null() && resource(this).host.evented.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether `this` is one of the title's own texture objects at an address
/// ([`ADDRESSED`]): the textures [`textures_at`] its memory gives are those
/// its events reach.
pub(crate) fn addressed(this: This) -> bool {
    !this.is_null() && matches!(resource(this).backing, Backing::Address(_)) && creation(this) == Creation::Address
}

/// A texture object the title fills was created (`kind`): its contents come
/// from the title's texture events from now on ([`Hosted::evented`]).
/// The textures [`texture_at`] made for placed views at the memory of the
/// title's own object take theirs from the same events: the creation is the
/// first, so those with a host copy are filled now.
pub(super) fn evented_from_creation(this: This, kind: Creation) {
    use std::sync::atomic::Ordering::Relaxed;
    if this.is_null() {
        return;
    }
    let r = resource(this);
    if r.desc.dimension == BUFFER {
        return;
    }
    crate::texevents::object_created(this, kind);
    if !fills(&r.desc) {
        return;
    }
    r.host.evented.store(true, Relaxed);
    if kind != Creation::Address {
        return;
    }
    let address = r.data() as u64;
    let size = footprint(&r.desc).map_or(0, |f| f.size);
    let placed: Vec<usize> = PLACED_TEXTURES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .range((address, [0; 14])..=(address, [u32::MAX; 14]))
        .map(|(_, &p)| p)
        .collect();
    for p in placed {
        let p = p as This;
        if !within(p, size) {
            continue;
        }
        resource(p).host.evented.store(true, Relaxed);
        if let Some(host) = host_copy_made(p) {
            crate::texevents::object_made(p, &host);
        }
    }
}

/// Whether placed texture `placed` lies within `size` bytes of its start.
pub(super) fn within(placed: This, size: u64) -> bool {
    footprint(&resource(placed).desc).is_some_and(|f| f.size <= size)
}

/// For the memory line: host copies of title textures made since the
/// start.
pub(crate) static COPIES_MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Every title texture alive (not buffers), by address: for the statements
/// that find a texture by address after the fact ([`host_copy_stated`]) and
/// the memory line. A texture leaves the table before it is freed.
static TEXTURES: std::sync::Mutex<std::collections::BTreeSet<usize>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

/// Puts the title texture `this`, just handed out, into the tables others
/// find it in ([`TEXTURES`], [`TARGETS_AT`]). Not before it is handed out:
/// until then a box owns it, beside which no one may refer to it.
pub(super) fn list_texture(this: This) {
    textures().insert(this as usize);
    let r = resource(this);
    if !fills(&r.desc) {
        TARGETS_AT.lock().unwrap_or_else(|e| e.into_inner()).insert(r.data() as u64, this as usize);
        object_changed(r.data() as u64);
    }
}

/// Takes the title texture `this` out of every table others find it in
/// ([`TEXTURES`], [`TARGETS_AT`], [`ADDRESSED`], the texture events'); does
/// nothing for one that is in none or left them already. Called at its last
/// release before a box owns it again ([`resource_release`]): whoever looks
/// at a texture in one of the tables does so under the table's lock, so once
/// this returns no one refers to the texture but its release. `this` is not
/// yet freed.
pub(super) fn unlist(this: This) {
    let r = resource(this);
    // (Relaxed: only the release that ends the texture and its drop behind
    // it, on one thread, ask.)
    if r.host.unlisted.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    #[cfg(test)]
    held_texture_tests::note_unlist(this as usize);
    if r.desc.dimension == BUFFER {
        return;
    }
    let object = this as usize;
    textures().remove(&object);
    crate::texevents::object_released(this);
    if !fills(&r.desc) {
        let mut targets = TARGETS_AT.lock().unwrap_or_else(|e| e.into_inner());
        let at = r.data() as u64;
        if targets.get(&at) == Some(&object) {
            targets.remove(&at);
            object_changed(at);
        }
    }
    // One the title created at an address ([`ADDRESSED`]; those
    // `texture_at` makes are marked placed).
    if let Backing::Address(at) = r.backing
        && !r.host.placed.load(std::sync::atomic::Ordering::Relaxed)
    {
        let mut addressed = ADDRESSED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(objects) = addressed.get_mut(&(at as u64)) {
            objects.retain(|&o| o != object);
            if objects.is_empty() {
                addressed.remove(&(at as u64));
                object_changed(at as u64);
            }
        }
    }
}

pub(super) fn textures() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<usize>> {
    TEXTURES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a texture described by `desc` takes its contents from title
/// memory: one the host neither renders to nor writes (no target, depth or
/// unordered access flag). Its host copy can be made again from that
/// memory; any other texture's contents exist on the host alone.
pub(super) fn fills(desc: &ResourceDesc) -> bool {
    const TARGET_DEPTH_UNORDERED: u32 = 0x7;
    desc.dimension != BUFFER && desc.flags & TARGET_DEPTH_UNORDERED == 0
}

/// Whether the title fills texture `this` itself ([`fills`]).
pub(crate) fn title_fills(this: This) -> bool {
    !this.is_null() && fills(&resource(this).desc)
}

/// The title wrote texture `this`, one the host writes or wrote, by a lock:
/// its lock writes are its content events from now on ([`Hosted::locked`]).
/// Whether this is the first.
pub(crate) fn follow_locks(this: This) -> bool {
    !this.is_null() && !resource(this).host.locked.swap(true, std::sync::atomic::Ordering::Relaxed)
}

/// Why a lock's write of texture `this` cannot go into its host copy, if
/// it cannot: a depth texture (the host copies whole subresources of depth
/// only, and one shaders also write has a colour twin the copy would miss;
/// the title locks none for writing) or one of several samples (no copy
/// from a buffer reaches it).
pub(crate) fn lock_excluded(this: This) -> Option<&'static str> {
    const DEPTH: u32 = 0x2;
    let d = &resource(this).desc;
    if d.flags & DEPTH != 0 {
        Some("depth")
    } else if d.sample_count > 1 {
        Some("multisampled")
    } else {
        None
    }
}

/// Texture `this`'s description as a line names it: dimension, width x
/// height x depth or layers, levels, format, flags, samples.
pub(crate) fn shape(this: This) -> String {
    let d = &resource(this).desc;
    let dimension = match d.dimension {
        2 => "1D",
        3 => "2D",
        TEXTURE_3D => "3D",
        _ => "?",
    };
    format!(
        "{dimension} {}x{}x{} levels {} format {} flags {:#x} samples {}",
        d.width, d.height, d.depth_or_array_size, d.mip_levels, d.format, d.flags, d.sample_count
    )
}

/// Whether `this` is a texture whose host copy is not made yet (and may
/// still be; host copies are made on first use): a descriptor slot written
/// with a view of it waits (`crate::descriptor::make_waiting`).
pub(crate) fn host_waits(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    let r = resource(this);
    r.desc.dimension != BUFFER
        && !r.host.refused.load(std::sync::atomic::Ordering::Relaxed)
        && r.host.made.lock().unwrap_or_else(|e| e.into_inner()).is_none()
}

/// The host side of title texture `this`: made now if it is not there and
/// `make` says so. `None` for buffers and for textures the host refuses.
pub(super) fn hosted(this: This, make: bool) -> Option<Made> {
    use std::sync::atomic::Ordering::Relaxed;
    let r = resource(this);
    if r.desc.dimension == BUFFER {
        return None;
    }
    let mut made = r.host.made.lock().unwrap_or_else(|e| e.into_inner());
    if made.is_none() {
        if !make || r.host.refused.load(Relaxed) {
            return None;
        }
        let clear = r
            .host
            .clear
            .as_ref()
            .map_or(std::ptr::null(), |c| std::ptr::from_ref(c).cast::<c_void>());
        // In the layout the title created it with, as the host has that
        // layout (`crate::barriers`): the title's barriers of it start
        // there.
        let layout = crate::barriers::made_in(r.host.layout, r.desc.flags & 6 == 6);
        // A title's object at an address may be a member of the alias
        // pool, placed in its heap (`crate::poolheap`).
        let at = match r.backing {
            Backing::Address(at) if !r.host.placed.load(Relaxed) => at as usize,
            _ => 0,
        };
        let Some((texture, casts)) = host_texture(&r.desc, layout, clear, Some(&r.host.casts), at) else {
            r.host.refused.store(true, Relaxed);
            return None;
        };
        // Over the name `host_texture` gave it: the title's object, and the
        // name the title gave that, for a report of a fault on the card.
        crate::host::name(&texture, || {
            format!(
                "title texture {this:p} {}x{} f{} flags {:#x}{}",
                r.desc.width,
                r.desc.height,
                r.desc.format,
                r.desc.flags,
                crate::object::title_name(this).map(|n| format!(" \"{n}\"")).unwrap_or_default()
            )
        });
        let twin = twin_texture(&r.desc, &texture);
        // One line per depth texture with unordered access: its address is
        // the one target dumps and the captured frame's list of commands
        // name.
        if r.desc.flags & 6 == 6 {
            tracing::debug!(
                resource = ?this,
                desc = ?r.desc,
                twin = twin.is_some(),
                "depth textures: one with unordered access made"
            );
        }
        let mut host = HostTexture::new(texture, layout);
        host.filled = fills(&r.desc);
        if !casts.is_empty() {
            use crate::formatviews::{N, add};
            add(N::Made, 1);
            add(N::Alive, 1);
            add(N::AliveBytes, host.bytes);
            host.casts = casts;
        }
        COPIES_MADE.fetch_add(1, Relaxed);
        let host = std::sync::Arc::new(host);
        // A texture of the title's events: filled whole from title memory
        // now (what its last event left there), ahead of the next
        // submission, and fed from then on. Under the lock: a thread that
        // asks for the host copy finds it fed once its upload is queued.
        // So is one the host writes that the title wrote by a lock.
        if r.host.evented.load(Relaxed) || r.host.locked.load(Relaxed) {
            crate::texevents::object_made(this, &host);
        }
        *made = Some((host, twin));
        // Slots the title wrote with views of it while it had no host copy
        // are made before the next submission runs.
        crate::descriptor::texture_made(this as usize);
    }
    made.clone()
}

/// A statement of the title's said the memory of texture `resource` written
/// while it had no host copy (`crate::texevents` `feed`), or a slot made
/// inside a submission's drain found it so (`crate::descriptor`
/// `stated_late`): if slots wait for its copy, the copy is made now, and its
/// making fills it from the statement. Whether it was. `resource` may be
/// gone by now (whoever found it holds nothing of it): it is looked up
/// under the table's lock, which a texture leaves before it is freed.
pub(crate) fn host_copy_stated(resource: This) -> bool {
    let all = textures();
    all.contains(&(resource as usize))
        && crate::descriptor::waits(resource as usize)
        && host_waits(resource)
        && hosted(resource, true).is_some()
}

/// The host copy of title texture `this` if it is made, without making it
/// (for diagnostics, which must not count as a use).
#[cfg(feature = "diagnostics")]
pub(crate) fn host_made<'a>(
    this: This,
) -> Option<&'a windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
    if this.is_null() {
        return None;
    }
    let (host, _) = hosted(this, false)?;
    // SAFETY: as in `host_resource`.
    Some(unsafe { &*std::ptr::from_ref(&host.texture) })
}

/// How many textures placed in title memory have a resource of ours
/// (never released), for the memory lines.
pub(crate) fn placed_textures() -> u64 {
    PLACED_TEXTURES.lock().unwrap_or_else(|e| e.into_inner()).len() as u64
}

/// The host GPU's copy of a title resource, if it has one: made now if
/// this is the texture's first use ([`Hosted`]). Asking is a use; what must
/// not count as one asks `host_made`.
pub(crate) fn host_resource<'a>(
    this: This,
) -> Option<&'a windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
    if this.is_null() {
        return None;
    }
    let (host, _) = hosted(this, true)?;
    // SAFETY: the resource holds the host copy until the title releases it
    // (lists and slots that name the texture hold it past that).
    Some(unsafe { &*std::ptr::from_ref(&host.texture) })
}

/// A title texture's host copy, shared, for a list to hold.
pub(crate) fn host_copy(this: This) -> Option<std::sync::Arc<HostTexture>> {
    if this.is_null() {
        return None;
    }
    hosted(this, true).map(|made| made.0)
}

/// A title texture's host copy and twin, made now if this is its first use,
/// in one ask ([`hosted`]): what a use passes down to the steps that need
/// either. Asking is a use.
pub(crate) fn host_side(this: This) -> Option<Made> {
    if this.is_null() {
        return None;
    }
    hosted(this, true)
}

/// A title texture held for a pass of the layer's own outside the title's
/// commands (ray reconstruction's inputs): its host copy, what the pass
/// needs to know of it, and a reference to the title's object, so that
/// neither is freed while this lives ([`held_texture`]). Its drop may be the
/// object's last release, which takes the locks of the tables of textures
/// ([`unlist`]): it is never dropped under one of them.
pub(crate) struct HeldTexture {
    /// The host copy's texture.
    pub(crate) resource: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    /// The host copy: the layout it has at a point of a list
    /// (`crate::host::HostList::layout_of_now`), for a list to hold.
    pub(crate) host: std::sync::Arc<HostTexture>,
    /// The size of its first level, in texels, and its levels.
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) mip_levels: u16,
    /// The host copy's own format, which the title's may not be
    /// ([`host_desc`]): what views it takes, [`HeldTexture::allows_srv_format`]
    /// says.
    pub(crate) format: u32,
    /// It was made without shader access: no shader view of it is legal.
    pub(crate) deny_shader_resource: bool,
    /// It lies in the alias pool's heap ([`HostTexture::pooled`]): other
    /// textures share its memory, so what it holds lasts only between the
    /// title's barriers that hand that memory from one to another.
    pub(crate) alias: bool,
    _title: TitleRef,
}

impl HeldTexture {
    /// Whether the host takes a shader resource view of it in `format`
    /// ([`srv_format_allowed`]), by how the host copy was made.
    pub(crate) fn allows_srv_format(&self, format: u32) -> bool {
        srv_format_allowed(self.format, self.host.casts(), self.deny_shader_resource, format)
    }
}

/// Whether a texture made in host format `own`, castable to `casts`
/// ([`HostTexture::casts`]: empty where the host refused the list or does
/// not cast) and with (`deny`) or without the flag that denies shader
/// access, takes a shader resource view in `view`: in its own format, in one
/// of its castable ones, or, if it is typeless, in one of its family. A
/// typed texture takes no other format of its family: whether the device
/// casts those is not asked where textures are made. A typeless format and a
/// depth one (a typed depth texture's own) are no shader view's.
fn srv_format_allowed(own: u32, casts: &[u32], deny: bool, view: u32) -> bool {
    if deny || view == 0 || crate::barriers::typeless(view) || DEPTH_FORMATS.iter().any(|&(typed, _)| typed == view) {
        return false;
    }
    view == own || casts.contains(&view) || (crate::barriers::typeless(own) && family(view) == own)
}

/// A reference to a title resource that [`hold_listed`] took, given back
/// at drop through the resource's own release, which frees the resource
/// if the title let go of it meanwhile.
struct TitleRef(This);

impl Drop for TitleRef {
    fn drop(&mut self) {
        // The reference `add_ref_alive` took is this one's, released once.
        resource_release(self.0);
    }
}

/// The title texture whose object is at `address` (the object's address,
/// as the title names the resource), held ([`HeldTexture`]). `None` for 0,
/// for an address that is no live title texture (never one, or released),
/// for one whose host copy is not made (none is made here: asking is no
/// use) and for one whose width the host gives past `u32`. No reference is
/// kept by a miss.
///
/// Sound against the title's release on another thread: the address is
/// looked up and the reference taken under the table's lock, through the
/// object's count alone ([`object::add_ref_alive`]), and the last release
/// takes that lock to unlist the texture before a box owns it
/// ([`resource_release`]). So either the release is first, and the address
/// is not listed or its count is 0 (the release then waits for the lock, the
/// texture whole); or the reference is first, and that release is not the
/// last.
pub(crate) fn held_texture(address: usize) -> Option<HeldTexture> {
    let title = hold_listed(&textures(), address)?;
    // The table's lock is let go: the reference keeps the object, and the
    // object its host copy.
    let (host, _) = hosted(title.0, false)?;
    // SAFETY: a plain query on a live resource.
    let desc = unsafe { host.texture.GetDesc() };
    let deny = windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
    Some(HeldTexture {
        resource: host.texture.clone(),
        width: u32::try_from(desc.Width).ok()?,
        height: desc.Height,
        mip_levels: desc.MipLevels,
        format: desc.Format.0 as u32,
        deny_shader_resource: desc.Flags.0 & deny.0 != 0,
        alias: host.pooled(),
        host,
        _title: title,
    })
}

/// A reference to the title texture at `address` if `all`, the table of
/// title textures under its lock ([`textures`]), lists it and the title
/// still holds it ([`object::add_ref_alive`]).
fn hold_listed(all: &std::collections::BTreeSet<usize>, address: usize) -> Option<TitleRef> {
    if !all.contains(&address) {
        return None;
    }
    let this = address as This;
    object::add_ref_alive(this).then(|| TitleRef(this))
}

/// Whether the host wrote texture `this` by a copy or resolve
/// ([`Hosted::host_written`]). `this` is a live resource.
pub(crate) fn host_wrote(this: This) -> bool {
    !this.is_null() && resource(this).host.host_written.load(std::sync::atomic::Ordering::Relaxed)
}

/// The host writes texture `this` by a copy or resolve: whether it had not
/// before.
pub(crate) fn note_host_written(this: This) -> bool {
    !this.is_null() && !resource(this).host.host_written.swap(true, std::sync::atomic::Ordering::Relaxed)
}

/// Diagnostics: whether a title texture's host copy is fed by the title's
/// events (`None`: no host copy), asked without counting as a use.
#[cfg(feature = "diagnostics")]
pub(crate) fn host_copy_fed(this: This) -> Option<bool> {
    if this.is_null() {
        return None;
    }
    resource(this).host.made.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(h, _)| h.fed())
}

/// A title texture's host copy if it is made, without making it.
pub(crate) fn host_copy_made(this: This) -> Option<std::sync::Arc<HostTexture>> {
    if this.is_null() {
        return None;
    }
    hosted(this, false).map(|made| made.0)
}

#[cfg(test)]
pub(super) mod held_texture_tests {
    use super::*;
    use crate::object::{self, Iid, S_OK};
    use super::super::{HEAP_IIDS, HeapDesc, HeapProperties, RESOURCE_IIDS, Resource};
    use super::super::creation::committed;
    use super::super::memory::{create_heap, heap_release};
    use super::super::methods::resource_release;
    use super::super::placed::{TARGETS_AT, create_placed};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
    use std::sync::{Barrier, Mutex, MutexGuard};

    /// Resources a box owned for their drop while the table of textures
    /// still listed them (must be none but for the test's own).
    static LISTED_AT_DROP: AtomicU64 = AtomicU64::new(0);

    /// `Drop for Resource` starts for the resource at `address`.
    pub(in crate::resource) fn note_drop(address: usize) {
        if textures().contains(&address) {
            LISTED_AT_DROP.fetch_add(1, Relaxed);
        }
    }

    thread_local! {
        /// The resources this thread took out of the tables, in order.
        static UNLISTED: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// `unlist` goes through the tables for the resource at `address`.
    pub(in crate::resource) fn note_unlist(address: usize) {
        UNLISTED.with_borrow_mut(|u| u.push(address));
    }

    /// The tests that read [`LISTED_AT_DROP`] or list textures take turns:
    /// a texture freed in one leaves its address to another's.
    fn alone() -> MutexGuard<'static, ()> {
        static ALONE: Mutex<()> = Mutex::new(());
        ALONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A title heap for the textures' memory. Each texture holds a reference
    /// to it and gives it back when it is dropped, so its count says how many
    /// are not.
    fn heap() -> This {
        let properties = HeapProperties { kind: 1, cpu_pages: 0, pool: 0, creation_nodes: 1, visible_nodes: 1 };
        let desc = HeapDesc { size: 1 << 20, properties, alignment: 0, flags: 0 };
        let mut heap = std::ptr::null();
        assert_eq!(create_heap(std::ptr::null(), &desc, &HEAP_IIDS[0], &mut heap), S_OK);
        heap
    }

    /// The references to `heap` beside the test's own: its textures not yet
    /// dropped.
    fn alive(heap: This) -> u32 {
        object::add_ref(heap);
        heap_release(heap) - 1
    }

    /// A texture the title creates, `width` texels wide, in `heap`: through
    /// the title's own creation call, listed, with the title's one reference
    /// and no host copy.
    fn title_texture(heap: This, width: u64) -> This {
        let desc = ResourceDesc {
            dimension: 3, // TEXTURE2D
            alignment: 0,
            width,
            height: 16,
            depth_or_array_size: 1,
            mip_levels: 1,
            format: 28, // R8G8B8A8_UNORM
            sample_count: 1,
            sample_quality: 0,
            layout: 0,
            flags: 1, // render target: in the table of those too
        };
        let mut this = std::ptr::null();
        let made = create_placed(std::ptr::null(), heap, 0, &desc, 0, std::ptr::null(), &RESOURCE_IIDS[0], &mut this);
        assert_eq!(made, S_OK);
        this
    }

    fn target_at(this: This) -> Option<usize> {
        let at = resource(this).data() as u64;
        TARGETS_AT.lock().unwrap_or_else(|e| e.into_inner()).get(&at).copied()
    }

    /// A listed live texture is held, and given back at drop; one the title
    /// released is missed, and so is an address the table never listed. No
    /// miss takes a reference.
    #[test]
    fn a_texture_is_held_only_while_the_title_has_it() {
        let _alone = alone();
        let heap = heap();
        let this = title_texture(heap, 64);
        let at = this as usize;
        assert_eq!(target_at(this), Some(at), "listed where the host's targets are found");

        let held = hold_listed(&textures(), at);
        assert!(held.is_some(), "a listed live texture is held");
        assert_eq!(object::add_ref(this), 3, "the title's and the held one");
        assert_eq!(resource_release(this), 2);
        drop(held);
        assert_eq!(object::add_ref(this), 2, "the held reference was given back");
        assert_eq!(resource_release(this), 1);

        assert!(hold_listed(&textures(), 0).is_none());
        assert!(hold_listed(&textures(), at + 8).is_none(), "never listed");
        assert!(held_texture(at).is_none(), "it has no host copy, and none is made");
        assert!(resource(this).host.made.lock().unwrap().is_none());
        assert_eq!(object::add_ref(this), 2, "no miss kept a reference");
        assert_eq!(resource_release(this), 1);

        // The title lets go while the pass holds it: the texture lives on,
        // listed, until the pass does too.
        let held = hold_listed(&textures(), at).expect("a live texture");
        assert_eq!(resource_release(this), 1);
        assert_eq!((resource(this).desc.width, alive(heap)), (64, 1));
        drop(held);
        assert_eq!(alive(heap), 0, "the held reference was the last");
        assert!(!textures().contains(&at));
        assert!(held_texture(at).is_none(), "released");
        assert_eq!(heap_release(heap), 0);
    }

    /// The order the aliasing rules ask for: a texture is out of the tables
    /// when a box owns it for its drop. The one dropped while listed shows
    /// that the count would tell, and that its drop unlists it.
    #[test]
    fn a_released_texture_leaves_the_tables_before_a_box_owns_it() {
        let _alone = alone();
        let heap = heap();
        let before = LISTED_AT_DROP.load(Relaxed);
        let this = title_texture(heap, 64);
        assert!(textures().contains(&(this as usize)));
        assert_eq!(resource_release(this), 0);
        assert_eq!((LISTED_AT_DROP.load(Relaxed) - before, alive(heap)), (0, 0));

        let this = title_texture(heap, 64);
        // SAFETY: made by the creation call in a box, with no other reference
        // and no other thread that knows of it.
        drop(unsafe { Box::from_raw(this.cast_mut().cast::<Resource>()) });
        assert_eq!((LISTED_AT_DROP.load(Relaxed) - before, alive(heap)), (1, 0), "positive control");
        assert!(!textures().contains(&(this as usize)));
        assert_eq!(heap_release(heap), 0);
    }

    /// The tables' locks are taken once for a texture's end: by its last
    /// release, or by the drop of one that had none.
    #[test]
    fn a_texture_is_taken_out_of_the_tables_once() {
        let _alone = alone();
        let heap = heap();
        let this = title_texture(heap, 64);
        let at = this as usize;
        drop(UNLISTED.take());
        object::add_ref(this);
        assert_eq!(resource_release(this), 1);
        assert_eq!(UNLISTED.take(), [0; 0], "the title still has it");
        assert_eq!(resource_release(this), 0);
        assert_eq!(UNLISTED.take(), [at], "by the release, and not by the drop behind it");
        assert!(!textures().contains(&at));

        let this = title_texture(heap, 64);
        let at = this as usize;
        // SAFETY: made by the creation call in a box, with no other reference
        // and no other thread that knows of it.
        drop(unsafe { Box::from_raw(this.cast_mut().cast::<Resource>()) });
        assert_eq!(UNLISTED.take(), [at], "by the drop");
        assert!(!textures().contains(&at));
        assert_eq!(alive(heap), 0);
        assert_eq!(heap_release(heap), 0);
    }

    /// A creation that only asks, or asks for an interface that is not
    /// there, lists nothing: the box is dropped at once.
    #[test]
    fn a_texture_not_handed_out_is_never_listed() {
        let _alone = alone();
        let heap = heap();
        let (listed, before) = (textures().clone(), LISTED_AT_DROP.load(Relaxed));
        let this = title_texture(heap, 64);
        let desc = resource(this).desc;
        let mut out = std::ptr::null();
        let create = |iid: *const Iid, out: *mut This| {
            create_placed(std::ptr::null(), heap, 0, &desc, 0, std::ptr::null(), iid, out)
        };
        assert_eq!(create(&RESOURCE_IIDS[0], std::ptr::null_mut()), object::S_FALSE);
        assert_eq!(create(&[0xEE; 16], &mut out), object::E_NOINTERFACE);
        assert!(out.is_null());
        assert_eq!(resource_release(this), 0);
        assert_eq!((LISTED_AT_DROP.load(Relaxed), alive(heap)), (before, 0));
        assert_eq!(*textures(), listed);
        assert_eq!(heap_release(heap), 0);
    }

    /// Threads that look a texture up by its address and hold it, against the
    /// title's last release of it, each round with a texture of its own that
    /// is freed for good: whoever gets it reads that round's texture, none
    /// gets it once it is gone, and each is dropped once, off the tables. (It
    /// cannot see an aliasing rule broken: that is the order
    /// [`a_released_texture_leaves_the_tables_before_a_box_owns_it`] checks.)
    #[test]
    fn holding_a_texture_races_its_last_release() {
        const ROUNDS: usize = 4_000;
        const HOLDERS: usize = 3;
        const TRIES: usize = 256;
        let _alone = alone();
        let heap = heap();
        let before = LISTED_AT_DROP.load(Relaxed);
        let (address, width) = (AtomicUsize::new(0), AtomicU64::new(0));
        let (start, end) = (Barrier::new(HOLDERS + 1), Barrier::new(HOLDERS + 1));
        // The holders that looked the round's texture up, and all holds taken.
        let (holders, holds) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let wrong = AtomicU64::new(0);
        std::thread::scope(|s| {
            for _ in 0..HOLDERS {
                s.spawn(|| {
                    for _ in 0..ROUNDS {
                        start.wait();
                        // (The barriers order these and the round's end.)
                        let (at, expected) = (address.load(Relaxed), width.load(Relaxed));
                        for i in 0..TRIES {
                            let held = hold_listed(&textures(), at);
                            if i == 0 {
                                holders.fetch_add(1, Relaxed);
                            }
                            let Some(title) = held else { break };
                            if resource(title.0).desc.width != expected {
                                wrong.fetch_add(1, Relaxed);
                            }
                            holds.fetch_add(1, Relaxed);
                            // The last release may be this one.
                            drop(title);
                        }
                        end.wait();
                    }
                });
            }
            for round in 0..ROUNDS {
                let expected = 16 + (round % 1_000) as u64;
                let this = title_texture(heap, expected);
                address.store(this as usize, Relaxed);
                width.store(expected, Relaxed);
                holders.store(0, Relaxed);
                start.wait();
                // Released ahead of the holders in one round, and once one,
                // two or all of them are at it in the next ones (none of
                // which misses it while the title has it: the count of holds
                // below).
                while holders.load(Relaxed) < round % (HOLDERS + 1) {
                    std::hint::spin_loop();
                }
                resource_release(this);
                end.wait();
                // Counted, not asserted: a panic here would leave the
                // others at the barrier.
                let gone = hold_listed(&textures(), this as usize).is_none() && alive(heap) == 0;
                wrong.fetch_add(u64::from(!gone), Relaxed);
            }
        });
        assert_eq!(wrong.load(Relaxed), 0, "another round's texture read, or one not gone at its round's end");
        assert!(holds.load(Relaxed) >= ROUNDS / (HOLDERS + 1) * 6, "the rounds' 0, 1, 2 and 3 holders held it");
        assert_eq!(LISTED_AT_DROP.load(Relaxed), before, "a box owned a texture still listed");
        assert_eq!(heap_release(heap), 0, "every texture was dropped, once");
    }

    /// By DXGI's numbers: 27 R8G8B8A8_TYPELESS, 28 its UNORM, 29 its sRGB,
    /// 30 its UINT, 10 R16G16B16A16_FLOAT, 42 R32_UINT, 67 R9G9B9E5, 90
    /// B8G8R8A8_TYPELESS, 87 its UNORM, 39 R32_TYPELESS, 40 D32_FLOAT, 41
    /// R32_FLOAT, 44 R24G8_TYPELESS, 45 D24_UNORM_S8_UINT, 46 its depth read
    /// by shaders.
    #[test]
    fn a_shader_view_is_allowed_by_how_the_texture_was_made() {
        let allowed = |own, casts: &[u32], view| srv_format_allowed(own, casts, false, view);
        assert!(allowed(28, &[], 28) && allowed(10, &[], 10), "its own format");
        assert!(allowed(27, &[], 28) && allowed(27, &[], 29) && allowed(90, &[], 87), "a typeless one's family");
        assert!(allowed(39, &[], 41) && allowed(44, &[], 46), "a typeless depth's readable formats");
        assert!(!allowed(28, &[], 29) && !allowed(29, &[], 28), "a typed one's family is not proven castable");
        assert!(allowed(28, &[29], 29) && allowed(42, &[67], 67), "made castable to it");
        assert!(!allowed(28, &[29], 30) && !allowed(42, &[67], 41), "castable to another");
        assert!(!allowed(27, &[], 10) && !allowed(39, &[], 67), "another family");
        assert!(!allowed(27, &[], 27) && !allowed(28, &[27], 27), "no view is typeless");
        assert!(!allowed(39, &[], 40) && !allowed(40, &[], 40) && !allowed(44, &[], 45), "no shader view is a depth one");
        assert!(!allowed(28, &[], 0));
        assert!(!srv_format_allowed(28, &[29], true, 28) && !srv_format_allowed(28, &[29], true, 29), "denied");
    }

    /// A title texture with a host copy, held: what is said of it is the host
    /// copy's, and only a castable list the title gives makes a typed one
    /// readable in another format of its family.
    #[test]
    #[ignore = "requires a hardware D3D12 adapter with enhanced barriers"]
    fn a_held_texture_describes_its_host_copy_on_hardware() {
        use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
        let _alone = alone();
        assert!(crate::host::host().is_some(), "D3D12 host with enhanced barriers");
        let heap = HeapProperties { kind: 1, cpu_pages: 0, pool: 0, creation_nodes: 1, visible_nodes: 1 };
        let deny = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE.0 as u32;
        // (Format, flags, castable list; views allowed, views not.)
        let cases: [(u32, u32, &[u32], &[u32], &[u32]); 5] = [
            (28, 1, &[], &[28], &[29, 30]),
            (28, 1, &[29], &[28, 29], &[30]),
            (27, 1, &[], &[28, 29, 30], &[27, 10]),
            (10, 1 | 4, &[], &[10], &[11]),
            (40, 2 | deny, &[], &[], &[40, 41]),
        ];
        for (format, flags, casts, yes, no) in cases {
            let desc = ResourceDesc {
                dimension: 3,
                alignment: 0,
                width: 320,
                height: 180,
                depth_or_array_size: 1,
                mip_levels: 3,
                format,
                sample_count: 1,
                sample_quality: 0,
                layout: 0,
                flags,
            };
            let mut this = std::ptr::null();
            let made = committed(&heap, 0, &desc, 0, std::ptr::null(), casts, &RESOURCE_IIDS[0], &mut this);
            assert_eq!(made, S_OK);
            let at = this as usize;
            assert!(held_texture(at).is_none(), "no host copy yet");
            let copy = host_copy(this).expect("a host copy");
            let held = held_texture(at).expect("held");
            assert!(std::sync::Arc::ptr_eq(&held.host, &copy) && held.resource == copy.texture);
            assert_eq!((held.width, held.height, held.mip_levels, held.format), (320, 180, 3, format));
            assert_eq!((held.deny_shader_resource, held.alias), (flags & deny != 0, false));
            for &view in yes {
                assert!(held.allows_srv_format(view), "{format} {casts:?} in {view}");
            }
            for &view in no {
                assert!(!held.allows_srv_format(view), "{format} {casts:?} in {view}");
            }
            assert_eq!(resource_release(this), 1, "the pass holds it past the title");
            drop(held);
            assert!(held_texture(at).is_none());
        }
    }
}
