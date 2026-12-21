//! The title's alias pool on the host: its resources' host copies share
//! memory where the title has them share physical pages.
//!
//! The title's render targets, the other textures its passes write and its
//! pass-lifetime buffers lie in one reservation, the alias pool, whose
//! address pages show few physical pages: resources whose passes do not
//! overlap are given the same pages.
//! A drive as a Series S had 1,739 MiB of addresses over 360 MiB of pages.
//! A host copy of memory of its own for each resource holds what the
//! addresses come to, not what the pages do: 1,072 MiB for the 530
//! resources used in one run, 1,645 for all 644.
//!
//! Here the pool's resources are placed in one heap, and two of them
//! overlap in it only if the title has them share a physical page. That
//! restriction is what makes the title's own records enough: the title
//! takes a resource into use by a barrier from the undefined layout, with
//! the discard flag or a clear behind it for a texture, and at that barrier
//! puts every resource that shares a page with it back to undefined
//! (`crate::barriers` passes them unchanged), which is what D3D12 asks of
//! resources that share memory. Two resources the title does not have
//! share get no such barriers between them, however far apart their passes
//! are, so they never overlap here. The title's pages cannot be followed
//! page by page: it gives a resource pages that are not next to each
//! other, and a placed resource is one range of its heap. So the layer
//! packs them itself under the restriction, which came to 387 MiB for
//! those 530 resources and 476 for the 644.
//!
//! **The members** are the title's objects at addresses in the pool
//! ([`member`], at `crate::resource` `create_at_address`; [`gone`] at their
//! end). The title places the pool and creates every object of it before
//! any is used, at start-up and again at a frame reset, where it frees the
//! reservation and takes a new one.
//!
//! **The layout** of a reservation is made at the first host copy asked
//! for in it ([`texture`], [`buffer`]): each member's size and alignment
//! from the device, the physical pages under it from `palmline_hle`
//! (`crate::regions::pool_pages`), the members packed largest first at the
//! lowest offset where everything they would overlap shares a page with
//! them, and a heap of what that comes to. A host whose heaps hold one kind
//! of resource gets a heap for targets, one for other textures and one for
//! buffers. A member made after the layout, or whose description is not
//! the one laid out, gets memory of its own as before (counted).
//!
//! A placed resource holds its heap (private data), so the heap of a layout
//! the title has replaced goes with the last resource in it. The title
//! normally releases its members before it places the pool again, but a view slot
//! keeps what it shows until something looks at the slot, and the title need
//! not write it again: so a replaced layout is kept here ([`Replaced`]) while
//! a submission has the slots that still show a resource in its heaps made
//! again from their records (`crate::host` `let_replaced_pools_go`), and
//! until nothing is placed in them. A recorded list can keep a host copy
//! long after the title released every member. Give back residency then,
//! after outstanding submissions finish, even if the heap itself lives on.
//!
//! Sharing is for a card that has no room for a host copy each
//! (`crate::cardmem::share_pool`). Where that hangs on what the members
//! come to (`crate::cardmem::share_pool_of`), it is decided for a whole
//! placement at the first host copy asked for in it, so no member of it is
//! made one way and the next another; with room, nothing else here is used.
//! Even when the pool shares, the previous frame's scene colour that water
//! samples (R11G11B10_FLOAT) gets memory of its own by default where the
//! card has room for it ([`AliasPolicy`]).
//!
//! The memory of a texture taken into use holds what the member before it
//! left: `crate::barriers` gives it zeros where the title's shaders may read
//! it unwritten.
//!
//! Lock order: [`STATE`] is taken under a texture's own lock
//! (`crate::resource` `hosted`); a buffer's copy asks for its place with no
//! lock of `crate::shadow`'s held. Under it only the reservations' lock
//! (`crate::regions`) and the card's figures' (`crate::cardmem`) are taken,
//! and `palmline_hle`'s table of pages is asked without waiting for it. A place
//! is fixed per member and nothing is reserved by asking: a copy made and
//! let go unused (another thread's was stored first) leaves nothing behind.
//! A submission takes it for its look at the replaced layouts with only its
//! own lock held, and never while it looks at or makes slots.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS, D3D12_FEATURE_DATA_D3D12_OPTIONS, D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_FLAGS, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_HEAP_TIER_2, ID3D12Heap,
    ID3D12Pageable, ID3D12Resource,
};

const PAGE: usize = 64 << 10;

/// A title object at an address of the pool.
struct Member {
    /// The object (several may be made at one address; the last is the
    /// member).
    object: usize,
    /// The end of its title memory.
    end: usize,
    /// Its host copy's description (a buffer's: its bytes on 64 KiB), and
    /// the formats a texture's host copy is made castable to
    /// (`crate::formatviews::casts_for`).
    desc: D3D12_RESOURCE_DESC,
    casts: Box<[u32]>,
}

/// Where a member's host copy lies.
struct Place {
    heap: usize,
    offset: u64,
    desc: D3D12_RESOURCE_DESC,
}

/// A reservation's layout.
struct Layout {
    range: (usize, usize),
    /// Which placement of the pool it is of
    /// (`crate::regions::pool_placements`).
    placement: u64,
    heaps: Vec<ID3D12Heap>,
    places: HashMap<usize, Place>,
}

/// Share the layout's one COM reference with retirement so that [`left`]
/// does not count the retirement itself as a placed resource.
type Heaps = Arc<[ID3D12Heap]>;

/// A layout the title replaced: it placed the pool again, or freed the
/// reservation. Nothing is placed in its heaps any more.
struct Replaced {
    placement: u64,
    /// Held here so that a resource placed in one is known by it
    /// ([`heap_of`]): no other heap has its address meanwhile.
    heaps: Heaps,
    /// The view slots that let go of a resource in them, the looks made
    /// for such slots, and when the next is due (`crate::host::now_ms`).
    slots: usize,
    looks: u64,
    due: u64,
}

/// An old title object can survive both address reuse and the last look
/// for stale slots. Its release, not the slot scan, permits eviction.
struct Waiting {
    heaps: Heaps,
    owners: HashSet<usize>,
}

/// A replaced layout's end here ([`State::ended`], [`State::looked`]).
struct Ended {
    layout: Replaced,
    /// How many resources are still placed in its heaps.
    left: usize,
}

/// The looks made for the slots of a replaced layout, the second this long
/// after the first and each later one that much longer after the one before:
/// the last is 45 seconds after the first.
const LOOKS: u64 = 10;
const LOOK_AGAIN_MS: u64 = 1000;

#[derive(Default)]
struct State {
    /// By address.
    members: BTreeMap<usize, Member>,
    /// Unlike `members`, retain every object at an address until its own
    /// release, with the placement in which it was registered.
    objects: HashMap<usize, (usize, u64)>,
    layouts: Vec<Layout>,
    replaced: Vec<Replaced>,
    waiting: Vec<Waiting>,
    /// Reservations (with their placement) whose members each have memory
    /// of their own: no heap could be made, or the card has room. Not tried
    /// again.
    refused: Vec<(usize, usize, u64)>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for State {}

impl State {
    /// The layouts of placements before `placement`, and of reservations
    /// not in `live`, are replaced. Return heaps ready for retirement.
    fn replace(&mut self, placement: u64, live: &[(usize, usize)]) -> Vec<Heaps> {
        let mut due = Vec::new();
        for l in self.layouts.extract_if(.., |l| l.placement < placement || !live.contains(&l.range)) {
            let owners: HashSet<_> = self
                .objects
                .iter()
                .filter_map(|(&object, &(address, since))| {
                    (since <= l.placement && l.places.contains_key(&address)).then_some(object)
                })
                .collect();
            let heaps: Heaps = l.heaps.into();
            if owners.is_empty() {
                due.push(heaps.clone());
            } else {
                self.waiting.push(Waiting { heaps: heaps.clone(), owners });
            }
            self.replaced.push(Replaced { placement: l.placement, heaps, slots: 0, looks: 0, due: 0 });
        }
        due
    }

    /// [`State::replace`], and the heaps of every layout it replaced: those due
    /// for retirement and those still waiting for title objects alike ([`lower`]).
    fn replace_all(&mut self, placement: u64, live: &[(usize, usize)]) -> (Vec<Heaps>, Vec<Heaps>) {
        let before = self.replaced.len();
        let due = self.replace(placement, live);
        (due, self.replaced[before..].iter().map(|r| r.heaps.clone()).collect())
    }

    fn gone(&mut self, object: usize, address: usize) -> Vec<Heaps> {
        if self.members.get(&address).is_some_and(|m| m.object == object) {
            self.members.remove(&address);
        }
        if self.objects.remove(&object).is_none() {
            return Vec::new();
        }
        self.waiting
            .extract_if(.., |w| w.owners.remove(&object) && w.owners.is_empty())
            .map(|w| w.heaps)
            .collect()
    }

