//! A silent sound output for a PC that has none (`PALMLINE_SILENT_AUDIO`).
//!
//! The title plays its sound through the host's WASAPI, reached with
//! `CoCreateInstance(CLSID_MMDeviceEnumerator)`, and has no path for a PC
//! without an output: over Remote Desktop with the session's sound off it
//! slowed to about 4 frames a second at its intro and then stopped on a
//! bounds check of its own (measured in a tester's fork, from which this
//! module is ported with their consent). Where the host has no default
//! output, the enumerator handed to the title is this one: one stereo
//! 48 kHz float output that takes what it is given at the speed a sound
//! card would and plays nothing.
//!
//! `PALMLINE_SILENT_AUDIO=0`: never (the host's enumerator always);
//! `=1`: always, even with an output (to try it at the PC); unset: only
//! where the host has no default output.
//!
//! The title's `CoCreateInstance` import is bound to [`hook`]'s function
//! (`crate::host`'s `resolve`); every other class goes to the host's as it
//! came. Plain COM through ole32, which Wine/Proton has as well: there the
//! host's enumerator answers as on Windows, and a prefix without an output
//! gets this one.
//!
//! The objects are plain COM objects of ours (a vtable, a count of
//! references); every interface the title or its sound engine may ask for
//! and that is not here is refused with `E_NOINTERFACE` and logged once.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::xgameruntime::HRESULT;
type Guid = [u8; 16];

const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
const E_NOTFOUND: HRESULT = 0x8007_0490_u32 as i32;
const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005_u32 as i32;
const AUDCLNT_E_NOT_INITIALIZED: HRESULT = 0x8889_0001_u32 as i32;
const AUDCLNT_E_ALREADY_INITIALIZED: HRESULT = 0x8889_0002_u32 as i32;
const AUDCLNT_E_NOT_STOPPED: HRESULT = 0x8889_0005_u32 as i32;
const AUDCLNT_E_BUFFER_TOO_LARGE: HRESULT = 0x8889_0006_u32 as i32;
const AUDCLNT_E_OUT_OF_ORDER: HRESULT = 0x8889_0007_u32 as i32;
const AUDCLNT_E_UNSUPPORTED_FORMAT: HRESULT = 0x8889_0008_u32 as i32;
const AUDCLNT_E_INVALID_SIZE: HRESULT = 0x8889_0009_u32 as i32;
const AUDCLNT_STREAMFLAGS_EVENTCALLBACK: u32 = 0x0004_0000;

/// A GUID's bytes as they lie in memory.
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

const IID_IUNKNOWN: Guid = guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub(crate) const CLSID_MMDEVICE_ENUMERATOR: Guid =
    guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_IMMDEVICE_ENUMERATOR: Guid =
    guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const IID_IMMDEVICE_COLLECTION: Guid =
    guid(0x0BD7A1BE, 0x7A1A, 0x44DB, [0x83, 0x97, 0xCC, 0x53, 0x92, 0x38, 0x7B, 0x5E]);
const IID_IMMDEVICE: Guid = guid(0xD666063F, 0x1587, 0x4E43, [0x81, 0xF1, 0xB9, 0x48, 0xE8, 0x07, 0x36, 0x3F]);
const IID_IMMENDPOINT: Guid = guid(0x1BE09788, 0x6894, 0x4089, [0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5]);
const IID_IPROPERTY_STORE: Guid =
    guid(0x886D8EEB, 0x8CF2, 0x4446, [0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99]);
