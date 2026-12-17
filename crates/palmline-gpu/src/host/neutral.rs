//! The mid-grey stand-in a plain 2D texture view samples while its texture
//! waits for its upload or cannot be made: zeros read through the title's
//! YCoCg colour and two-channel normals come out green, and a surface first
//! drawn from them stays green for that frame. Made once when the device is
//! made, before the host is shared with any other thread.
//! `PALMLINE_GREY_STAND_IN=0` keeps the zeros.

use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use super::transition;

/// Shader-read state in which [`make_neutral_texture`] leaves the stand-in.
const NEUTRAL_SHADER_READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0,
);

/// Whether the grey stand-in is wanted: on unless `PALMLINE_GREY_STAND_IN`
/// is an off word.
pub(super) fn grey_stand_in_wanted() -> bool {
    palmline_core::switch::asked("PALMLINE_GREY_STAND_IN") != Some(false)
}

/// Waits for `event` in 1 s slices, at most `slices` of them; an error if
/// the device is removed or the card does not finish in time. Not
/// [`super::mapped::wait_card`]: that one asks the published host, and the
/// host is still being made here.
fn wait_made(device: &ID3D12Device, event: windows::Win32::Foundation::HANDLE, slices: u32) -> Result<(), String> {
    for _ in 0..slices {
        // SAFETY: an event of ours, open until the caller closes it.
        if unsafe { WaitForSingleObject(event, 1_000) } != WAIT_TIMEOUT {
            return Ok(());
        }
        // SAFETY: a plain query on a live device.
        if let Err(error) = unsafe { device.GetDeviceRemovedReason() } {
            return Err(format!("device removed ({error})"));
        }
    }
    Err(format!("the card did not finish the upload in {slices} s"))
}

/// Makes the 1x1 `R8G8B8A8_UNORM` mid-grey (`0x80`) texture on `device`:
/// its texel copied on `direct_queue`, then moved from `COPY_DEST` to
/// shader-read, and waited for before it is returned.
pub(super) fn make_neutral_texture(
    device: &ID3D12Device,
    direct_queue: &ID3D12CommandQueue,
) -> Result<ID3D12Resource, String> {
    let error = |what: &str, e: windows::core::Error| format!("{what}: {e}");
    // SAFETY: plain resource and upload creation and one direct-queue copy
    // and transition; `from` and `made` stay alive until the card is done
    // with them (or are kept for good if it never says so).
    unsafe {
        let mut made: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: 1,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut made,
            )
            .map_err(|e| error("texture", e))?;
        let made = made.ok_or("texture: none made")?;

        let mut from: Option<ID3D12Resource> = None;
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: 256,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_GENERIC_READ,
                None,
                &mut from,
            )
            .map_err(|e| error("upload buffer", e))?;
        let from = from.ok_or("upload buffer: none made")?;
        let mut data = std::ptr::null_mut();
        from.Map(0, None, Some(&mut data)).map_err(|e| error("map", e))?;
        std::ptr::write_bytes(data.cast::<u8>(), 0x80, 256);
        from.Unmap(0, None);

        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(|e| error("allocator", e))?;
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .map_err(|e| error("command list", e))?;
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(made.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let source = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::ManuallyDrop::new(Some(from.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        Width: 1,
                        Height: 1,
                        Depth: 1,
                        RowPitch: 256,
                    },
                },
            },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &source, None);
        drop(std::mem::ManuallyDrop::into_inner(to.pResource));
        drop(std::mem::ManuallyDrop::into_inner(source.pResource));
        list.ResourceBarrier(&[transition(&made, D3D12_RESOURCE_STATE_COPY_DEST, NEUTRAL_SHADER_READ)]);
        list.Close().map_err(|e| error("close", e))?;

        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(|e| error("fence", e))?;
        let command_list: ID3D12CommandList = list.cast().map_err(|e| error("cast", e))?;
        // The event is set up before the list is sent, so a failure there
        // never leaves a copy in flight that nothing waits for.
        let event = CreateEventW(None, false, false, None).map_err(|e| error("event", e))?;
        if let Err(e) = fence.SetEventOnCompletion(1, event) {
            let _ = CloseHandle(event);
            return Err(error("fence event", e));
        }
        direct_queue.ExecuteCommandLists(&[Some(command_list)]);
        let waited = match direct_queue.Signal(&fence, 1) {
            Ok(()) => wait_made(device, event, 30),
            Err(e) => Err(error("signal", e)),
        };
        let _ = CloseHandle(event);
        if let Err(why) = waited {
            // The card may still read and write these: kept for good.
            std::mem::forget((made, from, allocator, list, fence));
            return Err(why);
        }
        Ok(made)
    }
}