    /// Takes the replaced layouts with nothing placed in their heaps
    /// (`left`: how many resources are).
    fn ended(&mut self, left: impl Fn(&Replaced) -> usize) -> Vec<Ended> {
        self.replaced
            .extract_if(.., |r| left(r) == 0)
            .map(|layout| {
                // A member need not have made a host copy. Do not retain
                // empty heaps on its behalf.
                self.waiting.retain(|w| !Arc::ptr_eq(&w.heaps, &layout.heaps));
                Ended { layout, left: 0 }
            })
            .collect()
    }

    /// The slots of replaced layouts were looked for at time `now`, and
    /// `slots` of them let go of resources in a layout's heaps (`None`: that
    /// layout was not looked for). Takes the ones with nothing placed in
    /// their heaps now, and those looked for [`LOOKS`] times.
    fn looked(
        &mut self,
        now: u64,
        slots: impl Fn(&Replaced) -> Option<usize>,
        left: impl Fn(&Replaced) -> usize,
    ) -> Vec<Ended> {
        for r in &mut self.replaced {
            if let Some(slots) = slots(r) {
                r.slots += slots;
                r.looks += 1;
                r.due = now + LOOK_AGAIN_MS * r.looks;
            }
        }
        let mut ended = self.ended(&left);
        ended.extend(self.replaced.extract_if(.., |r| r.looks >= LOOKS).map(|layout| Ended { left: left(&layout), layout }));
        ended
    }

    /// Tells [`replaced_due`] what there is to look at.
    fn publish(&self) {
        OLDEST.store(self.layouts.iter().map(|l| l.placement).min().unwrap_or(u64::MAX), Relaxed);
        DUE.store(self.replaced.iter().map(|r| r.due).min().unwrap_or(u64::MAX), Relaxed);
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The earliest placement a layout stands for, and when the next look for
/// the slots of a replaced one is due (`u64::MAX`: none): what
/// [`replaced_due`] goes by without the lock.
static OLDEST: AtomicU64 = AtomicU64::new(u64::MAX);
static DUE: AtomicU64 = AtomicU64::new(u64::MAX);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// Since the start.
const LAID_OUT: usize = 0;
const PLACED_TEXTURES: usize = 1;
const PLACED_BUFFERS: usize = 2;
/// A host copy asked for at a pool address that the layout does not have
/// (made after it), and one whose description is not the one laid out.
const LATE: usize = 3;
const UNLIKE: usize = 4;
/// The pages could not be asked without waiting; a heap was refused; a
/// placement was refused (the caller then makes the copy on its own).
const BUSY: usize = 5;
const NO_HEAP: usize = 6;
const REFUSED: usize = 7;
const EVICTED: usize = 8;
const NOT_EVICTED: usize = 9;
/// Heaps of replaced layouts put at the lowest residency priority ([`lower`]).
const LOWERED: usize = 10;
const COUNTS: usize = 11;
static COUNT: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// Of the layout made last: members, the bytes of a host copy each, the
/// heaps' bytes.
static LAST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The title made `object`, of host description `desc`, at `[address,
/// end)` (a buffer's: its bytes on 64 KiB): a member, if the address is in
/// the pool.
/// `casts`: the formats a texture's host copy is made castable to.
pub(crate) fn member(object: usize, address: usize, end: usize, desc: D3D12_RESOURCE_DESC, casts: Box<[u32]>) {
    if crate::regions::pool_range_of(address).is_none() {
        return;
    }
    let mut g = state();
    let s = g.get_or_insert_with(State::default);
    s.objects.insert(object, (address, crate::regions::pool_placements()));
    s.members.insert(address, Member { object, end, desc, casts });
}

/// `object` at `address` ended.
pub(crate) fn gone(object: usize, address: usize) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    let due = s.gone(object, address);
    drop(g);
    retire(due);
}

/// Where the host copy of the texture at `address`, of host description
/// `desc`, is placed: the heap, the offset and the pool's placement it is
/// of (`crate::regions::pool_placements`). `None`: it is made with memory
/// of its own.
pub(crate) fn texture(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64, u64)> {
    let found = place(address, desc);
    if found.is_some() {
        COUNT[PLACED_TEXTURES].fetch_add(1, Relaxed);
    }
    found
}

/// As [`texture`], for the host copy of the buffer at `address` of `size`
/// bytes (on 64 KiB).
pub(crate) fn buffer(address: usize, size: u64) -> Option<(ID3D12Heap, u64, u64)> {
    let found = place(address, &buffer_desc(size));
    if found.is_some() {
        COUNT[PLACED_BUFFERS].fetch_add(1, Relaxed);
    }
    found
}

/// `PALMLINE_ALIAS_INIT` (on; `0` turns it off): each texture placed in
/// the pool's heap is initialised (a barrier from the undefined layout to
/// the one it was made in, with the discard flag) on the graphics queue
/// ahead of the first submission after it was made ([`to_init`],
/// `crate::host` `pool_init_send`). D3D12 asks it of a placed texture
/// before its first use (`CreatePlacedResource`: a target or depth texture
/// is cleared, discarded or copied into whole first); a committed one
/// comes ready. The title, whose pool memory on the console needs nothing
/// of the sort, takes a target into use at its first frame with no
/// discard. Measured in Clancy's fork on an 8 GB budget (RX 7800 XT): with
/// the pool shared, the card was lost at the world's first frames in 12 of
/// 62 runs without this and in 0 of 25 with it, the frame times alike.
pub(crate) fn init_on() -> bool {
    const NAME: &str = "PALMLINE_ALIAS_INIT";
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = std::env::var_os(NAME).is_none() || palmline_core::switch::on(NAME);
        if !on {
            tracing::info!("alias pool: members placed in its heap are not initialised ahead of their first use ({NAME}=0)");
        }
        on
    });
    *ON
}

/// Textures placed in the pool's heap and not initialised yet, with the
/// host layout each was made in ([`init_on`]).
static TO_INIT: std::sync::Mutex<Vec<(ID3D12Resource, u32)>> = std::sync::Mutex::new(Vec::new());

/// Texture `texture`, just placed in the pool's heap in host layout
/// `layout`, is initialised ahead of the next submission ([`init_on`]).
pub(crate) fn to_init(texture: &ID3D12Resource, layout: u32) {
    TO_INIT.lock().unwrap_or_else(|e| e.into_inner()).push((texture.clone(), layout));
}

/// The textures [`to_init`] gave since the last call.
pub(crate) fn take_to_init() -> Vec<(ID3D12Resource, u32)> {
    let mut all = TO_INIT.lock().unwrap_or_else(|e| e.into_inner());
    if all.is_empty() {
        return Vec::new();
    }
    std::mem::take(&mut *all)
}

/// A placement the host refused: the caller made the copy on its own.
pub(crate) fn refused() {
    COUNT[REFUSED].fetch_add(1, Relaxed);
}

/// The key under which a resource placed in the pool's heap keeps the
/// pool's placement it is of ([`hold`], [`placement_of`]).
// {9A1C3F75-7D2E-4F68-A444-62E1D8B5F3CA}
const PLACEMENT_KEY: windows::core::GUID = windows::core::GUID::from_u128(0x9a1c3f75_7d2e_4f68_a444_62e1d8b5f3ca);

/// The pool's placement a resource placed in its heap is of, if it is one
/// ([`hold`] with a placement).
pub(crate) fn placement_of(resource: &ID3D12Resource) -> Option<u64> {
    let mut placement = 0u64;
    let mut size = 8u32;
    // SAFETY: GetPrivateData writes at most `size` bytes into the live value.
    unsafe { resource.GetPrivateData(&PLACEMENT_KEY, &mut size, Some((&raw mut placement).cast())) }
        .ok()
        .filter(|()| size == 8)
        .map(|()| placement)
}

/// The private data under which a placed resource holds its heap ([`hold`]).
// {8E0B2F64-6C1D-4E57-9A33-51D0C7A4E2B9}
const KEY: windows::core::GUID = windows::core::GUID::from_u128(0x8e0b2f64_6c1d_4e57_9a33_51d0c7a4e2b9);

/// The size of what [`hold`] keeps under [`KEY`]: one interface pointer.
const HEAP_PTR_SIZE: u32 = size_of::<*mut std::ffi::c_void>() as u32;

/// Whether host resource `resource` was placed in a pool's heap ([`hold`]):
/// its memory is other members' too, so what it held before the title took
/// it into use again is not what it was left with.
pub(crate) fn pooled(resource: &ID3D12Resource) -> bool {
    pooled_with(
        |size, data| {
            // SAFETY: a plain query on a live object; `data` is `None` for a
            // size-only query or a place of the `*size` bytes given.
            unsafe { resource.GetPrivateData(&KEY, size, data) }
        },
        release_heap,
    )
}

/// The address of the heap `resource` was made to hold ([`hold`]), if any:
/// to compare with heaps held meanwhile ([`replaced_due`]).
pub(crate) fn heap_of(resource: &ID3D12Resource) -> Option<usize> {
    heap_of_with(
        |size, data| {
            // SAFETY: a plain query on a live object, into a place of the size
            // given for the one pointer `hold` keeps there.
            unsafe { resource.GetPrivateData(&KEY, size, data) }
        },
        release_heap,
    )
}

/// Ends the reference the host took for the caller with the heap pointer
/// it gave ([`heap_of_with`] calls it only for a pointer of the full size).
fn release_heap(raw: *mut std::ffi::c_void) {
    // SAFETY: a non-null interface pointer `GetPrivateData` gave with a
    // reference taken for the caller; it ends here.
    drop(unsafe { <ID3D12Heap as windows::core::Interface>::from_raw(raw) });
}

/// [`pooled`] with the query passed in: a size-only query first; where the
/// runtime refuses that (E_INVALIDARG for a null place) or says
/// DXGI_ERROR_MORE_DATA without the size, the query into a place of a
/// pointer's size decides ([`heap_of_with`]).
fn pooled_with(
    mut query: impl FnMut(&mut u32, Option<*mut std::ffi::c_void>) -> windows::core::Result<()>,
    release: impl FnOnce(*mut std::ffi::c_void),
) -> bool {
    let mut size = 0u32;
    let asked = query(&mut size, None);
    match size_probe(&asked, size) {
        SizeProbe::Found => true,
        SizeProbe::Missing => false,
        SizeProbe::RetryBuffered => heap_of_with(query, release).is_some(),
    }
}

/// [`heap_of`] with the query passed in: a heap only for a pointer of the
/// full size that is not null (a shorter or longer answer is none, and
/// nothing is released for it).
fn heap_of_with(
    mut query: impl FnMut(&mut u32, Option<*mut std::ffi::c_void>) -> windows::core::Result<()>,
    release: impl FnOnce(*mut std::ffi::c_void),
) -> Option<usize> {
    let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut size = HEAP_PTR_SIZE;
    query(&mut size, Some((&raw mut raw).cast())).ok()?;
    if size != HEAP_PTR_SIZE || raw.is_null() {
        return None;
    }
    release(raw);
    Some(raw as usize)
}

/// The heaps, by address, of the layouts the title has replaced whose slots
/// are to be looked for at time `now` ([`Replaced`]); `None`, at the cost of
/// three loads, while there are none. They stay until [`replaced_looked`]:
/// both are called under the submission lock alone.
pub(crate) fn replaced_due(now: u64) -> Option<Vec<usize>> {
    // A placement of the pool is seen here before anything is placed in it:
    // the old heaps can go before the new ones are made.
    let placement = crate::regions::pool_placements();
    if OLDEST.load(Relaxed) >= placement && DUE.load(Relaxed) > now {
        return None;
    }
    let (due, ended, heaps, replaced) = {
        let mut g = state();
        let s = g.as_mut()?;
        let (due, replaced) = s.replace_all(placement, &crate::regions::pool_ranges());
        let ended = s.ended(left);
        s.publish();
        let heaps = s.replaced.iter().filter(|r| r.due <= now).flat_map(|r| r.heaps.iter().map(raw)).collect::<Vec<_>>();
        (due, ended, heaps, replaced)
    };
    lower(&replaced);
    retire(due);
    ended.into_iter().for_each(Ended::say);
    (!heaps.is_empty()).then_some(heaps)
}

/// The slots that showed resources in `heaps` ([`replaced_due`]'s at `now`)
/// were looked for, and as many as `slots` has for each let go of them. A
/// layout's heaps are let go here with the last resource in them, or after
/// [`LOOKS`] looks: what is placed in them then holds them, as before.
pub(crate) fn replaced_looked(now: u64, heaps: &[usize], slots: &[usize]) {
    let of = |r: &Replaced| {
        let theirs = |heap: usize| r.heaps.iter().any(|own| raw(own) == heap);
        heaps.iter().zip(slots).filter(|&(&heap, _)| theirs(heap)).map(|(_, &n)| n).reduce(|a, b| a + b)
    };
    let ended = {
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        let ended = s.looked(now, of, left);
        s.publish();
        ended
    };
    ended.into_iter().for_each(Ended::say);
}

fn raw(heap: &ID3D12Heap) -> usize {
    windows::core::Interface::as_raw(heap) as usize
}

/// The heaps of layouts the title has just replaced go to the lowest residency
/// priority (`crate::residency::Priority::Lowest`). The title has let go of the
/// layout, but its heaps stay alive here while a submission may still use them,
/// view slots still show what lies in them, or title objects of them are not
/// released yet ([`Replaced`], [`Waiting`]), and they were at the render targets'
/// priority. A settings change in the title (its upscaler, its reflections'
/// quality) replaces a layout of about 1.4 GB at once: on a card of 8 GB, with
/// both at that priority, the system moved the textures in use off the card
/// instead, about 28 -> 13 fps until the old heaps went. A priority is a hint
/// only: what the card still reads is brought back first, nothing is lost.
/// Under `crate::residency`'s own switch and gate; `PALMLINE_ALIAS_RETIRED_LOW=0`
/// leaves them where they were.
fn lower(replaced: &[Heaps]) {
    if replaced.iter().all(|heaps| heaps.is_empty()) || !crate::residency::enabled() || !retired_low() {
        return;
    }
    let Some(host) = crate::host::host_if_initialized() else { return };
    for heap in replaced.iter().flat_map(|heaps| heaps.iter()) {
        crate::residency::set_heap(&host.device, heap, crate::residency::Priority::Lowest);
        COUNT[LOWERED].fetch_add(1, Relaxed);
    }
}

/// Whether [`lower`] is on (`PALMLINE_ALIAS_RETIRED_LOW`: on unless `0`, `off`,
/// `false` or `no`).
fn retired_low() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = alias_pool_setting(std::env::var("PALMLINE_ALIAS_RETIRED_LOW").ok().as_deref());
        tracing::info!(
            on,
            tiers_on = crate::residency::enabled(),
            "alias pool: replaced layouts' heaps at the lowest residency priority (PALMLINE_ALIAS_RETIRED_LOW, under \
             PALMLINE_RESIDENCY_PRIORITY)"
        );
        on
    })
}

