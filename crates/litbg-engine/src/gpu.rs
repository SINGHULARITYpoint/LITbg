//! One D3D11 device per GPU, shared by every surface and decoder on that GPU.

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Interface, Result};

pub struct Gpu {
    pub luid: u64,
    pub name: String,
    pub device: ID3D11Device,
    pub vdev: ID3D11VideoDevice,
    pub ctx: ID3D11DeviceContext,
    pub vctx: ID3D11VideoContext,
    pub factory: IDXGIFactory2,
    pub dcomp: IDCompositionDevice,
    pub manager: IMFDXGIDeviceManager,
}

fn describe(adapter: &IDXGIAdapter1) -> Result<(u64, String)> {
    let desc = unsafe { adapter.GetDesc1()? };
    let luid = ((desc.AdapterLuid.HighPart as u32 as u64) << 32) | desc.AdapterLuid.LowPart as u64;
    let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();
    Ok((luid, name))
}

/// The adapter that scans out `monitor`, so frames never cross GPUs. Falls back to adapter 0.
pub fn adapter_for_monitor(monitor: HMONITOR) -> Result<IDXGIAdapter1> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if output.GetDesc()?.Monitor == monitor {
                    return Ok(adapter);
                }
                o += 1;
            }
            i += 1;
        }
        factory.EnumAdapters1(0)
    }
}

pub fn adapter_luid(adapter: &IDXGIAdapter1) -> Result<u64> {
    Ok(describe(adapter)?.0)
}

impl Gpu {
    /// An error if the device was reset or removed (driver update, crash, unplugged GPU).
    pub fn check(&self) -> Result<()> {
        unsafe { self.device.GetDeviceRemovedReason() }
    }

    pub fn new(adapter: &IDXGIAdapter1) -> Result<Self> {
        let (luid, name) = describe(adapter)?;
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )?;
            let device = device.unwrap();
            let ctx = ctx.unwrap();
            let mt: ID3D11Multithread = device.cast()?;
            let _ = mt.SetMultithreadProtected(true);

            let dxgi_device: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;

            let mut token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&device, token)?;

            crate::stage("gpu device");
            Ok(Self {
                luid,
                name,
                vdev: device.cast()?,
                vctx: ctx.cast()?,
                ctx,
                device,
                factory,
                dcomp,
                manager,
            })
        }
    }
}