const IID_IAUDIO_CLIENT: Guid = guid(0x1CB9AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const IID_IAUDIO_CLIENT2: Guid = guid(0x726778CD, 0xF60A, 0x4EDA, [0x82, 0xDE, 0xE4, 0x76, 0x10, 0xCD, 0x78, 0xAA]);
const IID_IAUDIO_CLIENT3: Guid = guid(0x7ED4EE07, 0x8E67, 0x4CD4, [0x8C, 0x1A, 0x2B, 0x7A, 0x59, 0x87, 0xAD, 0x42]);
const IID_IAUDIO_RENDER_CLIENT: Guid =
    guid(0xF294ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
const IID_IAUDIO_CLOCK: Guid = guid(0xCD63314F, 0x3FBA, 0x4A1B, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
const IID_ISIMPLE_AUDIO_VOLUME: Guid =
    guid(0x87CE5498, 0x68D6, 0x44E5, [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8]);
const IID_IAUDIO_STREAM_VOLUME: Guid =
    guid(0x93014887, 0x242D, 0x4068, [0x8A, 0x15, 0xCF, 0x5E, 0x93, 0xB9, 0x0F, 0xE3]);

const FMTID_DEVICE: Guid = guid(0xa45c254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]);
const FMTID_ENDPOINT: Guid = guid(0x1da5d803, 0xd492, 0x4edd, [0x8c, 0x23, 0xe0, 0xc0, 0xff, 0xee, 0x7f, 0x0e]);
const FMTID_ENGINE_FORMAT: Guid =
    guid(0xf19f064d, 0x082c, 0x4e27, [0xbc, 0x73, 0x68, 0x82, 0xa1, 0xbb, 0x8e, 0x4c]);
const SUBTYPE_IEEE_FLOAT: Guid = guid(0x00000003, 0x0000, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);

#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyKey {
    fmtid: Guid,
    pid: u32,
}

/// The keys the store answers, in `GetAt`'s order.
const KEYS: [PropertyKey; 5] = [
    PropertyKey { fmtid: FMTID_DEVICE, pid: 14 },       // PKEY_Device_FriendlyName
    PropertyKey { fmtid: FMTID_DEVICE, pid: 2 },        // PKEY_Device_DeviceDesc
    PropertyKey { fmtid: FMTID_ENDPOINT, pid: 0 },      // PKEY_AudioEndpoint_FormFactor
    PropertyKey { fmtid: FMTID_ENDPOINT, pid: 3 },      // PKEY_AudioEndpoint_PhysicalSpeakers
    PropertyKey { fmtid: FMTID_ENGINE_FORMAT, pid: 0 }, // PKEY_AudioEngine_DeviceFormat
];

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// The device's period, in 100 ns units: 10 ms, as a shared-mode engine's.
const PERIOD: i64 = 100_000;
const MIN_PERIOD: i64 = 30_000;
const DEVICE_ID: &str = "{0.0.0.00000000}.{palmline-silent-output}";
const NAME: &str = "Speakers (none on this PC: silent, Palmline)";

/// The mix format: WAVEFORMATEXTENSIBLE, 48 kHz stereo 32-bit float.
fn mix_format() -> [u8; 40] {
    let mut f = [0u8; 40];
    f[0..2].copy_from_slice(&0xFFFEu16.to_le_bytes());
    f[2..4].copy_from_slice(&CHANNELS.to_le_bytes());
    f[4..8].copy_from_slice(&RATE.to_le_bytes());
    f[8..12].copy_from_slice(&(RATE * 8).to_le_bytes());
    f[12..14].copy_from_slice(&8u16.to_le_bytes());
    f[14..16].copy_from_slice(&32u16.to_le_bytes());
    f[16..18].copy_from_slice(&22u16.to_le_bytes());
    f[18..20].copy_from_slice(&32u16.to_le_bytes());
    f[20..24].copy_from_slice(&3u32.to_le_bytes()); // front left, front right
    f[24..40].copy_from_slice(&SUBTYPE_IEEE_FLOAT);
    f
}

// COM's allocator: what the title frees with `CoTaskMemFree`.

fn task_alloc(bytes: usize) -> *mut u8 {
    type Alloc = unsafe extern "system" fn(usize) -> *mut c_void;
    static ALLOC: AtomicUsize = AtomicUsize::new(0);
    let mut f = ALLOC.load(Ordering::Acquire);
    if f == 0 {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        // SAFETY: ole32 is a system DLL; the name is a valid C string.
        f = unsafe {
            let ole32 = LoadLibraryW(windows_sys::core::w!("ole32.dll"));
            if ole32.is_null() {
                return std::ptr::null_mut();
            }
            GetProcAddress(ole32, c"CoTaskMemAlloc".as_ptr().cast()).map_or(0, |p| p as usize)
        };
        if f == 0 {
            return std::ptr::null_mut();
        }
        ALLOC.store(f, Ordering::Release);
    }
    // SAFETY: CoTaskMemAlloc's address and signature.
    unsafe { std::mem::transmute::<usize, Alloc>(f)(bytes).cast() }
}

fn task_copy(bytes: &[u8]) -> *mut u8 {
    let p = task_alloc(bytes.len());
    if !p.is_null() {
        // SAFETY: `p` holds `bytes.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    }
    p
}

fn task_wide(text: &str) -> *mut u16 {
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: plain bytes of the UTF-16 string.
    task_copy(unsafe { std::slice::from_raw_parts(wide.as_ptr().cast(), wide.len() * 2) }).cast()
}

/// One message per interface refused, so a sound engine that needs more
/// says what.
fn refused(what: &str, iid: &Guid) {
    static SEEN: Mutex<Vec<Guid>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(iid) {
        seen.push(*iid);
        tracing::warn!(what, iid = %guid_text(iid), "silent sound output: an interface not made, refused");
    }
}

fn guid_text(g: &Guid) -> String {
    let a = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let b = u16::from_le_bytes([g[4], g[5]]);
    let c = u16::from_le_bytes([g[6], g[7]]);
    format!(
        "{a:08X}-{b:04X}-{c:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

// A COM object of ours: its vtable, its references, what it holds.

#[repr(C)]
struct Obj<V: 'static, D> {
    vtable: &'static V,
    refs: AtomicU32,
    data: D,
}

/// What every object's interfaces are, for `QueryInterface`.
trait Kind {
    const IIDS: &'static [Guid];
    /// Another object for an interface this one does not have itself.
    fn other(_this: &Self, _iid: &Guid, _out: *mut *mut c_void) -> Option<HRESULT> {
        None
    }
    /// An interface of this object's alone (a service's).
    fn own(&self) -> Option<Guid> {
        None
    }
}

fn make<V, D>(vtable: &'static V, data: D) -> *mut c_void {
    Box::into_raw(Box::new(Obj { vtable, refs: AtomicU32::new(1), data })).cast()
}

/// # Safety
/// `this` is a live object of ours of this type.
unsafe fn data<'a, V, D>(this: *mut Obj<V, D>) -> &'a D {
    // SAFETY: as the caller says.
    unsafe { &(*this).data }
}

extern "system" fn query_interface<V, D: Kind>(this: *mut Obj<V, D>, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null; the title passes a GUID.
    let iid = unsafe { *iid };
    // SAFETY: a live object of ours.
    if iid == IID_IUNKNOWN || D::IIDS.contains(&iid) || unsafe { data(this) }.own() == Some(iid) {
        add_ref(this);
        // SAFETY: checked non-null.
        unsafe { out.write(this.cast()) };
        return S_OK;
    }
    // SAFETY: a live object of ours.
    if let Some(hr) = D::other(unsafe { data(this) }, &iid, out) {
        return hr;
    }
    refused("QueryInterface", &iid);
    // SAFETY: checked non-null.
    unsafe { out.write(std::ptr::null_mut()) };
    E_NOINTERFACE
}

extern "system" fn add_ref<V, D>(this: *mut Obj<V, D>) -> u32 {
    // SAFETY: a live object of ours.
    unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}

extern "system" fn release<V, D>(this: *mut Obj<V, D>) -> u32 {
    // SAFETY: a live object of ours.
    let left = unsafe { (*this).refs.fetch_sub(1, Ordering::AcqRel) } - 1;
    if left == 0 {
        // SAFETY: made by `make`; that was the last reference.
        drop(unsafe { Box::from_raw(this) });
    }
    left
}

macro_rules! unknown {
    ($d:ty) => {
        Unknown {
            query_interface: query_interface::<_, $d>,
            add_ref: add_ref::<_, $d>,
            release: release::<_, $d>,
        }
    };
}

#[repr(C)]
struct Unknown<T> {
    query_interface: extern "system" fn(*mut T, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: extern "system" fn(*mut T) -> u32,
    release: extern "system" fn(*mut T) -> u32,
}

fn put<T>(out: *mut *mut T, value: *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(value.cast()) };
    S_OK
}

// IMMDeviceEnumerator.

struct Enumerator;
impl Kind for Enumerator {
    const IIDS: &'static [Guid] = &[IID_IMMDEVICE_ENUMERATOR];
}
type EnumObj = Obj<EnumMethods, Enumerator>;

#[repr(C)]
struct EnumMethods {
    unknown: Unknown<EnumObj>,
    enum_audio_endpoints: extern "system" fn(*mut EnumObj, u32, u32, *mut *mut c_void) -> HRESULT,
    get_default_audio_endpoint: extern "system" fn(*mut EnumObj, u32, u32, *mut *mut c_void) -> HRESULT,
    get_device: extern "system" fn(*mut EnumObj, *const u16, *mut *mut c_void) -> HRESULT,
    register: extern "system" fn(*mut EnumObj, *mut c_void) -> HRESULT,
    unregister: extern "system" fn(*mut EnumObj, *mut c_void) -> HRESULT,
}

static ENUM_METHODS: EnumMethods = EnumMethods {
    unknown: unknown!(Enumerator),
    enum_audio_endpoints,
    get_default_audio_endpoint,
    get_device,
    register: notification,
    unregister: notification,
};

/// `eRender` and `eAll` hold our one output; `eCapture` nothing.
fn renders(flow: u32) -> bool {
    flow == 0 || flow == 2
}

extern "system" fn enum_audio_endpoints(_: *mut EnumObj, flow: u32, states: u32, out: *mut *mut c_void) -> HRESULT {
    // DEVICE_STATE_ACTIVE is 1: ours is active.
    let count = u32::from(renders(flow) && states & 1 != 0);
    put(out, make(&COLLECTION_METHODS, Collection { count }))
}

extern "system" fn get_default_audio_endpoint(_: *mut EnumObj, flow: u32, _role: u32, out: *mut *mut c_void) -> HRESULT {
    if !renders(flow) || flow == 2 {
        if !out.is_null() {
            // SAFETY: checked non-null.
            unsafe { out.write(std::ptr::null_mut()) };
        }
        return if flow == 2 { E_INVALIDARG } else { E_NOTFOUND };
    }
    put(out, device())
}

extern "system" fn get_device(_: *mut EnumObj, id: *const u16, out: *mut *mut c_void) -> HRESULT {
    if id.is_null() {
        return E_POINTER;
    }
    // SAFETY: a NUL-terminated string from the title.
    let len = unsafe { (0..).take_while(|&i| *id.add(i) != 0).count() };
    // SAFETY: `len` characters before the NUL.
    let asked = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(id, len) });
    if asked != DEVICE_ID {
        if !out.is_null() {
            // SAFETY: checked non-null.
            unsafe { out.write(std::ptr::null_mut()) };
        }
        return E_NOTFOUND;
    }
    put(out, device())
}

/// No device ever comes or goes: there is nothing to tell.
extern "system" fn notification(_: *mut EnumObj, client: *mut c_void) -> HRESULT {
    if client.is_null() { E_POINTER } else { S_OK }
}

// IMMDeviceCollection.

struct Collection {
    count: u32,
}
impl Kind for Collection {
    const IIDS: &'static [Guid] = &[IID_IMMDEVICE_COLLECTION];
}
type CollObj = Obj<CollectionMethods, Collection>;

#[repr(C)]
struct CollectionMethods {
    unknown: Unknown<CollObj>,
    get_count: extern "system" fn(*mut CollObj, *mut u32) -> HRESULT,
    item: extern "system" fn(*mut CollObj, u32, *mut *mut c_void) -> HRESULT,
}

static COLLECTION_METHODS: CollectionMethods = CollectionMethods {
    unknown: unknown!(Collection),
    get_count: collection_count,
    item: collection_item,
};

extern "system" fn collection_count(this: *mut CollObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: a live object of ours; checked non-null.
    unsafe { out.write(data(this).count) };
    S_OK
}

extern "system" fn collection_item(this: *mut CollObj, index: u32, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: a live object of ours.
    if index >= unsafe { data(this) }.count {
        if !out.is_null() {
            // SAFETY: checked non-null.
            unsafe { out.write(std::ptr::null_mut()) };
        }
        return E_INVALIDARG;
    }
    put(out, device())
}

// IMMDevice (and IMMEndpoint, as an object of its own).

struct Device;
impl Kind for Device {
    const IIDS: &'static [Guid] = &[IID_IMMDEVICE];
    fn other(_: &Self, iid: &Guid, out: *mut *mut c_void) -> Option<HRESULT> {
        (*iid == IID_IMMENDPOINT).then(|| put(out, make(&ENDPOINT_METHODS, Endpoint)))
    }
}
type DevObj = Obj<DeviceMethods, Device>;

fn device() -> *mut c_void {
    make(&DEVICE_METHODS, Device)
}

#[repr(C)]
struct DeviceMethods {
    unknown: Unknown<DevObj>,
    activate: extern "system" fn(*mut DevObj, *const Guid, u32, *mut c_void, *mut *mut c_void) -> HRESULT,
    open_property_store: extern "system" fn(*mut DevObj, u32, *mut *mut c_void) -> HRESULT,
    get_id: extern "system" fn(*mut DevObj, *mut *mut u16) -> HRESULT,
    get_state: extern "system" fn(*mut DevObj, *mut u32) -> HRESULT,
}

static DEVICE_METHODS: DeviceMethods = DeviceMethods {
    unknown: unknown!(Device),
    activate,
    open_property_store,
    get_id,
    get_state,
};

extern "system" fn activate(_: *mut DevObj, iid: *const Guid, _ctx: u32, _params: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    let iid = unsafe { *iid };
    if [IID_IAUDIO_CLIENT, IID_IAUDIO_CLIENT2, IID_IAUDIO_CLIENT3].contains(&iid) {
        tracing::info!("silent sound output: the title opened a stream on it");
        return put(out, make(&CLIENT_METHODS, Client(Arc::new(Stream::default()))));
    }
    if [IID_ISPATIAL_AUDIO_CLIENT, IID_ISPATIAL_AUDIO_CLIENT2].contains(&iid) {
        tracing::info!("silent sound output: the title opened its spatial sound");
        return put(out, make(&SPATIAL_METHODS, Spatial));
    }
    refused("IMMDevice::Activate", &iid);
    // SAFETY: checked non-null.
    unsafe { out.write(std::ptr::null_mut()) };
    E_NOINTERFACE
}

extern "system" fn open_property_store(_: *mut DevObj, _access: u32, out: *mut *mut c_void) -> HRESULT {
    put(out, make(&STORE_METHODS, Store))
}

extern "system" fn get_id(_: *mut DevObj, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let id = task_wide(DEVICE_ID);
    // SAFETY: checked non-null.
    unsafe { out.write(id) };
    if id.is_null() { E_OUTOFMEMORY } else { S_OK }
}

extern "system" fn get_state(_: *mut DevObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null. DEVICE_STATE_ACTIVE.
    unsafe { out.write(1) };
    S_OK
}

struct Endpoint;
impl Kind for Endpoint {
    const IIDS: &'static [Guid] = &[IID_IMMENDPOINT];
}
type EndObj = Obj<EndpointMethods, Endpoint>;

#[repr(C)]
struct EndpointMethods {
    unknown: Unknown<EndObj>,
    get_data_flow: extern "system" fn(*mut EndObj, *mut u32) -> HRESULT,
}

static ENDPOINT_METHODS: EndpointMethods = EndpointMethods { unknown: unknown!(Endpoint), get_data_flow };

extern "system" fn get_data_flow(_: *mut EndObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null. eRender.
    unsafe { out.write(0) };
    S_OK
}

// IPropertyStore.

struct Store;
impl Kind for Store {
    const IIDS: &'static [Guid] = &[IID_IPROPERTY_STORE];
}
type StoreObj = Obj<StoreMethods, Store>;

#[repr(C)]
struct StoreMethods {
    unknown: Unknown<StoreObj>,
    get_count: extern "system" fn(*mut StoreObj, *mut u32) -> HRESULT,
    get_at: extern "system" fn(*mut StoreObj, u32, *mut PropertyKey) -> HRESULT,
    get_value: extern "system" fn(*mut StoreObj, *const PropertyKey, *mut [u64; 3]) -> HRESULT,
    set_value: extern "system" fn(*mut StoreObj, *const PropertyKey, *const c_void) -> HRESULT,
    commit: extern "system" fn(*mut StoreObj) -> HRESULT,
}

static STORE_METHODS: StoreMethods = StoreMethods {
    unknown: unknown!(Store),
    get_count: store_count,
    get_at: store_at,
    get_value: store_value,
    set_value: store_set,
    commit: store_commit,
};

extern "system" fn store_count(_: *mut StoreObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(KEYS.len() as u32) };
    S_OK
}