fn retire(due: Vec<Heaps>) {
    for heaps in due {
        crate::host::retire(Evicted(heaps));
    }
}

/// Dropped after the last submission that could use these heaps. An idle
/// retire can drop inline under a texture lock, and synchronous completion
/// under the submission lock. Only the worker makes the driver call.
struct Evicted(Heaps);

impl Drop for Evicted {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        static WORKER: OnceLock<Option<Mutex<std::sync::mpsc::Sender<Heaps>>>> = OnceLock::new();
        let worker = WORKER.get_or_init(|| {
            let (send, receive) = std::sync::mpsc::channel::<Heaps>();
            std::thread::Builder::new()
                .name("palmline-pool-evict".into())
                .spawn(move || {
                    for heaps in receive {
                        let Some(host) = crate::host::host_if_initialized() else { continue };
                        let at: Vec<usize> = heaps.iter().map(raw).collect();
                        if held_resident(&at, crate::descriptor::host::slot_guard(), crate::descriptor::keeps_placed_in) {
                            continue;
                        }
                        if evict(&heaps, |heaps| {
                            let pageables: Vec<_> = heaps.iter().cloned().map(|h| Some(ID3D12Pageable::from(h))).collect();
                            // SAFETY: the host created these heaps, held through the call.
                            // The layout is retired, its title objects are gone and
                            // host::retire has waited out all outstanding submissions.
                            unsafe { host.device.Evict(&pageables) }
                        }) {
                            COUNT[EVICTED].fetch_add(1, Relaxed);
                        }
                    }
                })
                .ok()
                .map(|_| Mutex::new(send))
        });
        let sent = worker
            .as_ref()
            .is_some_and(|q| q.lock().unwrap_or_else(|e| e.into_inner()).send(self.0.clone()).is_ok());
        if !sent {
            COUNT[NOT_EVICTED].fetch_add(1, Relaxed);
        }
    }
}

