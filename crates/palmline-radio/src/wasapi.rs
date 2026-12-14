//! The Windows output: a WASAPI shared-mode render stream of our own on the
//! default output device, opened as `palmline_hle`'s DualSense haptics open
//! theirs. We hand it 48 kHz float stereo and let Windows convert it to
//! the device's own format (`AUTOCONVERTPCM` with `SRC_DEFAULT_QUALITY`),
//! so any device rate works. The device is looked at once a second: when
//! the default output changes, the stream ends and the next one opens on
//! the new default.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::core::GUID;

use crate::gain::RATE;
use crate::output::{LINGER, Ring, Sink};

/// `PKEY_Device_FriendlyName`.
const FRIENDLY_NAME: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
/// The stream's buffer (100 ns units), and how full it is kept (frames).
const BUFFER_HNS: i64 = 1_000_000;
const TARGET_FRAMES: u32 = RATE / 1000 * 40;
/// `WAVE_FORMAT_IEEE_FLOAT`.
const FLOAT_TAG: u16 = 3;

#[derive(Default)]
pub struct Wasapi {
    com: bool,
    /// The device named in the log last, to name it once.
    told: String,
}

impl Sink for Wasapi {
    fn play(&mut self, ring: &Ring, stop: &AtomicBool) -> Result<(), String> {
        if !self.com {
            // SAFETY: COM on this thread of ours.
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().map_err(|e| format!("no COM: {e}"))?;
            self.com = true;
        }
        // SAFETY: COM calls with parameters made here; the render buffer is
        // written only between `GetBuffer` and `ReleaseBuffer`, within the
        // frames asked for.
        unsafe { self.stream(ring, stop) }.map_err(|e| e.to_string())
    }
}

impl Wasapi {
    unsafe fn stream(&mut self, ring: &Ring, stop: &AtomicBool) -> windows::core::Result<()> {
        // SAFETY: see `play`.
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let id = device_id(&device);
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: FLOAT_TAG,
                nChannels: 2,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_HNS, 0, &format, None)?;
            let size = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;
            if self.told != id {
                tracing::info!(
                    "radio: playing on \"{}\" (48 kHz float stereo, converted by Windows to the device's format)",
                    friendly_name(&device)
                );
                self.told = id.clone();
            }
            let target = TARGET_FRAMES.min(size);
            let mut idle_since: Option<Instant> = None;
            let mut checked = Instant::now();
            let result = loop {
                std::thread::sleep(Duration::from_millis(5));
                if stop.load(Ordering::Acquire) {
                    break Ok(());
                }
                let padding = match client.GetCurrentPadding() {
                    Ok(p) => p,
                    Err(e) => break Err(e),
                };
                if padding < target {
                    let want = target - padding;
                    let data = match render.GetBuffer(want) {
                        Ok(d) => d,
                        Err(e) => break Err(e),
                    };
                    let out = std::slice::from_raw_parts_mut(data.cast::<[f32; 2]>(), want as usize);
                    let got = ring.pull(out);
                    if let Err(e) = render.ReleaseBuffer(want, 0) {
                        break Err(e);
                    }
                    if got == 0 && !ring.active.load(Ordering::Acquire) {
                        let since = *idle_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= LINGER {
                            break Ok(());
                        }
                    } else {
                        idle_since = None;
                    }
                }
                if checked.elapsed() >= Duration::from_secs(1) {
                    checked = Instant::now();
                    let now = devices.GetDefaultAudioEndpoint(eRender, eConsole).map(|d| device_id(&d)).unwrap_or_default();
                    if now != id {
                        tracing::info!("radio: the default sound output changed; moving to it");
                        break Ok(());
                    }
                }
            };
            let _ = client.Stop();
            result
        }
    }
}

/// The device's id, empty when it has none.
unsafe fn device_id(device: &IMMDevice) -> String {
    // SAFETY: the id is read, then freed.
    unsafe {
        match device.GetId() {
            Ok(p) => {
                let id = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                id
            }
            Err(_) => String::new(),
        }
    }
}

unsafe fn friendly_name(device: &IMMDevice) -> String {
    // SAFETY: the property is read, then cleared.
    unsafe {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else { return String::new() };
        let Ok(mut value) = store.GetValue(&FRIENDLY_NAME) else { return String::new() };
        let inner = &value.Anonymous.Anonymous;
        let name = if inner.vt == VT_LPWSTR && !inner.Anonymous.pwszVal.is_null() {
            inner.Anonymous.pwszVal.to_string().unwrap_or_default()
        } else {
            String::new()
        };
        let _ = PropVariantClear(&mut value);
        name
    }
}