extern "system" fn store_at(_: *mut StoreObj, index: u32, out: *mut PropertyKey) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(key) = KEYS.get(index as usize) else {
        return E_INVALIDARG;
    };
    // SAFETY: checked non-null.
    unsafe { out.write(*key) };
    S_OK
}

/// A PROPVARIANT (24 bytes): its type at 0, its value at 8 (a blob's size
/// at 8, its bytes' address at 16).
extern "system" fn store_value(_: *mut StoreObj, key: *const PropertyKey, out: *mut [u64; 3]) -> HRESULT {
    if key.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    let key = unsafe { *key };
    const VT_UI4: u64 = 19;
    const VT_LPWSTR: u64 = 31;
    const VT_BLOB: u64 = 65;
    let value = match (key.fmtid, key.pid) {
        (FMTID_DEVICE, 14) | (FMTID_DEVICE, 2) => {
            let text = task_wide(if key.pid == 14 { NAME } else { "Speakers" });
            [VT_LPWSTR, text as u64, 0]
        }
        // Speakers; front left and right.
        (FMTID_ENDPOINT, 0) => [VT_UI4, 1, 0],
        (FMTID_ENDPOINT, 3) => [VT_UI4, 3, 0],
        (FMTID_ENGINE_FORMAT, 0) => {
            let format = mix_format();
            [VT_BLOB, format.len() as u64, task_copy(&format) as u64]
        }
        _ => [0, 0, 0], // VT_EMPTY
    };
    // SAFETY: checked non-null; a PROPVARIANT's 24 bytes.
    unsafe { out.write(value) };
    S_OK
}

extern "system" fn store_set(_: *mut StoreObj, _: *const PropertyKey, _: *const c_void) -> HRESULT {
    STG_E_ACCESSDENIED
}

extern "system" fn store_commit(_: *mut StoreObj) -> HRESULT {
    STG_E_ACCESSDENIED
}

// The stream: IAudioClient(3), and the services it hands out.

#[derive(Default)]
struct Stream {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    initialized: bool,
    rate: u32,
    block: usize,
    channels: u32,
    /// The buffer, in frames.
    frames: u32,
    /// Where `GetBuffer` points; sized once at `Initialize`.
    scratch: Vec<u8>,
    /// Frames given out by `GetBuffer` and not released yet.
    lent: Option<u32>,
    event: usize,
    started: bool,
    /// Frames written and frames played (played never passes written: a
    /// buffer run dry plays silence, and the time is gone).
    written: u64,
    played: f64,
    since: Option<Instant>,
    /// Signals the event every period while started.
    ticking: Option<Arc<AtomicBool>>,
    volume: f32,
    mute: bool,
    volumes: Vec<f32>,
}

impl State {
    fn advance(&mut self) {
        let now = Instant::now();
        if self.started
            && let Some(since) = self.since
        {
            let more = now.duration_since(since).as_secs_f64() * f64::from(self.rate);
            self.played = (self.played + more).min(self.written as f64);
        }
        self.since = Some(now);
    }

    fn padding(&mut self) -> u32 {
        self.advance();
        (self.written - self.played as u64).min(u64::from(self.frames)) as u32
    }

    fn stop_ticking(&mut self) {
        if let Some(on) = self.ticking.take() {
            on.store(false, Ordering::Relaxed);
        }
    }

    fn start_ticking(&mut self) {
        self.stop_ticking();
        if self.event == 0 {
            return;
        }
        let on = Arc::new(AtomicBool::new(true));
        self.ticking = Some(on.clone());
        let event = self.event;
        let _ = std::thread::Builder::new().name("palmline-silent-audio".into()).spawn(move || {
            use windows_sys::Win32::System::Threading::SetEvent;
            let period = Duration::from_nanos(PERIOD as u64 * 100);
            let began = Instant::now();
            let mut n = 0u32;
            while on.load(Ordering::Relaxed) {
                // SAFETY: the title's event; it stays open while the stream
                // runs (Stop ends this thread first).
                unsafe { SetEvent(event as _) };
                n += 1;
                // On the period's beat, not a sleep's drift.
                if let Some(wait) = (began + period * n).checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
        });
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.state.get_mut().unwrap_or_else(|e| e.into_inner()).stop_ticking();
    }
}

fn lock(stream: &Stream) -> MutexGuard<'_, State> {
    stream.state.lock().unwrap_or_else(|e| e.into_inner())
}

struct Client(Arc<Stream>);
impl Kind for Client {
    const IIDS: &'static [Guid] = &[IID_IAUDIO_CLIENT, IID_IAUDIO_CLIENT2, IID_IAUDIO_CLIENT3];
}
type ClientObj = Obj<ClientMethods, Client>;

fn stream<'a>(this: *mut ClientObj) -> &'a Stream {
    // SAFETY: a live object of ours.
    unsafe { &data(this).0 }
}

#[repr(C)]
struct ClientMethods {
    unknown: Unknown<ClientObj>,
    initialize: extern "system" fn(*mut ClientObj, u32, u32, i64, i64, *const u8, *const Guid) -> HRESULT,
    get_buffer_size: extern "system" fn(*mut ClientObj, *mut u32) -> HRESULT,
    get_stream_latency: extern "system" fn(*mut ClientObj, *mut i64) -> HRESULT,
    get_current_padding: extern "system" fn(*mut ClientObj, *mut u32) -> HRESULT,
    is_format_supported: extern "system" fn(*mut ClientObj, u32, *const u8, *mut *mut u8) -> HRESULT,
    get_mix_format: extern "system" fn(*mut ClientObj, *mut *mut u8) -> HRESULT,
    get_device_period: extern "system" fn(*mut ClientObj, *mut i64, *mut i64) -> HRESULT,
    start: extern "system" fn(*mut ClientObj) -> HRESULT,
    stop: extern "system" fn(*mut ClientObj) -> HRESULT,
    reset: extern "system" fn(*mut ClientObj) -> HRESULT,
    set_event_handle: extern "system" fn(*mut ClientObj, *mut c_void) -> HRESULT,
    get_service: extern "system" fn(*mut ClientObj, *const Guid, *mut *mut c_void) -> HRESULT,
    // IAudioClient2
    is_offload_capable: extern "system" fn(*mut ClientObj, u32, *mut i32) -> HRESULT,
    set_client_properties: extern "system" fn(*mut ClientObj, *const c_void) -> HRESULT,
    get_buffer_size_limits: extern "system" fn(*mut ClientObj, *const u8, i32, *mut i64, *mut i64) -> HRESULT,
    // IAudioClient3
    get_shared_mode_engine_period: extern "system" fn(*mut ClientObj, *const u8, *mut u32, *mut u32, *mut u32, *mut u32) -> HRESULT,
    get_current_shared_mode_engine_period: extern "system" fn(*mut ClientObj, *mut *mut u8, *mut u32) -> HRESULT,
    initialize_shared_audio_stream: extern "system" fn(*mut ClientObj, u32, u32, *const u8, *const Guid) -> HRESULT,
}

static CLIENT_METHODS: ClientMethods = ClientMethods {
    unknown: unknown!(Client),
    initialize,
    get_buffer_size,
    get_stream_latency,
    get_current_padding,
    is_format_supported,
    get_mix_format,
    get_device_period,
    start,
    stop,
    reset,
    set_event_handle,
    get_service,
    is_offload_capable,
    set_client_properties,
    get_buffer_size_limits,
    get_shared_mode_engine_period,
    get_current_shared_mode_engine_period,
    initialize_shared_audio_stream,
};

/// A WAVEFORMATEX's channels, rate and block size; `None` for nonsense.
fn format_of(format: *const u8) -> Option<(u32, u32, usize)> {
    if format.is_null() {
        return None;
    }
    // SAFETY: a WAVEFORMATEX's first 16 bytes, from the title.
    let f = unsafe { std::slice::from_raw_parts(format, 16) };
    let channels = u16::from_le_bytes([f[2], f[3]]);
    let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
    let block = u16::from_le_bytes([f[12], f[13]]);
    (channels > 0 && rate >= 1000 && block > 0).then_some((u32::from(channels), rate, usize::from(block)))
}

fn open(stream: &Stream, flags: u32, duration: i64, format: *const u8) -> HRESULT {
    let Some((channels, rate, block)) = format_of(format) else {
        return if format.is_null() { E_POINTER } else { AUDCLNT_E_UNSUPPORTED_FORMAT };
    };
    let mut s = lock(stream);
    if s.initialized {
        return AUDCLNT_E_ALREADY_INITIALIZED;
    }
    // At least two periods, as the shared engine gives.
    let duration = duration.max(2 * PERIOD);
    let frames = (duration as u64 * u64::from(rate)).div_ceil(10_000_000) as u32;
    *s = State {
        initialized: true,
        rate,
        block,
        channels,
        frames,
        scratch: vec![0; frames as usize * block],
        volume: 1.0,
        volumes: vec![1.0; channels as usize],
        ..State::default()
    };
    tracing::info!(channels, rate, frames, event = flags & AUDCLNT_STREAMFLAGS_EVENTCALLBACK != 0, "silent sound output: a stream opened");
    S_OK
}

extern "system" fn initialize(this: *mut ClientObj, _mode: u32, flags: u32, duration: i64, _period: i64, format: *const u8, _session: *const Guid) -> HRESULT {
    open(stream(this), flags, duration, format)
}