/// Whether the heaps at addresses `heaps` stay resident (with the slot
/// guard on, `guard`): a view slot still holds a resource placed in them
/// (`shown`). Such a slot is one the title has not written again since it
/// replaced the layout, and a shader may still pick it by an index it
/// computes: evicted, its resource's memory is gone from the card, a page
/// fault that removes the device. The heaps then go with their last
/// resource, as without an eviction. Counted as not evicted, said once.
fn held_resident(heaps: &[usize], guard: bool, shown: impl FnOnce(&[usize]) -> bool) -> bool {
    if !guard || heaps.is_empty() || !shown(heaps) {
        return false;
    }
    COUNT[NOT_EVICTED].fetch_add(1, Relaxed);
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::info!(
            "alias pool: a replaced layout's heaps stay on the card, a view slot still shows what lies in them (slot \
             guard, PALMLINE_SLOT_GUARD; said once)"
        )
    });
    true
}

fn evict<T>(heaps: &[T], driver: impl FnOnce(&[T]) -> windows::core::Result<()>) -> bool {
    if heaps.is_empty() {
        return false;
    }
    if let Err(e) = driver(heaps) {
        COUNT[NOT_EVICTED].fetch_add(1, Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!(error = %e, "alias pool: Evict failed, leaving the heaps to their last resource (said once)"));
        return false;
    }
    true
}

/// How many resources are placed in the heaps of `layout`: each holds its
/// heap once ([`hold`]), beside the reference the layout has. (A heap
/// [`place`] gave for a resource not made yet counts as one too.)
fn left(layout: &Replaced) -> usize {
    layout.heaps.iter().map(|heap| crate::host::references(heap).saturating_sub(1) as usize).sum()
}

impl Ended {
    /// Lets the layout's heaps go and says so: the line that tells whether
    /// view slots were what kept them.
    fn say(self) {
        let Replaced { placement, heaps, slots, looks, .. } = self.layout;
        // SAFETY: plain queries of live heaps.
        let bytes: u64 = heaps.iter().map(|heap| unsafe { heap.GetDesc() }.SizeInBytes).sum();
        drop(heaps);
        tracing::info!(
            "alias pool: the title replaced its placement {placement}, {} MB shared: {slots} view slots let go of what they \
             showed there in {looks} look(s), {} resources are still placed in it: {}",
            bytes >> 20,
            self.left,
            if self.left == 0 { "no resources left" } else { "still held, not looked at again" },
        );
    }
}

/// What a size-only query of private data ([`pooled`]) says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SizeProbe {
    /// A pointer's worth is held: answered with S_OK or DXGI_ERROR_MORE_DATA
    /// (the contract of a buffer too small) and that size, whichever of the
    /// two a runtime gives.
    Found,
    /// None held (DXGI_ERROR_NOT_FOUND, no size or another size, another
    /// error).
    Missing,
    /// The runtime refused the size-only query (E_INVALIDARG for a null
    /// place) or said DXGI_ERROR_MORE_DATA without the size: asked again into
    /// a place of a pointer's size ([`heap_of_with`]).
    RetryBuffered,
}

fn size_probe(asked: &windows::core::Result<()>, size: u32) -> SizeProbe {
    use windows::Win32::Foundation::E_INVALIDARG;
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_MORE_DATA;
    match asked {
        Ok(()) if size == HEAP_PTR_SIZE => SizeProbe::Found,
        Ok(()) => SizeProbe::Missing,
        Err(e) if e.code() == DXGI_ERROR_MORE_DATA => match size {
            HEAP_PTR_SIZE => SizeProbe::Found,
            0 => SizeProbe::RetryBuffered,
            _ => SizeProbe::Missing,
        },
        Err(e) if e.code() == E_INVALIDARG => SizeProbe::RetryBuffered,
        Err(_) => SizeProbe::Missing,
    }
}

#[cfg(test)]
mod held_tests {
    use super::{HEAP_PTR_SIZE, SizeProbe, heap_of_with, pooled_with, size_probe};
    use std::ffi::c_void;
    use windows::Win32::Foundation::E_INVALIDARG;
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_MORE_DATA, DXGI_ERROR_NOT_FOUND};

    fn held(asked: &windows::core::Result<()>, size: u32) -> bool {
        size_probe(asked, size) == SizeProbe::Found
    }

    /// A size query that found data says so by either answer, with a
    /// pointer's size; none found (DXGI_ERROR_NOT_FOUND, no size, another
    /// size) is not held.
    #[test]
    fn found_by_either_answer_with_a_pointers_size() {
        assert!(held(&Ok(()), HEAP_PTR_SIZE));
        assert!(held(&Err(DXGI_ERROR_MORE_DATA.into()), HEAP_PTR_SIZE));
        assert!(!held(&Ok(()), 0));
        assert!(!held(&Ok(()), 4));
        assert!(!held(&Err(DXGI_ERROR_MORE_DATA.into()), 0));
        assert!(!held(&Err(DXGI_ERROR_MORE_DATA.into()), 16));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), 0));
        assert!(!held(&Err(DXGI_ERROR_NOT_FOUND.into()), HEAP_PTR_SIZE));
        assert!(!held(&Err(E_INVALIDARG.into()), 0));
    }

    /// A query that writes `ptr` into the place it is given with a
    /// pointer's size, and answers `refused` to a size-only one.
    fn buffered(ptr: *mut c_void, refused: windows::core::Error) -> impl FnMut(&mut u32, Option<*mut c_void>) -> windows::core::Result<()> {
        move |size, data| match data {
            None => {
                *size = 0;
                Err(refused.clone())
            }
            Some(place) => {
                assert!(*size >= HEAP_PTR_SIZE);
                *size = HEAP_PTR_SIZE;
                // SAFETY: the caller gives a place of a pointer's size.
                unsafe { place.cast::<*mut c_void>().write(ptr) };
                Ok(())
            }
        }
    }

    /// A runtime that refuses the size-only query, or says MORE_DATA without
    /// the size, is asked again into a pointer's place, which decides.
    #[test]
    fn a_refused_size_query_is_asked_again_into_a_place() {
        let heap = std::ptr::without_provenance_mut::<c_void>(0x1234_5678);
        for refused in [E_INVALIDARG, DXGI_ERROR_MORE_DATA] {
            let mut released = Vec::new();
            assert!(pooled_with(buffered(heap, refused.into()), |raw| released.push(raw)));
            assert_eq!(released, [heap], "the reference the query took ends once");
            // Asked again and none held there: not pooled.
            let mut calls = 0;
            let none = pooled_with(
                |_, data| {
                    calls += 1;
                    Err(if data.is_none() { refused.into() } else { DXGI_ERROR_NOT_FOUND.into() })
                },
                |_| unreachable!(),
            );
            assert!(!none);
            assert_eq!(calls, 2);
        }
    }

    /// A direct answer of the size-only query is not asked again.
    #[test]
    fn a_direct_answer_is_not_asked_again() {
        for (answer, size, pooled) in [
            (Ok(()), HEAP_PTR_SIZE, true),
            (Err(DXGI_ERROR_MORE_DATA.into()), HEAP_PTR_SIZE, true),
            (Err(DXGI_ERROR_NOT_FOUND.into()), 0, false),
            (Ok(()), 0, false),
            (Err(DXGI_ERROR_MORE_DATA.into()), HEAP_PTR_SIZE * 2, false),
        ] {
            let mut calls = 0;
            let got = pooled_with(
                |out, data| {
                    calls += 1;
                    assert!(data.is_none(), "asked again");
                    *out = size;
                    answer.clone()
                },
                |_| unreachable!(),
            );
            assert_eq!((got, calls), (pooled, 1));
        }
    }

    /// Only a pointer of the full size that is not null is a heap, and only
    /// its reference is ended.
    #[test]
    fn only_a_full_pointer_is_a_heap() {
        let heap = std::ptr::without_provenance_mut::<c_void>(0x10_0000_1000);
        let mut released = Vec::new();
        assert_eq!(heap_of_with(buffered(heap, E_INVALIDARG.into()), |raw| released.push(raw)), Some(heap as usize));
        assert_eq!(released, [heap]);
        for size in [0, HEAP_PTR_SIZE / 2, HEAP_PTR_SIZE * 2] {
            let got = heap_of_with(
                |out, data| {
                    *out = size;
                    // SAFETY: the caller gives a place of a pointer's size.
                    unsafe { data.unwrap().cast::<*mut c_void>().write(heap) };
                    Ok(())
                },
                |_| unreachable!(),
            );
            assert_eq!(got, None, "size {size}");
        }
        let null = heap_of_with(
            |out, _| {
                *out = HEAP_PTR_SIZE;
                Ok(())
            },
            |_| unreachable!(),
        );
        assert_eq!(null, None);
    }
}

#[cfg(test)]
mod replaced_tests {
    use super::*;