macro_rules! ready {
    ($s:expr) => {
        if !$s.initialized {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
    };
}

extern "system" fn get_buffer_size(this: *mut ClientObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = lock(stream(this));
    ready!(s);
    // SAFETY: checked non-null.
    unsafe { out.write(s.frames) };
    S_OK
}

extern "system" fn get_stream_latency(this: *mut ClientObj, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = lock(stream(this));
    ready!(s);
    // SAFETY: checked non-null.
    unsafe { out.write(PERIOD) };
    S_OK
}

extern "system" fn get_current_padding(this: *mut ClientObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut s = lock(stream(this));
    ready!(s);
    let padding = s.padding();
    // SAFETY: checked non-null.
    unsafe { out.write(padding) };
    S_OK
}

/// Any PCM or float format in shared mode: we play nothing, so every
/// format is as good.
extern "system" fn is_format_supported(_: *mut ClientObj, _mode: u32, format: *const u8, closest: *mut *mut u8) -> HRESULT {
    if !closest.is_null() {
        // SAFETY: checked non-null.
        unsafe { closest.write(std::ptr::null_mut()) };
    }
    if format.is_null() {
        return E_POINTER;
    }
    if format_of(format).is_some() { S_OK } else { AUDCLNT_E_UNSUPPORTED_FORMAT }
}

extern "system" fn get_mix_format(_: *mut ClientObj, out: *mut *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let format = task_copy(&mix_format());
    // SAFETY: checked non-null.
    unsafe { out.write(format) };
    if format.is_null() { E_OUTOFMEMORY } else { S_OK }
}

extern "system" fn get_device_period(_: *mut ClientObj, default: *mut i64, minimum: *mut i64) -> HRESULT {
    if default.is_null() && minimum.is_null() {
        return E_POINTER;
    }
    // SAFETY: each checked non-null.
    unsafe {
        if !default.is_null() {
            default.write(PERIOD);
        }
        if !minimum.is_null() {
            minimum.write(MIN_PERIOD);
        }
    }
    S_OK
}

extern "system" fn start(this: *mut ClientObj) -> HRESULT {
    let mut s = lock(stream(this));
    ready!(s);
    if s.started {
        return AUDCLNT_E_NOT_STOPPED;
    }
    s.advance();
    s.started = true;
    s.start_ticking();
    S_OK
}

extern "system" fn stop(this: *mut ClientObj) -> HRESULT {
    let mut s = lock(stream(this));
    ready!(s);
    if !s.started {
        return S_FALSE;
    }
    s.advance();
    s.started = false;
    s.stop_ticking();
    S_OK
}

extern "system" fn reset(this: *mut ClientObj) -> HRESULT {
    let mut s = lock(stream(this));
    ready!(s);
    if s.started {
        return AUDCLNT_E_NOT_STOPPED;
    }
    s.written = 0;
    s.played = 0.0;
    S_OK
}

extern "system" fn set_event_handle(this: *mut ClientObj, event: *mut c_void) -> HRESULT {
    if event.is_null() {
        return E_INVALIDARG;
    }
    let mut s = lock(stream(this));
    ready!(s);
    s.event = event as usize;
    if s.started {
        s.start_ticking();
    }
    S_OK
}

extern "system" fn get_service(this: *mut ClientObj, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    let iid = unsafe { *iid };
    let shared = || Service(stream_arc(this), iid);
    {
        let s = lock(stream(this));
        ready!(s);
    }
    let made = match iid {
        IID_IAUDIO_RENDER_CLIENT => make(&RENDER_METHODS, shared()),
        IID_IAUDIO_CLOCK => make(&CLOCK_METHODS, shared()),
        IID_ISIMPLE_AUDIO_VOLUME => make(&VOLUME_METHODS, shared()),
        IID_IAUDIO_STREAM_VOLUME => make(&STREAM_VOLUME_METHODS, shared()),
        _ => {
            refused("IAudioClient::GetService", &iid);
            // SAFETY: checked non-null.
            unsafe { out.write(std::ptr::null_mut()) };
            return E_NOINTERFACE;
        }
    };
    put(out, made)
}

fn stream_arc(this: *mut ClientObj) -> Arc<Stream> {
    // SAFETY: a live object of ours.
    unsafe { data(this).0.clone() }
}

extern "system" fn is_offload_capable(_: *mut ClientObj, _category: u32, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(0) };
    S_OK
}

extern "system" fn set_client_properties(_: *mut ClientObj, properties: *const c_void) -> HRESULT {
    if properties.is_null() { E_POINTER } else { S_OK }
}

extern "system" fn get_buffer_size_limits(_: *mut ClientObj, _: *const u8, _: i32, _: *mut i64, _: *mut i64) -> HRESULT {
    // Exclusive-mode only; shared mode has no such limits.
    E_NOTIMPL
}

extern "system" fn get_shared_mode_engine_period(
    _: *mut ClientObj,
    format: *const u8,
    default: *mut u32,
    fundamental: *mut u32,
    minimum: *mut u32,
    maximum: *mut u32,
) -> HRESULT {
    let Some((_, rate, _)) = format_of(format) else {
        return E_POINTER;
    };
    if default.is_null() || fundamental.is_null() || minimum.is_null() || maximum.is_null() {
        return E_POINTER;
    }
    let period = (PERIOD as u64 * u64::from(rate) / 10_000_000) as u32;
    // SAFETY: each checked non-null.
    unsafe {
        default.write(period);
        fundamental.write(period);
        minimum.write(period);
        maximum.write(period);
    }
    S_OK
}

extern "system" fn get_current_shared_mode_engine_period(_: *mut ClientObj, format: *mut *mut u8, period: *mut u32) -> HRESULT {
    if format.is_null() || period.is_null() {
        return E_POINTER;
    }
    // SAFETY: each checked non-null.
    unsafe {
        format.write(task_copy(&mix_format()));
        period.write((PERIOD as u64 * u64::from(RATE) / 10_000_000) as u32);
    }
    S_OK
}

extern "system" fn initialize_shared_audio_stream(this: *mut ClientObj, flags: u32, period: u32, format: *const u8, _session: *const Guid) -> HRESULT {
    let rate = format_of(format).map_or(RATE, |f| f.1);
    let duration = i64::from(period) * 10_000_000 / i64::from(rate.max(1));
    open(stream(this), flags, duration, format)
}

/// IAudioRenderClient, IAudioClock and the volumes: views of a stream.
struct Service(Arc<Stream>, Guid);
impl Kind for Service {
    const IIDS: &'static [Guid] = &[];
    fn own(&self) -> Option<Guid> {
        Some(self.1)
    }
}

fn service<'a, V>(this: *mut Obj<V, Service>) -> &'a Stream {
    // SAFETY: a live object of ours.
    unsafe { &data(this).0 }
}

type RenderObj = Obj<RenderMethods, Service>;

#[repr(C)]
struct RenderMethods {
    unknown: Unknown<RenderObj>,
    get_buffer: extern "system" fn(*mut RenderObj, u32, *mut *mut u8) -> HRESULT,
    release_buffer: extern "system" fn(*mut RenderObj, u32, u32) -> HRESULT,
}

static RENDER_METHODS: RenderMethods = RenderMethods {
    unknown: unknown!(Service),
    get_buffer,
    release_buffer,
};

extern "system" fn get_buffer(this: *mut RenderObj, frames: u32, out: *mut *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut s = lock(service(this));
    if s.lent.is_some() {
        return AUDCLNT_E_OUT_OF_ORDER;
    }
    let room = s.frames - s.padding();
    if frames > room {
        // SAFETY: checked non-null.
        unsafe { out.write(std::ptr::null_mut()) };
        return AUDCLNT_E_BUFFER_TOO_LARGE;
    }
    s.lent = Some(frames);
    let at = if frames == 0 { std::ptr::null_mut() } else { s.scratch.as_mut_ptr() };
    // SAFETY: checked non-null; the scratch holds the whole buffer and is
    // not resized until the stream is dropped.
    unsafe { out.write(at) };
    S_OK
}

extern "system" fn release_buffer(this: *mut RenderObj, frames: u32, _flags: u32) -> HRESULT {
    let mut s = lock(service(this));
    let Some(lent) = s.lent.take() else {
        return AUDCLNT_E_OUT_OF_ORDER;
    };
    if frames > lent {
        return AUDCLNT_E_INVALID_SIZE;
    }
    s.advance();
    s.written += u64::from(frames);
    S_OK
}

type ClockObj = Obj<ClockMethods, Service>;

#[repr(C)]
struct ClockMethods {
    unknown: Unknown<ClockObj>,
    get_frequency: extern "system" fn(*mut ClockObj, *mut u64) -> HRESULT,
    get_position: extern "system" fn(*mut ClockObj, *mut u64, *mut u64) -> HRESULT,
    get_characteristics: extern "system" fn(*mut ClockObj, *mut u32) -> HRESULT,
}

static CLOCK_METHODS: ClockMethods = ClockMethods {
    unknown: unknown!(Service),
    get_frequency,
    get_position,
    get_characteristics,
};

/// Positions are in bytes, as the shared engine's are.
extern "system" fn get_frequency(this: *mut ClockObj, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = lock(service(this));
    // SAFETY: checked non-null.
    unsafe { out.write(u64::from(s.rate) * s.block as u64) };
    S_OK
}

extern "system" fn get_position(this: *mut ClockObj, position: *mut u64, qpc: *mut u64) -> HRESULT {
    if position.is_null() {
        return E_POINTER;
    }
    let mut s = lock(service(this));
    s.advance();
    let bytes = s.played as u64 * s.block as u64;
    // SAFETY: checked non-null.
    unsafe { position.write(bytes) };
    if !qpc.is_null() {
        use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
        let (mut now, mut per_second) = (0i64, 0i64);
        // SAFETY: two out integers.
        unsafe {
            QueryPerformanceCounter(&mut now);
            QueryPerformanceFrequency(&mut per_second);
        }
        let hundreds = (now as i128 * 10_000_000 / i128::from(per_second.max(1))) as u64;
        // SAFETY: checked non-null.
        unsafe { qpc.write(hundreds) };
    }
    S_OK
}

extern "system" fn get_characteristics(_: *mut ClockObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(0) };
    S_OK
}

type VolumeObj = Obj<VolumeMethods, Service>;

#[repr(C)]
struct VolumeMethods {
    unknown: Unknown<VolumeObj>,
    set_master_volume: extern "system" fn(*mut VolumeObj, f32, *const Guid) -> HRESULT,
    get_master_volume: extern "system" fn(*mut VolumeObj, *mut f32) -> HRESULT,
    set_mute: extern "system" fn(*mut VolumeObj, i32, *const Guid) -> HRESULT,
    get_mute: extern "system" fn(*mut VolumeObj, *mut i32) -> HRESULT,
}

static VOLUME_METHODS: VolumeMethods = VolumeMethods {
    unknown: unknown!(Service),
    set_master_volume,
    get_master_volume,
    set_mute,
    get_mute,
};

extern "system" fn set_master_volume(this: *mut VolumeObj, level: f32, _: *const Guid) -> HRESULT {
    if !(0.0..=1.0).contains(&level) {
        return E_INVALIDARG;
    }
    lock(service(this)).volume = level;
    S_OK
}

extern "system" fn get_master_volume(this: *mut VolumeObj, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(lock(service(this)).volume) };
    S_OK
}

extern "system" fn set_mute(this: *mut VolumeObj, mute: i32, _: *const Guid) -> HRESULT {
    lock(service(this)).mute = mute != 0;
    S_OK
}

extern "system" fn get_mute(this: *mut VolumeObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(i32::from(lock(service(this)).mute)) };
    S_OK
}

type StreamVolumeObj = Obj<StreamVolumeMethods, Service>;

#[repr(C)]
struct StreamVolumeMethods {
    unknown: Unknown<StreamVolumeObj>,
    get_channel_count: extern "system" fn(*mut StreamVolumeObj, *mut u32) -> HRESULT,
    set_channel_volume: extern "system" fn(*mut StreamVolumeObj, u32, f32) -> HRESULT,
    get_channel_volume: extern "system" fn(*mut StreamVolumeObj, u32, *mut f32) -> HRESULT,
    set_all_volumes: extern "system" fn(*mut StreamVolumeObj, u32, *const f32) -> HRESULT,
    get_all_volumes: extern "system" fn(*mut StreamVolumeObj, u32, *mut f32) -> HRESULT,
}

static STREAM_VOLUME_METHODS: StreamVolumeMethods = StreamVolumeMethods {
    unknown: unknown!(Service),
    get_channel_count,
    set_channel_volume,
    get_channel_volume,
    set_all_volumes,
    get_all_volumes,
};

extern "system" fn get_channel_count(this: *mut StreamVolumeObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(lock(service(this)).channels) };
    S_OK
}

extern "system" fn set_channel_volume(this: *mut StreamVolumeObj, channel: u32, level: f32) -> HRESULT {
    let mut s = lock(service(this));
    match s.volumes.get_mut(channel as usize) {
        Some(v) if (0.0..=1.0).contains(&level) => {
            *v = level;
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

extern "system" fn get_channel_volume(this: *mut StreamVolumeObj, channel: u32, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = lock(service(this));
    let Some(&v) = s.volumes.get(channel as usize) else {
        return E_INVALIDARG;
    };
    // SAFETY: checked non-null.
    unsafe { out.write(v) };
    S_OK
}

extern "system" fn set_all_volumes(this: *mut StreamVolumeObj, count: u32, levels: *const f32) -> HRESULT {
    let mut s = lock(service(this));
    if levels.is_null() {
        return E_POINTER;
    }
    if count as usize != s.volumes.len() {
        return E_INVALIDARG;
    }
    // SAFETY: `count` levels from the title.
    s.volumes.copy_from_slice(unsafe { std::slice::from_raw_parts(levels, count as usize) });
    S_OK
}

extern "system" fn get_all_volumes(this: *mut StreamVolumeObj, count: u32, out: *mut f32) -> HRESULT {
    let s = lock(service(this));
    if out.is_null() {
        return E_POINTER;
    }
    if count as usize != s.volumes.len() {
        return E_INVALIDARG;
    }
    // SAFETY: room for `count` levels.
    unsafe { std::ptr::copy_nonoverlapping(s.volumes.as_ptr(), out, count as usize) };
    S_OK
}

// Spatial sound (ISpatialAudioClient): what the console's titles mix into.
// Audio objects of 48 kHz mono float, 480 frames (10 ms) a pass, paced by
// the stream's event; a 7.1.4 bed of static objects, and dynamic ones up to
// what the stream asked for.

const IID_ISPATIAL_AUDIO_CLIENT: Guid =
    guid(0xBBF8E066, 0xAAAA, 0x49BE, [0x9A, 0x4D, 0xFD, 0x2A, 0x85, 0x8E, 0xA2, 0x7F]);
const IID_ISPATIAL_AUDIO_CLIENT2: Guid =
    guid(0xCAABE452, 0xA66A, 0x4BEE, [0xA9, 0x3E, 0xE3, 0x20, 0x46, 0x3F, 0x6A, 0x53]);
const IID_ISPATIAL_RENDER_STREAM: Guid =
    guid(0xBAB5F473, 0xB423, 0x477B, [0x85, 0xF5, 0xB5, 0xA3, 0x32, 0xA0, 0x41, 0x53]);
const IID_ISPATIAL_RENDER_STREAM_BASE: Guid =
    guid(0xFEAAF403, 0xC1D8, 0x450D, [0xAA, 0x05, 0xE0, 0xCC, 0xEE, 0x75, 0x02, 0xA8]);
const IID_ISPATIAL_AUDIO_OBJECT: Guid =
    guid(0xDDE28967, 0x521B, 0x46E5, [0x8F, 0x00, 0xBD, 0x6F, 0x2B, 0xC8, 0xAB, 0x1D]);
const IID_ISPATIAL_AUDIO_OBJECT_BASE: Guid =
    guid(0xCCE0B8F2, 0x8D4D, 0x4EFB, [0xA8, 0xCF, 0x3D, 0x6E, 0xCF, 0x1C, 0x30, 0xE0]);
const IID_IAUDIO_FORMAT_ENUMERATOR: Guid =
    guid(0xDCDAA858, 0x895A, 0x4A22, [0xA5, 0xEB, 0x67, 0xBD, 0xA5, 0x06, 0x09, 0x6D]);

const SPTLAUDCLNT_E_OUT_OF_ORDER: HRESULT = 0x8897_0002_u32 as i32;
const SPTLAUDCLNT_E_NO_MORE_OBJECTS: HRESULT = 0x8897_0004_u32 as i32;
const SPTLAUDCLNT_E_STREAM_NOT_STOPPED: HRESULT = 0x8897_0008_u32 as i32;
const SPTLAUDCLNT_E_OBJECT_ALREADY_ACTIVE: HRESULT = 0x8897_000A_u32 as i32;

/// AudioObjectType: dynamic, and the static channels.
const OBJECT_DYNAMIC: u32 = 0x1;
/// Front left, right, centre, LFE, sides, backs and the four tops: 7.1.4.
const NATIVE_STATIC: u32 = 0x1FFE;
/// Frames in one pass: 10 ms at 48 kHz.
const PASS_FRAMES: u32 = 480;

/// An audio object's format: 48 kHz mono 32-bit float.
fn object_format() -> [u8; 18] {
    let mut f = [0u8; 18];
    f[0..2].copy_from_slice(&3u16.to_le_bytes()); // WAVE_FORMAT_IEEE_FLOAT
    f[2..4].copy_from_slice(&1u16.to_le_bytes());
    f[4..8].copy_from_slice(&RATE.to_le_bytes());
    f[8..12].copy_from_slice(&(RATE * 4).to_le_bytes());
    f[12..14].copy_from_slice(&4u16.to_le_bytes());
    f[14..16].copy_from_slice(&32u16.to_le_bytes());
    f
}

/// Lives as long as the process: `GetFormat` hands out a pointer the
/// enumerator owns.
static OBJECT_FORMAT: std::sync::LazyLock<[u8; 18]> = std::sync::LazyLock::new(object_format);

struct Spatial;
impl Kind for Spatial {
    const IIDS: &'static [Guid] = &[IID_ISPATIAL_AUDIO_CLIENT, IID_ISPATIAL_AUDIO_CLIENT2];
}
type SpatialObj = Obj<SpatialMethods, Spatial>;

#[repr(C)]
struct SpatialMethods {
    unknown: Unknown<SpatialObj>,
    get_static_object_position: extern "system" fn(*mut SpatialObj, u32, *mut f32, *mut f32, *mut f32) -> HRESULT,
    get_native_static_object_type_mask: extern "system" fn(*mut SpatialObj, *mut u32) -> HRESULT,
    get_max_dynamic_object_count: extern "system" fn(*mut SpatialObj, *mut u32) -> HRESULT,
    get_supported_audio_object_format_enumerator: extern "system" fn(*mut SpatialObj, *mut *mut c_void) -> HRESULT,
    get_max_frame_count: extern "system" fn(*mut SpatialObj, *const u8, *mut u32) -> HRESULT,
    is_audio_object_format_supported: extern "system" fn(*mut SpatialObj, *const u8) -> HRESULT,
    is_spatial_audio_stream_available: extern "system" fn(*mut SpatialObj, *const Guid, *const c_void) -> HRESULT,
    activate_spatial_audio_stream: extern "system" fn(*mut SpatialObj, *const [u64; 3], *const Guid, *mut *mut c_void) -> HRESULT,
    // ISpatialAudioClient2
    is_offload_capable: extern "system" fn(*mut SpatialObj, u32, *mut i32) -> HRESULT,
    get_max_frame_count_for_category: extern "system" fn(*mut SpatialObj, u32, i32, *const u8, *mut u32) -> HRESULT,
}

static SPATIAL_METHODS: SpatialMethods = SpatialMethods {
    unknown: unknown!(Spatial),
    get_static_object_position,
    get_native_static_object_type_mask,
    get_max_dynamic_object_count,
    get_supported_audio_object_format_enumerator,
    get_max_frame_count,
    is_audio_object_format_supported,
    is_spatial_audio_stream_available,
    activate_spatial_audio_stream,
    is_offload_capable: spatial_offload,
    get_max_frame_count_for_category,
};

/// Where each static channel sits, in metres (x right, y up, z back).
fn static_position(kind: u32) -> Option<(f32, f32, f32)> {
    Some(match kind {
        0x2 => (-1.0, 0.0, -1.0),
        0x4 => (1.0, 0.0, -1.0),
        0x8 => (0.0, 0.0, -1.0),
        0x10 => (0.0, -1.0, 0.0),
        0x20 => (-1.0, 0.0, 0.0),
        0x40 => (1.0, 0.0, 0.0),
        0x80 => (-1.0, 0.0, 1.0),
        0x100 => (1.0, 0.0, 1.0),
        0x200 => (-1.0, 1.0, -1.0),
        0x400 => (1.0, 1.0, -1.0),
        0x800 => (-1.0, 1.0, 1.0),
        0x1000 => (1.0, 1.0, 1.0),
        0x2000 => (-1.0, -1.0, -1.0),
        0x4000 => (1.0, -1.0, -1.0),
        0x8000 => (-1.0, -1.0, 1.0),
        0x10000 => (1.0, -1.0, 1.0),
        0x20000 => (0.0, 0.0, 1.0),
        _ => return None,
    })
}

extern "system" fn get_static_object_position(_: *mut SpatialObj, kind: u32, x: *mut f32, y: *mut f32, z: *mut f32) -> HRESULT {
    if x.is_null() || y.is_null() || z.is_null() {
        return E_POINTER;
    }
    let Some((px, py, pz)) = static_position(kind) else {
        return E_INVALIDARG;
    };
    // SAFETY: each checked non-null.
    unsafe {
        x.write(px);
        y.write(py);
        z.write(pz);
    }
    S_OK
}

extern "system" fn get_native_static_object_type_mask(_: *mut SpatialObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(NATIVE_STATIC) };
    S_OK
}

/// As Windows says with spatial sound off: none. A stream may still ask
/// for some, and gets what it asks.
extern "system" fn get_max_dynamic_object_count(_: *mut SpatialObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(0) };
    S_OK
}

extern "system" fn get_supported_audio_object_format_enumerator(_: *mut SpatialObj, out: *mut *mut c_void) -> HRESULT {
    put(out, make(&FORMATS_METHODS, Formats))
}

extern "system" fn get_max_frame_count(_: *mut SpatialObj, _format: *const u8, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(PASS_FRAMES) };
    S_OK
}