    const POOL: (usize, usize) = (0x1000_0000, 0x2000_0000);
    const ELSEWHERE: (usize, usize) = (0x5000_0000, 0x6000_0000);

    /// A state with a layout per (range, placement); no heaps.
    fn laid_out(layouts: &[((usize, usize), u64)]) -> State {
        let layout = |&(range, placement): &_| Layout { range, placement, heaps: Vec::new(), places: HashMap::new() };
        State { layouts: layouts.iter().map(layout).collect(), ..Default::default() }
    }

    fn placements(s: &State) -> (Vec<u64>, Vec<u64>) {
        (s.layouts.iter().map(|l| l.placement).collect(), s.replaced.iter().map(|r| r.placement).collect())
    }

    fn with_owner() -> State {
        let mut s = laid_out(&[(POOL, 1)]);
        s.layouts[0].places.insert(POOL.0, Place { heap: 0, offset: 0, desc: buffer_desc(1) });
        s.objects.insert(10, (POOL.0, 1));
        s
    }

    #[test]
    fn only_freed_and_older_layouts_are_scheduled_once() {
        let mut s = laid_out(&[(POOL, 1), (ELSEWHERE, 2), (POOL, 2), (POOL, 3)]);
        let due = s.replace(2, &[POOL]);
        assert_eq!(placements(&s), (vec![2, 3], vec![1, 2]));
        assert_eq!(due.len(), 2);
        assert!(Arc::ptr_eq(&due[0], &s.replaced[0].heaps));
        assert!(Arc::ptr_eq(&due[1], &s.replaced[1].heaps));
        assert!(s.replace(2, &[POOL]).is_empty());
    }

    #[test]
    fn a_live_object_keeps_its_old_heap_resident_across_address_reuse() {
        let mut s = with_owner();
        s.layouts.extend(laid_out(&[(POOL, 2)]).layouts);
        s.objects.insert(11, (POOL.0, 1));
        s.objects.insert(12, (POOL.0, 2));
        assert!(s.replace(2, &[POOL]).is_empty());
        assert!(s.gone(10, POOL.0).is_empty());
        let due = s.gone(11, POOL.0);
        assert_eq!(due.len(), 1);
        assert!(Arc::ptr_eq(&due[0], &s.replaced[0].heaps));
        assert!(s.gone(12, POOL.0).is_empty());
        assert_eq!(placements(&s), (vec![2], vec![1]));
    }

    #[test]
    fn a_member_without_a_host_copy_does_not_pin_unused_heaps() {
        let mut s = with_owner();
        assert!(s.replace(2, &[POOL]).is_empty());
        assert_eq!(s.waiting.len(), 1);
        assert_eq!(s.ended(|_| 0).len(), 1);
        assert!(s.waiting.is_empty());
        assert!(s.gone(10, POOL.0).is_empty());
    }

    #[test]
    fn eviction_still_follows_the_last_release_after_slot_checks_stop() {
        let mut s = with_owner();
        assert!(s.replace(2, &[POOL]).is_empty());
        for _ in 0..LOOKS {
            let now = s.replaced[0].due;
            s.looked(now, |_| Some(0), |_| 1);
        }
        assert!(s.replaced.is_empty());
        assert_eq!(s.gone(10, POOL.0).len(), 1);
    }

    #[test]
    fn eviction_skips_empty_batches_and_tolerates_driver_failure() {
        use windows::Win32::Foundation::E_NOTIMPL;
        let mut calls = Vec::new();
        let mut driver = |heaps: &[u32]| {
            calls.push(heaps.to_vec());
            if heaps == [1, 2] { Err(E_NOTIMPL.into()) } else { Ok(()) }
        };
        assert!(!evict(&[], &mut driver));
        assert!(!evict(&[1, 2], &mut driver));
        assert!(evict(&[3], &mut driver));
        assert_eq!(calls, [vec![1, 2], vec![3]]);
    }

    /// With the slot guard on, heaps a view slot still shows something of
    /// stay resident; with it off, or with no slot showing anything placed
    /// there, they are evicted as before (and the slots are not asked).
    #[test]
    fn heaps_a_slot_still_shows_stay_resident() {
        let before = COUNT[NOT_EVICTED].load(Relaxed);
        assert!(held_resident(&[7, 8], true, |heaps| heaps == [7, 8]));
        assert!(COUNT[NOT_EVICTED].load(Relaxed) > before);
        assert!(!held_resident(&[7, 8], true, |_| false));
        assert!(!held_resident(&[7, 8], false, |_| panic!("the slots are not asked with the guard off")));
        assert!(!held_resident(&[], true, |_| panic!("no heaps, nothing to ask")));
    }

    /// The same range placed again replaces the layout it had; a thread
    /// that comes late with the placement before does not replace the new one.
    #[test]
    fn a_placement_of_the_same_range_replaces_the_layout_before_it() {
        let mut s = laid_out(&[(POOL, 1)]);
        s.replace(1, &[POOL]);
        assert_eq!(placements(&s), (vec![1], vec![]));
        s.replace(2, &[POOL]);
        assert_eq!(placements(&s), (vec![], vec![1]));

        let mut s = laid_out(&[(POOL, 2)]);
        s.replace(1, &[POOL]);
        assert_eq!(placements(&s), (vec![2], vec![]));
        // A reservation the title freed.
        s.replace(2, &[ELSEWHERE]);
        assert_eq!(placements(&s), (vec![], vec![2]));
    }

    /// A replaced layout stays until nothing is placed in its heaps,
    /// whatever becomes of another.
    #[test]
    fn a_replaced_layout_stays_until_nothing_is_placed_in_it() {
        let mut s = laid_out(&[(POOL, 1), (POOL, 2)]);
        s.replace(3, &[POOL]);
        let held = |r: &Replaced| if r.placement == 1 { 3 } else { 0 };
        let ended = s.ended(held);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.left)).collect::<Vec<_>>(), [(2, 0)]);
        assert_eq!(placements(&s).1, [1]);

        // Its slots let go of two resources; the third is still there.
        assert!(s.looked(500, |_| Some(2), |_| 1).is_empty());
        assert_eq!((s.replaced[0].slots, s.replaced[0].looks, s.replaced[0].due), (2, 1, 500 + LOOK_AGAIN_MS));
        let ended = s.looked(1500, |_| Some(1), |_| 0);
        assert_eq!(ended.iter().map(|e| (e.left, e.layout.slots, e.layout.looks)).collect::<Vec<_>>(), [(0, 3, 2)]);
        assert_eq!(placements(&s).1, []);
    }

    /// What goes on holding a heap is looked for a number of times, ever
    /// further apart, and the layout is then let go with it; a look for
    /// another layout's slots does not count.
    #[test]
    fn looks_for_a_layout_still_in_use_end() {
        let mut s = laid_out(&[(POOL, 1), (POOL, 2)]);
        s.replace(3, &[POOL]);
        let of_first = |r: &Replaced| (r.placement == 1).then_some(0);
        let mut now = 0;
        for look in 1..LOOKS {
            assert!(s.looked(now, of_first, |_| 1).is_empty(), "look {look}");
            assert_eq!(s.replaced[0].due, now + look * LOOK_AGAIN_MS);
            now = s.replaced[0].due;
        }
        assert_eq!(now, 45_000);
        let ended = s.looked(now, of_first, |_| 1);
        assert_eq!(ended.iter().map(|e| (e.layout.placement, e.layout.looks, e.left)).collect::<Vec<_>>(), [(1, LOOKS, 1)]);
        assert_eq!(placements(&s).1, [2]);
        assert_eq!((s.replaced[0].looks, s.replaced[0].due), (0, 0));
    }

    /// Every layout a replacement replaces has its heaps lowered, the one still
    /// waiting for a title object as well as the one due, and each only once.
    #[test]
    fn every_replaced_layout_is_lowered_once() {
        let mut s = with_owner();
        s.layouts.extend(laid_out(&[(ELSEWHERE, 1), (POOL, 2)]).layouts);
        let (due, replaced) = s.replace_all(2, &[POOL]);
        assert_eq!(placements(&s), (vec![2], vec![1, 1]));
        assert_eq!((due.len(), replaced.len()), (1, 2));
        assert!(replaced.iter().zip(&s.replaced).all(|(r, own)| Arc::ptr_eq(r, &own.heaps)));
        assert!(due.iter().all(|d| replaced.iter().any(|r| Arc::ptr_eq(d, r))));
        assert_eq!(s.waiting.len(), 1);
        let (due, replaced) = s.replace_all(2, &[POOL]);
        assert!(due.is_empty() && replaced.is_empty());
        // Layouts without heaps ask nothing of the device, and count none.
        let before = COUNT[LOWERED].load(Relaxed);
        lower(&[]);
        lower(&[Arc::from(Vec::new())]);
        assert_eq!(COUNT[LOWERED].load(Relaxed), before);
    }
}