fn object_format_ok(format: *const u8) -> HRESULT {
    match format_of(format) {
        Some((1, RATE, _)) => S_OK,
        Some(_) => AUDCLNT_E_UNSUPPORTED_FORMAT,
        None if format.is_null() => E_POINTER,
        None => AUDCLNT_E_UNSUPPORTED_FORMAT,
    }
}

extern "system" fn is_audio_object_format_supported(_: *mut SpatialObj, format: *const u8) -> HRESULT {
    object_format_ok(format)
}

extern "system" fn is_spatial_audio_stream_available(_: *mut SpatialObj, stream: *const Guid, _aux: *const c_void) -> HRESULT {
    if stream.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    if unsafe { *stream } == IID_ISPATIAL_RENDER_STREAM { S_OK } else { E_NOINTERFACE }
}

/// `params`: a PROPVARIANT holding a blob of
/// SpatialAudioObjectRenderStreamActivationParams (format, static mask,
/// min and max dynamic objects, category, event, notify).
extern "system" fn activate_spatial_audio_stream(_: *mut SpatialObj, params: *const [u64; 3], iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if params.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(std::ptr::null_mut()) };
    // SAFETY: checked non-null.
    let (variant, iid) = unsafe { (*params, *iid) };
    if iid != IID_ISPATIAL_RENDER_STREAM && iid != IID_ISPATIAL_RENDER_STREAM_BASE {
        refused("ISpatialAudioClient::ActivateSpatialAudioStream", &iid);
        return E_NOINTERFACE;
    }
    const VT_BLOB: u64 = 65;
    let (kind, size, blob) = (variant[0] & 0xffff, variant[1] & 0xffff_ffff, variant[2] as *const u8);
    if kind != VT_BLOB || size < 40 || blob.is_null() {
        tracing::warn!(kind, size, "silent sound output: spatial stream parameters not understood");
        return E_INVALIDARG;
    }
    // SAFETY: the blob's 40 bytes, from the title.
    let p = unsafe { std::slice::from_raw_parts(blob, 40) };
    let word = |at: usize| u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]);
    let format = usize::from_le_bytes(p[0..8].try_into().expect("8 bytes")) as *const u8;
    let (mask, min_dynamic, max_dynamic, category) = (word(8), word(12), word(16), word(20));
    let event = usize::from_le_bytes(p[24..32].try_into().expect("8 bytes"));
    let hr = object_format_ok(format);
    if hr != S_OK {
        tracing::warn!(format = ?format_of(format), "silent sound output: a spatial object format refused");
        return hr;
    }
    tracing::info!(
        static_mask = format_args!("{mask:#x}"),
        min_dynamic,
        max_dynamic,
        category,
        event = event != 0,
        "silent sound output: a spatial stream opened"
    );
    let mut state = SpatialState::default();
    state.mask = mask & !OBJECT_DYNAMIC;
    state.max_dynamic = max_dynamic;
    state.event = event;
    put(out, make(&RENDER_STREAM_METHODS, RenderStream(Arc::new(Mutex::new(state)))))
}

extern "system" fn spatial_offload(_: *mut SpatialObj, _category: u32, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(0) };
    S_OK
}

extern "system" fn get_max_frame_count_for_category(_: *mut SpatialObj, _: u32, _: i32, _: *const u8, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(PASS_FRAMES) };
    S_OK
}

struct Formats;
impl Kind for Formats {
    const IIDS: &'static [Guid] = &[IID_IAUDIO_FORMAT_ENUMERATOR];
}
type FormatsObj = Obj<FormatsMethods, Formats>;

#[repr(C)]
struct FormatsMethods {
    unknown: Unknown<FormatsObj>,
    get_count: extern "system" fn(*mut FormatsObj, *mut u32) -> HRESULT,
    get_format: extern "system" fn(*mut FormatsObj, u32, *mut *const u8) -> HRESULT,
}

static FORMATS_METHODS: FormatsMethods = FormatsMethods {
    unknown: unknown!(Formats),
    get_count: formats_count,
    get_format: formats_get,
};

extern "system" fn formats_count(_: *mut FormatsObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(1) };
    S_OK
}

extern "system" fn formats_get(_: *mut FormatsObj, index: u32, out: *mut *const u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if index != 0 {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the format lives as long as the process.
    unsafe { out.write(OBJECT_FORMAT.as_ptr()) };
    S_OK
}

#[derive(Default)]
struct SpatialState {
    /// The static channels the stream was opened with.
    mask: u32,
    max_dynamic: u32,
    event: usize,
    started: bool,
    /// Between BeginUpdatingAudioObjects and EndUpdatingAudioObjects.
    updating: bool,
    /// Static channels with an object made, and dynamic objects alive.
    taken: u32,
    dynamic: u32,
    ticking: Option<Arc<AtomicBool>>,
    passes: u64,
}

impl SpatialState {
    fn stop_ticking(&mut self) {
        if let Some(on) = self.ticking.take() {
            on.store(false, Ordering::Relaxed);
        }
    }
}

impl Drop for SpatialState {
    fn drop(&mut self) {
        self.stop_ticking();
    }
}

/// Signals `event` once a period while `on` stays set.
fn tick(event: usize, on: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new().name("palmline-silent-audio".into()).spawn(move || {
        use windows_sys::Win32::System::Threading::SetEvent;
        let period = Duration::from_nanos(PERIOD as u64 * 100);
        let began = Instant::now();
        let mut n = 0u32;
        while on.load(Ordering::Relaxed) {
            // SAFETY: the title's event; it stays open while the stream runs
            // (Stop and the stream's release end this thread first).
            unsafe { SetEvent(event as _) };
            n += 1;
            if let Some(wait) = (began + period * n).checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
    });
}

type Shared = Arc<Mutex<SpatialState>>;

fn spatial_lock(state: &Shared) -> MutexGuard<'_, SpatialState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

struct RenderStream(Shared);
impl Kind for RenderStream {
    const IIDS: &'static [Guid] = &[IID_ISPATIAL_RENDER_STREAM, IID_ISPATIAL_RENDER_STREAM_BASE];
}
type RenderStreamObj = Obj<RenderStreamMethods, RenderStream>;

fn render_state<'a>(this: *mut RenderStreamObj) -> &'a Shared {
    // SAFETY: a live object of ours.
    unsafe { &data(this).0 }
}

#[repr(C)]
struct RenderStreamMethods {
    unknown: Unknown<RenderStreamObj>,
    get_available_dynamic_object_count: extern "system" fn(*mut RenderStreamObj, *mut u32) -> HRESULT,
    get_service: extern "system" fn(*mut RenderStreamObj, *const Guid, *mut *mut c_void) -> HRESULT,
    start: extern "system" fn(*mut RenderStreamObj) -> HRESULT,
    stop: extern "system" fn(*mut RenderStreamObj) -> HRESULT,
    reset: extern "system" fn(*mut RenderStreamObj) -> HRESULT,
    begin_updating_audio_objects: extern "system" fn(*mut RenderStreamObj, *mut u32, *mut u32) -> HRESULT,
    end_updating_audio_objects: extern "system" fn(*mut RenderStreamObj) -> HRESULT,
    activate_spatial_audio_object: extern "system" fn(*mut RenderStreamObj, u32, *mut *mut c_void) -> HRESULT,
}

static RENDER_STREAM_METHODS: RenderStreamMethods = RenderStreamMethods {
    unknown: unknown!(RenderStream),
    get_available_dynamic_object_count,
    get_service: render_stream_service,
    start: render_stream_start,
    stop: render_stream_stop,
    reset: render_stream_reset,
    begin_updating_audio_objects,
    end_updating_audio_objects,
    activate_spatial_audio_object,
};

extern "system" fn get_available_dynamic_object_count(this: *mut RenderStreamObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = spatial_lock(render_state(this));
    // SAFETY: checked non-null.
    unsafe { out.write(s.max_dynamic.saturating_sub(s.dynamic)) };
    S_OK
}

extern "system" fn render_stream_service(_: *mut RenderStreamObj, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    refused("ISpatialAudioObjectRenderStream::GetService", unsafe { &*iid });
    // SAFETY: checked non-null.
    unsafe { out.write(std::ptr::null_mut()) };
    E_NOINTERFACE
}

extern "system" fn render_stream_start(this: *mut RenderStreamObj) -> HRESULT {
    let mut s = spatial_lock(render_state(this));
    if s.started {
        return SPTLAUDCLNT_E_STREAM_NOT_STOPPED;
    }
    s.started = true;
    if s.event != 0 {
        let on = Arc::new(AtomicBool::new(true));
        s.ticking = Some(on.clone());
        tick(s.event, on);
    }
    S_OK
}

extern "system" fn render_stream_stop(this: *mut RenderStreamObj) -> HRESULT {
    let mut s = spatial_lock(render_state(this));
    s.started = false;
    s.stop_ticking();
    S_OK
}

extern "system" fn render_stream_reset(this: *mut RenderStreamObj) -> HRESULT {
    let mut s = spatial_lock(render_state(this));
    if s.started {
        return SPTLAUDCLNT_E_STREAM_NOT_STOPPED;
    }
    s.passes = 0;
    S_OK
}

extern "system" fn begin_updating_audio_objects(this: *mut RenderStreamObj, available: *mut u32, frames: *mut u32) -> HRESULT {
    if available.is_null() || frames.is_null() {
        return E_POINTER;
    }
    let mut s = spatial_lock(render_state(this));
    if s.updating {
        return SPTLAUDCLNT_E_OUT_OF_ORDER;
    }
    s.updating = true;
    s.passes += 1;
    // SAFETY: each checked non-null.
    unsafe {
        available.write(s.max_dynamic.saturating_sub(s.dynamic));
        frames.write(PASS_FRAMES);
    }
    S_OK
}

extern "system" fn end_updating_audio_objects(this: *mut RenderStreamObj) -> HRESULT {
    let mut s = spatial_lock(render_state(this));
    if !s.updating {
        return SPTLAUDCLNT_E_OUT_OF_ORDER;
    }
    s.updating = false;
    S_OK
}

extern "system" fn activate_spatial_audio_object(this: *mut RenderStreamObj, kind: u32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(std::ptr::null_mut()) };
    let shared = render_state(this).clone();
    let mut s = spatial_lock(&shared);
    if kind == OBJECT_DYNAMIC {
        if s.dynamic >= s.max_dynamic {
            return SPTLAUDCLNT_E_NO_MORE_OBJECTS;
        }
        s.dynamic += 1;
    } else {
        if kind.count_ones() != 1 || static_position(kind).is_none() || s.mask & kind == 0 {
            return E_INVALIDARG;
        }
        if s.taken & kind != 0 {
            return SPTLAUDCLNT_E_OBJECT_ALREADY_ACTIVE;
        }
        s.taken |= kind;
    }
    drop(s);
    let object = AudioObject { stream: shared, kind, buffer: Mutex::new(vec![0; PASS_FRAMES as usize * 4]) };
    put(out, make(&AUDIO_OBJECT_METHODS, object))
}

struct AudioObject {
    stream: Shared,
    kind: u32,
    /// One pass of the object's samples: written and dropped.
    buffer: Mutex<Vec<u8>>,
}
impl Kind for AudioObject {
    const IIDS: &'static [Guid] = &[IID_ISPATIAL_AUDIO_OBJECT, IID_ISPATIAL_AUDIO_OBJECT_BASE];
}
impl Drop for AudioObject {
    fn drop(&mut self) {
        let mut s = spatial_lock(&self.stream);
        if self.kind == OBJECT_DYNAMIC {
            s.dynamic = s.dynamic.saturating_sub(1);
        } else {
            s.taken &= !self.kind;
        }
    }
}
type AudioObjectObj = Obj<AudioObjectMethods, AudioObject>;

fn audio_object<'a>(this: *mut AudioObjectObj) -> &'a AudioObject {
    // SAFETY: a live object of ours.
    unsafe { data(this) }
}

#[repr(C)]
struct AudioObjectMethods {
    unknown: Unknown<AudioObjectObj>,
    get_buffer: extern "system" fn(*mut AudioObjectObj, *mut *mut u8, *mut u32) -> HRESULT,
    set_end_of_stream: extern "system" fn(*mut AudioObjectObj, u32) -> HRESULT,
    is_active: extern "system" fn(*mut AudioObjectObj, *mut i32) -> HRESULT,
    get_audio_object_type: extern "system" fn(*mut AudioObjectObj, *mut u32) -> HRESULT,
    set_position: extern "system" fn(*mut AudioObjectObj, f32, f32, f32) -> HRESULT,
    set_volume: extern "system" fn(*mut AudioObjectObj, f32) -> HRESULT,
}

static AUDIO_OBJECT_METHODS: AudioObjectMethods = AudioObjectMethods {
    unknown: unknown!(AudioObject),
    get_buffer: object_get_buffer,
    set_end_of_stream: object_end_of_stream,
    is_active: object_is_active,
    get_audio_object_type: object_type,
    set_position: object_set_position,
    set_volume: object_set_volume,
};

extern "system" fn object_get_buffer(this: *mut AudioObjectObj, out: *mut *mut u8, length: *mut u32) -> HRESULT {
    if out.is_null() || length.is_null() {
        return E_POINTER;
    }
    let object = audio_object(this);
    if !spatial_lock(&object.stream).updating {
        return SPTLAUDCLNT_E_OUT_OF_ORDER;
    }
    let mut buffer = object.buffer.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: each checked non-null; the buffer is never resized, and
    // lives as long as the object.
    unsafe {
        out.write(buffer.as_mut_ptr());
        length.write(buffer.len() as u32);
    }
    S_OK
}

extern "system" fn object_end_of_stream(_: *mut AudioObjectObj, _frames: u32) -> HRESULT {
    S_OK
}

extern "system" fn object_is_active(_: *mut AudioObjectObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(1) };
    S_OK
}

extern "system" fn object_type(this: *mut AudioObjectObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null.
    unsafe { out.write(audio_object(this).kind) };
    S_OK
}

extern "system" fn object_set_position(_: *mut AudioObjectObj, _: f32, _: f32, _: f32) -> HRESULT {
    S_OK
}

extern "system" fn object_set_volume(_: *mut AudioObjectObj, volume: f32) -> HRESULT {
    if (0.0..=1.0).contains(&volume) { S_OK } else { E_INVALIDARG }
}

// `CoCreateInstance`, as the title imports it.

type CoCreate = unsafe extern "system" fn(*const Guid, *mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT;

static HOST_CO_CREATE: AtomicUsize = AtomicUsize::new(0);

/// What the title's `CoCreateInstance` import is bound to: ours, which
/// passes every class but the sound devices' enumerator to `host`.
pub(crate) fn hook(host: usize) -> usize {
    HOST_CO_CREATE.store(host, Ordering::Release);
    co_create_instance as *const () as usize
}

enum Mode {
    Never,
    Always,
    WithoutOutput,
}

fn mode() -> &'static Mode {
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    MODE.get_or_init(|| match std::env::var("PALMLINE_SILENT_AUDIO").ok().as_deref().map(str::trim) {
        Some("0") => Mode::Never,
        Some("1") => Mode::Always,
        _ => Mode::WithoutOutput,
    })
}

/// Whether the host's enumerator has a default output: asks it, then lets
/// go of what it made.
fn host_has_output(host: CoCreate) -> bool {
    let mut enumerator: *mut c_void = std::ptr::null_mut();
    // SAFETY: the host's CoCreateInstance, with valid GUIDs and out pointer.
    let hr = unsafe {
        host(&CLSID_MMDEVICE_ENUMERATOR, std::ptr::null_mut(), 0x17, &IID_IMMDEVICE_ENUMERATOR, &mut enumerator)
    };
    if hr < 0 || enumerator.is_null() {
        // No enumerator at all: no output either.
        return false;
    }
    type Default = unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    // SAFETY: a live IMMDeviceEnumerator: slot 2 Release, slot 4
    // GetDefaultAudioEndpoint; and the device's slot 2 Release.
    unsafe {
        let vtable = *(enumerator as *const *const usize);
        let get: Default = std::mem::transmute(*vtable.add(4));
        let release: Release = std::mem::transmute(*vtable.add(2));
        let mut device: *mut c_void = std::ptr::null_mut();
        let hr = get(enumerator, 0, 0, &mut device);
        if !device.is_null() {
            let dv = *(device as *const *const usize);
            let device_release: Release = std::mem::transmute(*dv.add(2));
            device_release(device);
        }
        release(enumerator);
        hr >= 0
    }
}