/// `resource`, placed in `heap`, holds it until the host destroys it, and
/// keeps `placement`, the pool's placement the heap is of (none for a heap
/// that is not the pool's). `false` where it cannot be made to (said once):
/// the caller lets the resource go and makes the copy on its own.
pub(crate) fn hold(resource: &ID3D12Resource, heap: &ID3D12Heap, placement: Option<u64>) -> bool {
    // SAFETY: a plain call on a live object; the host takes a reference of
    // its own to the heap and releases it when it destroys the resource.
    match unsafe { resource.SetPrivateDataInterface(&KEY, heap) } {
        Ok(()) => {
            if let Some(placement) = placement {
                // SAFETY: eight bytes of a live value, copied by the call.
                let _ = unsafe { resource.SetPrivateData(&PLACEMENT_KEY, 8, Some((&raw const placement).cast())) };
            }
            true
        }
        Err(e) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)"));
            false
        }
    }
}

/// The description of a host buffer of `size` bytes, as
/// `Host::uav_buffer_from` makes it.
pub(crate) fn buffer_desc(size: u64) -> D3D12_RESOURCE_DESC {
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    }
}

fn same(a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC) -> bool {
    (a.Dimension, a.Width, a.Height, a.DepthOrArraySize, a.MipLevels, a.Format, a.SampleDesc.Count, a.SampleDesc.Quality, a.Flags)
        == (b.Dimension, b.Width, b.Height, b.DepthOrArraySize, b.MipLevels, b.Format, b.SampleDesc.Count, b.SampleDesc.Quality, b.Flags)
}

fn place(address: usize, desc: &D3D12_RESOURCE_DESC) -> Option<(ID3D12Heap, u64, u64)> {
    let range = crate::regions::pool_range_of(address)?;
    if !crate::cardmem::share_pool() && !crate::cardmem::may_share_by_need() {
        return None;
    }
    let placement = crate::regions::pool_placements();
    let mut g = state();
    let s = g.as_mut()?;
    let mut due = Vec::new();
    let placed = place_in(s, address, desc, range, placement, &mut due);
    drop(g);
    retire(due);
    placed
}

fn place_in(
    s: &mut State,
    address: usize,
    desc: &D3D12_RESOURCE_DESC,
    range: (usize, usize),
    placement: u64,
    due: &mut Vec<Heaps>,
) -> Option<(ID3D12Heap, u64, u64)> {
    if !s.layouts.iter().any(|l| l.range == range && l.placement == placement) {
        // The layouts of placements before this one, and of reservations the
        // title freed, are replaced: a submission has their heaps let go.
        let live = crate::regions::pool_ranges();
        *due = s.replace(placement, &live);
        s.publish();
        s.refused.retain(|r| r.2 == placement && live.contains(&(r.0, r.1)));
        if s.refused.contains(&(range.0, range.1, placement)) {
            return None;
        }
        match lay_out(&s.members, range, placement) {
            Ok(layout) => {
                s.layouts.push(layout);
                s.publish();
            }
            Err(Why::Busy) => {
                COUNT[BUSY].fetch_add(1, Relaxed);
                return None;
            }
            Err(why @ (Why::NoHeap | Why::Room)) => {
                COUNT[NO_HEAP].fetch_add(u64::from(matches!(why, Why::NoHeap)), Relaxed);
                s.refused.push((range.0, range.1, placement));
                return None;
            }
        }
    }
    let layout = s.layouts.iter().find(|l| l.range == range && l.placement == placement)?;
    let Some(place) = layout.places.get(&address) else {
        COUNT[LATE].fetch_add(1, Relaxed);
        return None;
    };
    if !same(&place.desc, desc) {
        COUNT[UNLIKE].fetch_add(1, Relaxed);
        return None;
    }
    Some((layout.heaps[place.heap].clone(), place.offset, layout.placement))
}

enum Why {
    Busy,
    NoHeap,
    /// The card has room for a host copy each.
    Room,
}

/// Which heap a resource of `desc` goes in on a host whose heaps hold one
/// kind: targets, other textures, buffers.
fn kind(desc: &D3D12_RESOURCE_DESC) -> usize {
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        2
    } else if (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)).0 != 0 {
        0
    } else {
        1
    }
}

/// Which members keep memory of their own even where the title has them
/// share a page. Even a whole-page overlap can destroy the previous frame's
/// R11G11B10_FLOAT scene colour that water samples (blue and cyan
/// artefacts), so that format is kept apart by default, without turning
/// sharing off for the rest. The other two limits can only restrict sharing
/// further.
///
/// `PALMLINE_ALIAS_OWN`: the DXGI format numbers kept apart (default `26`;
/// empty turns just this rule off), `PALMLINE_ALIAS_WHOLE`: formats that
/// share only where they overlap on every page, `PALMLINE_ALIAS_SHARE_MIN`:
/// the least fraction of the smaller member's pages two members must share
/// (default 0).
#[derive(Clone, Debug)]
struct AliasPolicy {
    own: Vec<i32>,
    whole: Vec<i32>,
    min: f64,
    /// The default rule: kept only where the card has room for it
    /// ([`AliasPolicy::fits`]).
    automatic: bool,
}

impl AliasPolicy {
    fn new(own: Option<&str>, whole: Option<&str>, min: Option<&str>) -> Self {
        let formats = |text: &str| {
            text.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|v| v.parse::<i32>().ok()).collect()
        };
        Self {
            own: own.map_or_else(|| vec![windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R11G11B10_FLOAT.0], formats),
            whole: whole.map_or_else(Vec::new, formats),
            min: min.and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0),
            automatic: own.is_none(),
        }
    }

    /// The policy of this run, read once.
    fn current() -> &'static Self {
        static POLICY: std::sync::LazyLock<AliasPolicy> = std::sync::LazyLock::new(|| {
            AliasPolicy::new(
                std::env::var("PALMLINE_ALIAS_OWN").ok().as_deref(),
                std::env::var("PALMLINE_ALIAS_WHOLE").ok().as_deref(),
                std::env::var("PALMLINE_ALIAS_SHARE_MIN").ok().as_deref(),
            )
        });
        &POLICY
    }

    /// Which members may share memory (`formats`: each member's; `pages`:
    /// the title's pages under each; `by_page`: the members on each page):
    /// two members on one page, unless either is kept apart, or the pages
    /// they share are too few a part of the smaller one's.
    fn sharing(&self, formats: &[i32], pages: &[Vec<[usize; 2]>], by_page: &HashMap<[usize; 2], Vec<usize>>) -> Vec<Vec<bool>> {
        let n = formats.len();
        let mut shares = vec![vec![false; n]; n];
        let own: Vec<_> = formats.iter().map(|f| self.own.contains(f)).collect();
        if self.min == 0.0 && self.whole.is_empty() {
            // The usual walk over the pages, with no fractions to count.
            for there in by_page.values() {
                for &i in there.iter().filter(|&&i| !own[i]) {
                    for &j in there {
                        shares[i][j] = i != j && !own[j];
                    }
                }
            }
            return shares;
        }
        let whole: Vec<_> = formats.iter().map(|f| self.whole.contains(f)).collect();
        let mut counts = vec![0usize; n];
        for i in 0..n {
            if own[i] {
                continue;
            }
            counts.fill(0);
            for page in &pages[i] {
                for &j in by_page.get(page).into_iter().flatten() {
                    counts[j] += 1;
                }
            }
            for j in i + 1..n {
                if own[j] || counts[j] == 0 {
                    continue;
                }
                let smaller = if pages[i].len() <= pages[j].len() { i } else { j };
                let fraction = counts[j] as f64 / pages[smaller].len() as f64;
                let min = if whole[i] || whole[j] { 1.0 } else { self.min };
                if fraction >= min {
                    shares[i][j] = true;
                    shares[j][i] = true;
                }
            }
        }
        shares
    }

    /// The bytes the rule adds: only the members kept apart can add to the
    /// heaps, which a layout without the rule has to make as well. (Charging
    /// the whole pool here would refuse the rule on most cards under 10 GiB.)
    fn protected_bytes(&self, members: impl Iterator<Item = (i32, u64)>) -> u64 {
        members.filter_map(|(format, size)| self.own.contains(&format).then_some(size)).sum()
    }

    /// Whether the card has room for `bytes` more with the streamed
    /// textures' reserve kept; always for a rule the player set.
    fn fits(&self, memory: Option<crate::cardmem::Figures>, bytes: u64) -> bool {
        !self.automatic || memory.is_some_and(|f| bytes <= f.target().saturating_sub(f.used).saturating_sub(f.reserve()))
    }
}