unsafe extern "system" fn co_create_instance(
    clsid: *const Guid,
    outer: *mut c_void,
    context: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: stored by `hook` before the title's code could run.
    let host: CoCreate = unsafe { std::mem::transmute(HOST_CO_CREATE.load(Ordering::Acquire)) };
    // SAFETY: the title's arguments; a null clsid goes to the host as is.
    let ours = !clsid.is_null() && unsafe { *clsid } == CLSID_MMDEVICE_ENUMERATOR && outer.is_null();
    let silent = ours
        && match mode() {
            Mode::Never => false,
            Mode::Always => true,
            Mode::WithoutOutput => !host_has_output(host),
        };
    if !silent {
        // SAFETY: the title's call, passed on as it came.
        return unsafe { host(clsid, outer, context, iid, out) };
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "no sound output on this PC (over Remote Desktop: its sound left off): the title gets a silent one of ours \
             (PALMLINE_SILENT_AUDIO=0: not)"
        )
    });
    if out.is_null() {
        return E_POINTER;
    }
    let enumerator = make(&ENUM_METHODS, Enumerator) as *mut EnumObj;
    let hr = query_interface::<_, Enumerator>(enumerator, iid, out);
    release(enumerator);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A method of a COM object, by vtable slot.
    unsafe fn slot<F: Copy>(object: *mut c_void, n: usize) -> F {
        // SAFETY: as the caller names it.
        unsafe { std::mem::transmute_copy(&*(*(object as *const *const usize)).add(n)) }
    }

    /// Through the vtables as a sound engine would: the default output,
    /// its name and mix format, a stream opened, written to and played at
    /// real time, and everything let go.
    #[test]
    fn a_stream_on_the_silent_output_plays_in_real_time() {
        let mut e: *mut c_void = std::ptr::null_mut();
        let enumerator = make(&ENUM_METHODS, Enumerator) as *mut EnumObj;
        assert_eq!(query_interface::<_, Enumerator>(enumerator, &IID_IMMDEVICE_ENUMERATOR, &mut e), S_OK);
        release(enumerator);
        unsafe {
            type Out = unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT;
            type Rel = unsafe extern "system" fn(*mut c_void) -> u32;
            let mut device = std::ptr::null_mut();
            assert_eq!(slot::<Out>(e, 4)(e, 1, 0, &mut device), E_NOTFOUND, "no capture device");
            assert_eq!(slot::<Out>(e, 4)(e, 0, 0, &mut device), S_OK);

            let mut collection = std::ptr::null_mut();
            assert_eq!(slot::<Out>(e, 3)(e, 0, 1, &mut collection), S_OK);
            let mut count = 0u32;
            slot::<unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT>(collection, 3)(collection, &mut count);
            assert_eq!(count, 1);
            slot::<Rel>(collection, 2)(collection);

            let mut store = std::ptr::null_mut();
            slot::<unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT>(device, 4)(device, 0, &mut store);
            let mut value = [0u64; 3];
            let name = PropertyKey { fmtid: FMTID_DEVICE, pid: 14 };
            slot::<unsafe extern "system" fn(*mut c_void, *const PropertyKey, *mut [u64; 3]) -> HRESULT>(store, 5)(store, &name, &mut value);
            assert_eq!(value[0], 31, "a string");
            slot::<Rel>(store, 2)(store);

            let mut client = std::ptr::null_mut();
            let activate: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> HRESULT = slot(device, 3);
            assert_eq!(activate(device, &IID_IAUDIO_CLIENT, 0x17, std::ptr::null_mut(), &mut client), S_OK);
            let mut format: *mut u8 = std::ptr::null_mut();
            slot::<unsafe extern "system" fn(*mut c_void, *mut *mut u8) -> HRESULT>(client, 8)(client, &mut format);
            assert_eq!(format_of(format), Some((2, 48_000, 8)));
            let init: unsafe extern "system" fn(*mut c_void, u32, u32, i64, i64, *const u8, *const Guid) -> HRESULT = slot(client, 3);
            assert_eq!(init(client, 0, 0, 1_000_000, 0, format, std::ptr::null()), S_OK);
            let mut frames = 0u32;
            slot::<unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT>(client, 4)(client, &mut frames);
            assert_eq!(frames, 4800, "100 ms at 48 kHz");

            let mut render = std::ptr::null_mut();
            let get_service: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = slot(client, 14);
            assert_eq!(get_service(client, &IID_IAUDIO_RENDER_CLIENT, &mut render), S_OK);
            let get_buffer: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u8) -> HRESULT = slot(render, 3);
            let release_buffer: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT = slot(render, 4);
            let padding: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT = slot(client, 6);

            // Filled whole before the start: nothing plays.
            let mut at = std::ptr::null_mut();
            assert_eq!(get_buffer(render, frames, &mut at), S_OK);
            at.write_bytes(0, frames as usize * 8);
            assert_eq!(release_buffer(render, frames, 0), S_OK);
            assert_eq!(get_buffer(render, 1, &mut at), AUDCLNT_E_BUFFER_TOO_LARGE, "no room");
            let mut p = 0;
            padding(client, &mut p);
            assert_eq!(p, frames);

            // Started: kept full for 300 ms, it plays about 300 ms' worth.
            let began = Instant::now();
            assert_eq!(slot::<unsafe extern "system" fn(*mut c_void) -> HRESULT>(client, 10)(client), S_OK);
            let mut written = u64::from(frames);
            while began.elapsed() < Duration::from_millis(300) {
                padding(client, &mut p);
                let room = frames - p;
                if room > 0 && get_buffer(render, room, &mut at) == S_OK {
                    release_buffer(render, room, 0);
                    written += u64::from(room);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            padding(client, &mut p);
            let played = written - u64::from(p);
            let seconds = began.elapsed().as_secs_f64();
            let expected = seconds * 48_000.0;
            assert!(
                (played as f64 - expected).abs() < 48_000.0 * 0.03,
                "played {played} frames in {seconds:.3} s, expected about {expected:.0}"
            );
            assert_eq!(slot::<unsafe extern "system" fn(*mut c_void) -> HRESULT>(client, 11)(client), S_OK);

            slot::<Rel>(render, 2)(render);
            slot::<Rel>(client, 2)(client);
            slot::<Rel>(device, 2)(device);
            assert_eq!(slot::<Rel>(e, 2)(e), 0, "the last reference");
        }
    }

    /// Spatial sound as the title's engine opens it: the client from the
    /// device, a stream with a 7.1.4 bed and an event, passes paced by the
    /// event, a static object's buffer and a dynamic one.
    #[test]
    fn spatial_sound_on_the_silent_output() {
        unsafe {
            type Rel = unsafe extern "system" fn(*mut c_void) -> u32;
            type Hr0 = unsafe extern "system" fn(*mut c_void) -> HRESULT;
            let device = device();
            let mut client = std::ptr::null_mut();
            let activate: unsafe extern "system" fn(*mut c_void, *const Guid, u32, *mut c_void, *mut *mut c_void) -> HRESULT = slot(device, 3);
            assert_eq!(activate(device, &IID_ISPATIAL_AUDIO_CLIENT, 0x17, std::ptr::null_mut(), &mut client), S_OK);
            let mut mask = 0;
            slot::<unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT>(client, 4)(client, &mut mask);
            assert_eq!(mask, NATIVE_STATIC);

            let mut formats = std::ptr::null_mut();
            slot::<unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT>(client, 6)(client, &mut formats);
            let mut format: *const u8 = std::ptr::null();
            slot::<unsafe extern "system" fn(*mut c_void, u32, *mut *const u8) -> HRESULT>(formats, 4)(formats, 0, &mut format);
            assert_eq!(format_of(format), Some((1, 48_000, 4)));
            slot::<Rel>(formats, 2)(formats);

            use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
            let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            let mut params = [0u8; 40];
            params[0..8].copy_from_slice(&(format as usize).to_le_bytes());
            params[8..12].copy_from_slice(&NATIVE_STATIC.to_le_bytes());
            params[16..20].copy_from_slice(&16u32.to_le_bytes());
            params[24..32].copy_from_slice(&(event as usize).to_le_bytes());
            let variant = [65u64, 40, params.as_ptr() as u64];
            let mut stream = std::ptr::null_mut();
            let open: unsafe extern "system" fn(*mut c_void, *const [u64; 3], *const Guid, *mut *mut c_void) -> HRESULT = slot(client, 10);
            assert_eq!(open(client, &variant, &IID_ISPATIAL_RENDER_STREAM, &mut stream), S_OK);

            let objects: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT = slot(stream, 10);
            let mut left = std::ptr::null_mut();
            assert_eq!(objects(stream, 0x2, &mut left), S_OK);
            let mut again = std::ptr::null_mut();
            assert_eq!(objects(stream, 0x2, &mut again), SPTLAUDCLNT_E_OBJECT_ALREADY_ACTIVE);
            let mut moving = std::ptr::null_mut();
            assert_eq!(objects(stream, OBJECT_DYNAMIC, &mut moving), S_OK);

            assert_eq!(slot::<Hr0>(stream, 5)(stream), S_OK);
            let begin: unsafe extern "system" fn(*mut c_void, *mut u32, *mut u32) -> HRESULT = slot(stream, 8);
            let end: Hr0 = slot(stream, 9);
            let get_buffer: unsafe extern "system" fn(*mut c_void, *mut *mut u8, *mut u32) -> HRESULT = slot(left, 3);
            let began = Instant::now();
            for _ in 0..10 {
                assert_eq!(WaitForSingleObject(event, 1000), 0, "the event comes");
                let (mut available, mut frames) = (0, 0);
                assert_eq!(begin(stream, &mut available, &mut frames), S_OK);
                assert_eq!((available, frames), (15, PASS_FRAMES));
                let (mut at, mut len) = (std::ptr::null_mut(), 0);
                assert_eq!(get_buffer(left, &mut at, &mut len), S_OK);
                assert_eq!(len, PASS_FRAMES * 4);
                at.write_bytes(0, len as usize);
                assert_eq!(end(stream), S_OK);
            }
            let seconds = began.elapsed().as_secs_f64();
            assert!((0.07..0.2).contains(&seconds), "ten passes of 10 ms took {seconds:.3} s");
            let (mut at, mut len) = (std::ptr::null_mut(), 0);
            assert_eq!(get_buffer(left, &mut at, &mut len), SPTLAUDCLNT_E_OUT_OF_ORDER, "outside a pass");
            assert_eq!(slot::<Hr0>(stream, 6)(stream), S_OK);

            slot::<Rel>(moving, 2)(moving);
            slot::<Rel>(left, 2)(left);
            assert_eq!(slot::<Rel>(stream, 2)(stream), 0);
            slot::<Rel>(client, 2)(client);
            slot::<Rel>(device, 2)(device);
            windows_sys::Win32::Foundation::CloseHandle(event);
        }
    }

    /// Through the host's own CoCreateInstance: where the PC has no default
    /// output (a Remote Desktop session with its sound off), the title gets
    /// ours; else the host's. Run by hand: it depends on the PC.
    #[test]
    #[ignore]
    fn the_hook_hands_out_ours_only_without_an_output() {
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        unsafe {
            let ole32 = LoadLibraryW(windows_sys::core::w!("ole32.dll"));
            let init: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT =
                std::mem::transmute(GetProcAddress(ole32, c"CoInitializeEx".as_ptr().cast()).unwrap());
            init(std::ptr::null_mut(), 0);
            let real = GetProcAddress(ole32, c"CoCreateInstance".as_ptr().cast()).unwrap() as usize;
            let ours: CoCreate = std::mem::transmute(hook(real));
            let has = host_has_output(std::mem::transmute::<usize, CoCreate>(real));
            let mut e = std::ptr::null_mut();
            assert_eq!(ours(&CLSID_MMDEVICE_ENUMERATOR, std::ptr::null_mut(), 0x17, &IID_IMMDEVICE_ENUMERATOR, &mut e), S_OK);
            let is_ours = *(e as *const usize) == &ENUM_METHODS as *const EnumMethods as usize;
            eprintln!("the host has a default output: {has}; the title got ours: {is_ours}");
            assert_eq!(is_ours, !has);
            type Out = unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT;
            let mut device = std::ptr::null_mut();
            assert_eq!(slot::<Out>(e, 4)(e, 0, 0, &mut device), S_OK, "a default output either way");
        }
    }
}