/// The layout of reservation `range`, the pool's `placement`th, for
/// `members` (module comment): with the members of [`AliasPolicy`] kept
/// apart, or, where the default rule finds no room or no heap, without.
fn lay_out(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64) -> Result<Layout, Why> {
    let policy = AliasPolicy::current();
    match try_layout(members, range, placement, policy) {
        Err(Why::NoHeap)
            if policy.automatic && members.range(range.0..range.1).any(|(_, m)| policy.own.contains(&m.desc.Format.0)) =>
        {
            // Again before any place is published: never every member in
            // memory of its own on a small card for the sake of the rule.
            tracing::info!("alias pool: laid out again without keeping R11G11B10 members apart");
            let without = AliasPolicy { own: Vec::new(), automatic: false, ..policy.clone() };
            try_layout(members, range, placement, &without)
        }
        result => result,
    }
}

/// [`lay_out`] under `policy`.
fn try_layout(members: &BTreeMap<usize, Member>, range: (usize, usize), placement: u64, policy: &AliasPolicy) -> Result<Layout, Why> {
    let host = crate::host::host().ok_or(Why::NoHeap)?;
    let pages = crate::regions::pool_pages(range.0, range.1).ok_or(Why::Busy)?;
    // (The pages come in address order.)
    let under = |from: usize, to: usize| {
        let first = pages.partition_point(|p| p.0 < from & !(PAGE - 1));
        pages[first..].iter().take_while(move |p| p.0 < to).map(|p| p.1)
    };
    struct One {
        address: usize,
        desc: D3D12_RESOURCE_DESC,
        size: u64,
        alignment: u64,
        heap: usize,
    }
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    // SAFETY: a plain query into a structure of the size given.
    let one_heap = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS>() as u32,
        )
    }
    .is_ok()
        && options.ResourceHeapTier.0 >= D3D12_RESOURCE_HEAP_TIER_2.0;
    let mut ones: Vec<One> = Vec::new();
    let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
    // The title's pages under each of `ones`.
    let mut pages_of: Vec<Vec<[usize; 2]>> = Vec::new();
    for (&address, m) in members.range(range.0..range.1) {
        // One the title gave no pages has no memory of the pool's.
        let here: Vec<[usize; 2]> = under(address, m.end).collect();
        if here.is_empty() {
            continue;
        }
        for &page in &here {
            by_page.entry(page).or_default().push(ones.len());
        }
        let (size, alignment) = if m.desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            (m.desc.Width.next_multiple_of(PAGE as u64), PAGE as u64)
        } else {
            // SAFETY: a plain query on a live device.
            let info = unsafe { host.device.GetResourceAllocationInfo(0, &[m.desc]) };
            if info.SizeInBytes == u64::MAX || info.Alignment == 0 {
                by_page.values_mut().for_each(|v| v.retain(|&i| i != ones.len()));
                continue;
            }
            // What it takes made castable, where the host says: no less
            // than that.
            let castable = castable_info(host, &m.desc, &m.casts);
            (
                info.SizeInBytes.max(castable.map_or(0, |c| c.0)),
                info.Alignment.max(castable.map_or(0, |c| c.1)).max(PAGE as u64),
            )
        };
        ones.push(One { address, desc: m.desc, size, alignment, heap: if one_heap { 0 } else { kind(&m.desc) } });
        pages_of.push(here);
    }
    let own: u64 = ones.iter().map(|o| o.size).sum();
    // The figure [`crate::cardmem::share_pool_of`] goes by, for every run:
    // read once, so the line states the budget the decision was made on.
    let memory = crate::cardmem::figures();
    let budget = memory.map(|f| f.budget);
    let said = format!(
        "alias pool: {} members, {} MB with memory of their own each ({}% of the card's budget of {} MB)",
        ones.len(),
        own >> 20,
        (u128::from(own) * 100).checked_div(u128::from(budget.unwrap_or(0))).unwrap_or(0),
        budget.unwrap_or(0) >> 20,
    );
    let Some(why) = crate::cardmem::share_pool_of(own, budget) else {
        tracing::info!("{said}: not shared, the card has room for it");
        return Err(Why::Room);
    };
    // The members kept apart ([`AliasPolicy`]): by the default rule only
    // where the card has room for what they add.
    let protected = policy.protected_bytes(ones.iter().map(|o| (o.desc.Format.0, o.size)));
    if protected != 0 && !policy.fits(memory, protected) {
        tracing::info!(
            "{said}: no room for {} MB of R11G11B10 members kept apart with the streamed textures' reserve",
            protected >> 20
        );
        return Err(Why::NoHeap);
    }
    let formats: Vec<i32> = ones.iter().map(|o| o.desc.Format.0).collect();
    let shares = policy.sharing(&formats, &pages_of, &by_page);
    // Largest first, each at the lowest offset (0, or the end of one
    // placed) where everything placed that it would overlap shares a page
    // with it.
    let mut order: Vec<usize> = (0..ones.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(ones[i].size), ones[i].address));
    let heaps_n = if one_heap { 1 } else { 3 };
    let mut placed: Vec<Vec<(u64, u64, usize)>> = vec![Vec::new(); heaps_n];
    let mut ends: Vec<Vec<u64>> = vec![vec![0]; heaps_n];
    let mut offsets = vec![0u64; ones.len()];
    for &i in &order {
        let one = &ones[i];
        let there = &mut placed[one.heap];
        let at = ends[one.heap]
            .iter()
            .map(|&end| end.next_multiple_of(one.alignment))
            .find(|&at| there.iter().all(|&(from, to, j)| to <= at || from >= at + one.size || shares[i][j]))
            .unwrap_or(0);
        offsets[i] = at;
        there.push((at, at + one.size, i));
        let end = at + one.size;
        let ends = &mut ends[one.heap];
        if let Err(spot) = ends.binary_search(&end) {
            ends.insert(spot, end);
        }
    }
    let flags: [D3D12_HEAP_FLAGS; 3] = if one_heap {
        [D3D12_HEAP_FLAG_NONE; 3]
    } else {
        [D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS]
    };
    let mut heaps: Vec<ID3D12Heap> = Vec::new();
    let mut held = 0u64;
    for (n, there) in placed.iter().enumerate() {
        let top = there.iter().map(|p| p.1).max().unwrap_or(0).max(PAGE as u64).next_multiple_of(PAGE as u64);
        let alignment = there.iter().map(|p| ones[p.2].alignment).max().unwrap_or(PAGE as u64);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: top.next_multiple_of(alignment),
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: alignment,
            Flags: flags[n],
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.as_ref().ok().and(heap) else {
            tracing::warn!(
                error = ?made.err(),
                bytes = desc.SizeInBytes,
                "alias pool: no heap for its host copies: each gets memory of its own"
            );
            return Err(Why::NoHeap);
        };
        crate::hostmem::heap(crate::hostmem::Pool::AliasPool, &heap);
        // The pool's members are the title's render targets and depth
        // buffers; with a host copy each they are committed and tagged by
        // `crate::resource` (`residency::for_texture_flags`), placed here
        // they take their heap's priority, which is theirs (high) unless
        // turned off (`residency::alias_pool`, PALMLINE_RESIDENCY_ALIAS_POOL=0).
        if crate::residency::alias_pool() {
            crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Critical);
        }
        crate::host::name(&heap, || format!("the alias pool {:#x}+{:#x}, heap {n}", range.0, range.1 - range.0));
        // The pool's members are the title's render targets and depth
        // buffers. Left at WDDM's default priority on a card under 10 GiB,
        // this heap (about 0.5 GiB) was the first thing the system moved to
        // PC memory when a new heap needed room, and the wait for the card
        // then stayed at about 100 ms a frame (larpcity #3789/#4650, as
        // VODKA 79a6612 and its PR #186 took it: 25.9 -> 7.7 fps without
        // it, 26.5 -> 18-20 fps with it, their numbers). So at HIGH, as
        // committed render targets are, under the tiers' own gate
        // (`crate::residency`: on at 7 GiB of the card and more by default);
        // `PALMLINE_RESIDENCY_ALIAS_POOL=0` leaves it at the default.
        if alias_pool_high() {
            crate::residency::set_heap(&host.device, &heap, crate::residency::Priority::Critical);
        }
        held += desc.SizeInBytes;
        heaps.push(heap);
    }
    COUNT[LAID_OUT].fetch_add(1, Relaxed);
    LAST[0].store(ones.len() as u64, Relaxed);
    LAST[1].store(own, Relaxed);
    LAST[2].store(held, Relaxed);
    tracing::info!(
        "{said}: shared in {} MB of {} heap(s), {why}; kept apart: formats {:?}, {} MB",
        held >> 20,
        heaps.len(),
        policy.own,
        protected >> 20
    );
    let places = ones
        .iter()
        .enumerate()
        .map(|(i, o)| (o.address, Place { heap: o.heap, offset: offsets[i], desc: o.desc }))
        .collect();
    Ok(Layout { range, placement, heaps, places })
}

/// The size and alignment of a texture of `desc` made castable to `casts`,
/// where there are any and the host has the call that says.
pub(crate) fn castable_info(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC, casts: &[u32]) -> Option<(u64, u64)> {
    use windows::Win32::Graphics::Direct3D12::{D3D12_MIP_REGION, D3D12_RESOURCE_DESC1, ID3D12Device12};
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    use windows::core::Interface;
    if casts.is_empty() {
        return None;
    }
    let device: ID3D12Device12 = host.device.cast().ok()?;
    let desc1 = D3D12_RESOURCE_DESC1 {
        Dimension: desc.Dimension,
        Alignment: desc.Alignment,
        Width: desc.Width,
        Height: desc.Height,
        DepthOrArraySize: desc.DepthOrArraySize,
        MipLevels: desc.MipLevels,
        Format: desc.Format,
        SampleDesc: desc.SampleDesc,
        Layout: desc.Layout,
        Flags: desc.Flags,
        SamplerFeedbackMipRegion: D3D12_MIP_REGION::default(),
    };
    let formats: Vec<DXGI_FORMAT> = casts.iter().map(|&f| DXGI_FORMAT(f as i32)).collect();
    let (count, list) = (formats.len() as u32, formats.as_ptr());
    // SAFETY: one description, its one list of `count` formats.
    let info = unsafe { device.GetResourceAllocationInfo3(0, 1, &desc1, Some(&count), Some(&list), None) };
    (info.SizeInBytes != u64::MAX && info.Alignment != 0).then_some((info.SizeInBytes, info.Alignment))
}

/// Whether the alias pool's heaps go to the residency tier of render
/// targets (`PALMLINE_RESIDENCY_ALIAS_POOL`: on unless `0`, `off`, `false`
/// or `no`; `crate::residency`'s own switch and gate still apply).
fn alias_pool_high() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = alias_pool_setting(std::env::var("PALMLINE_RESIDENCY_ALIAS_POOL").ok().as_deref());
        tracing::info!(
            on,
            tiers_on = crate::residency::enabled(),
            "alias pool: heaps at HIGH residency priority (PALMLINE_RESIDENCY_ALIAS_POOL, under PALMLINE_RESIDENCY_PRIORITY)"
        );
        on
    })
}

/// [`alias_pool_high`] from the switch's value.
fn alias_pool_setting(value: Option<&str>) -> bool {
    !value.is_some_and(|v| {
        let v = v.trim();
        v == "0" || v.eq_ignore_ascii_case("off") || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no")
    })
}

#[cfg(test)]
mod alias_policy_tests {
    use super::{AliasPolicy, HashMap};
    use crate::cardmem::{Figures, Shared};

    /// The sharing of four members: the first two share all their pages,
    /// the third one of them, the last none.
    fn shares_of(policy: &AliasPolicy) -> Vec<Vec<bool>> {
        let pages = vec![vec![[0, 1], [0, 2]], vec![[0, 1], [0, 2]], vec![[0, 2], [0, 3]], vec![[1, 2]]];
        let mut by_page: HashMap<[usize; 2], Vec<usize>> = HashMap::new();
        for (i, here) in pages.iter().enumerate() {
            for &page in here {
                by_page.entry(page).or_default().push(i);
            }
        }
        policy.sharing(&[26, 10, 28, 28], &pages, &by_page)
    }

    #[test]
    fn the_water_colour_shares_with_nothing_by_default() {
        let policy = AliasPolicy::new(None, None, None);
        assert_eq!(policy.own, [26]);
        assert!(policy.automatic);
        let shares = shares_of(&policy);
        assert!(shares[0].iter().all(|&v| !v));
        assert!(shares.iter().all(|row| !row[0]));
        assert!(shares[1][2] && shares[2][1]);
        assert!(shares[3].iter().all(|&v| !v));
    }

    #[test]
    fn an_empty_list_shares_as_the_title_does_and_a_list_set_replaces_the_default() {
        let shares = shares_of(&AliasPolicy::new(Some(""), None, None));
        assert!(shares[0][1] && shares[0][2] && shares[1][2]);
        assert!((0..4).all(|i| !shares[i][i]));
        assert!(shares[3].iter().all(|&v| !v));
        let policy = AliasPolicy::new(Some("10, 28  invalid"), Some("26"), None);
        assert_eq!(policy.own, [10, 28]);
        assert!(!policy.automatic);
        assert!(shares_of(&policy).iter().flatten().all(|&v| !v));
        let forced = shares_of(&AliasPolicy::new(Some("26"), Some("26"), Some("0")));
        assert!(!forced[0][1] && forced[1][2]);
    }

    #[test]
    fn whole_formats_and_the_least_fraction_go_by_the_titles_pages() {
        let shares = shares_of(&AliasPolicy::new(Some(""), Some("26"), None));
        assert!(shares[0][1] && !shares[0][2] && shares[1][2]);
        for (setting, partial) in [("0.5", true), ("0.51", false), ("2", false), ("-1", true), ("NaN", true)] {
            let shares = shares_of(&AliasPolicy::new(Some(""), None, Some(setting)));
            assert!(shares[0][1], "{setting}");
            assert_eq!(shares[0][2], partial, "{setting}");
            assert_eq!(shares[1][2], partial, "{setting}");
            assert!(shares[3].iter().all(|&v| !v), "{setting}");
        }
    }

    #[test]
    fn the_default_rule_keeps_the_streamed_textures_reserve_on_an_eight_gib_card() {
        let auto = AliasPolicy::new(None, None, None);
        let memory =
            Figures { budget: 7 << 30, system: 8 << 30, used: 4 << 30, commit_room: u64::MAX, small: true, shared: Shared::NONE };
        let room = memory.target() - memory.used - memory.reserve();
        // Only the members kept apart are charged, never the whole pool.
        let members = [(28, 2 << 30), (26, 32 << 20), (10, 1 << 30), (26, 16 << 20)];
        let protected = auto.protected_bytes(members.into_iter());
        assert_eq!(protected, 48 << 20);
        assert!(protected <= room);
        assert!(auto.fits(Some(memory), protected));
        assert!(!auto.fits(Some(memory), members.iter().map(|m| m.1).sum()));
        assert!(auto.fits(Some(memory), room));
        assert!(!auto.fits(Some(memory), room + 1));
        assert!(!auto.fits(Some(Figures { used: 8 << 30, ..memory }), 1));
        assert!(!auto.fits(None, 1));
        // A list the player set holds whatever the card.
        assert!(AliasPolicy::new(Some("26"), None, None).fits(None, 1));
    }
}

#[cfg(test)]
mod alias_pool_residency_tests {
    use super::alias_pool_setting;

    #[test]
    fn the_alias_pool_is_tagged_unless_switched_off() {
        assert!(alias_pool_setting(None));
        assert!(alias_pool_setting(Some("")));
        assert!(alias_pool_setting(Some("1")));
        assert!(alias_pool_setting(Some("on")));
        for off in ["0", " 0 ", "off", "OFF", "false", "no"] {
            assert!(!alias_pool_setting(Some(off)), "{off:?}");
        }
    }
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let c: [u64; COUNTS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let members = state().as_ref().map_or(0, |s| s.members.len());
    tracing::debug!(
        "memory of the alias pool, shared on the host (on: {}): {members} title objects in it now; layouts made {}, the last \
         of {} members, {} MB with memory of its own each, {} MB in its heaps; host copies placed in a heap since the start: \
         {} textures, {} buffers; made with memory of their own: {} not in the layout (made after it), {} of another \
         description than laid out, {} whose placement the host refused (each expected 0); layouts put off because the \
         pages' table was busy {}, heaps refused {}, replaced layouts evicted {}, evictions skipped or failed {}, heaps of \
         replaced layouts put at the lowest residency priority {}",
        u8::from(crate::cardmem::share_pool()),
        c[LAID_OUT],
        LAST[0].load(Relaxed),
        LAST[1].load(Relaxed) >> 20,
        LAST[2].load(Relaxed) >> 20,
        c[PLACED_TEXTURES],
        c[PLACED_BUFFERS],
        c[LATE],
        c[UNLIKE],
        c[REFUSED],
        c[BUSY],
        c[NO_HEAP],
        c[EVICTED],
        c[NOT_EVICTED],
        c[LOWERED],
    );
}
