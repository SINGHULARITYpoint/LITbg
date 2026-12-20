//! GPU video path: Media Foundation Media Engine (hardware decode through the D3D11 device
//! manager) in frame-server mode, writing each new frame straight into a DirectComposition
//! swap chain back buffer. Decoded frames never leave video memory.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{BSTR, Interface, Result, implement};

#[implement(IMFMediaEngineNotify)]
struct Notify {
    state: Arc<EngineState>,
}

#[derive(Default)]
pub struct EngineState {
    pub loaded: AtomicBool,
    pub error: AtomicU32,
}

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, param2: u32) -> Result<()> {
        let ev = MF_MEDIA_ENGINE_EVENT(event as i32);
        if ev == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA || ev == MF_MEDIA_ENGINE_EVENT_CANPLAY {
            self.state.loaded.store(true, Ordering::Release);
        } else if ev == MF_MEDIA_ENGINE_EVENT_ERROR {
            self.state.error.store(param2.max(1), Ordering::Release);
        }
        Ok(())
    }
}

/// Picks the DXGI adapter that drives `monitor`, so frames never cross GPUs.
pub fn adapter_for_monitor(monitor: HMONITOR) -> Result<(IDXGIAdapter1, String)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut i = 0;
        let mut first: Option<(IDXGIAdapter1, String)> = None;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            let desc = adapter.GetDesc1()?;
            let name = String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_string();
            let mut o = 0;
            while let Ok(output) = adapter.EnumOutputs(o) {
                if output.GetDesc()?.Monitor == monitor {
                    return Ok((adapter, name));
                }
                o += 1;
            }
            if first.is_none() {
                first = Some((adapter, name));
            }
            i += 1;
        }
        first.ok_or_else(|| windows::core::Error::from(DXGI_ERROR_NOT_FOUND))
    }
}

pub fn adapter_by_index(index: u32) -> Result<(IDXGIAdapter1, String)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(index)?;
        let desc = adapter.GetDesc1()?;
        let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();
        Ok((adapter, name))
    }
}

pub struct VideoWallpaper {
    _device: ID3D11Device,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    swapchain: IDXGISwapChain1,
    engine: IMFMediaEngine,
    _manager: IMFDXGIDeviceManager,
    state: Arc<EngineState>,
    width: u32,
    height: u32,
    last_pts: i64,
    src_rect: Option<MFVideoNormalizedRect>,
    pub frames: u64,
    playing: bool,
}

impl VideoWallpaper {
    pub fn new(hwnd: HWND, adapter: &IDXGIAdapter1, width: u32, height: u32, path: &str) -> Result<Self> {
        unsafe {
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?;
            let device = device.unwrap();
            crate::stage("d3d11 device");
            let mt: ID3D11Multithread = device.cast()?;
            let _ = mt.SetMultithreadProtected(true);

            // Swap chain for composition, two buffers, flip model.
            let dxgi_device: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let swapchain = factory.CreateSwapChainForComposition(&device, &desc, None)?;

            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swapchain)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
            crate::stage("swapchain + dcomp");

            // Media Engine bound to our D3D11 device: hardware decode, output in VRAM.
            let mut token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&device, token)?;

            let state = Arc::new(EngineState::default());
            let notify: IMFMediaEngineNotify = Notify { state: state.clone() }.into();

            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.unwrap();
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;

            let cf: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine = cf.CreateInstance(MF_MEDIA_ENGINE_FORCEMUTE.0 as u32, &attrs)?;
            engine.SetMuted(true)?;
            engine.SetLoop(true)?;
            engine.SetAutoPlay(true)?;
            crate::stage("media engine created");
            engine.SetSource(&BSTR::from(path))?;

            Ok(Self {
                _device: device,
                _dcomp: dcomp,
                _target: target,
                _visual: visual,
                swapchain,
                engine,
                _manager: manager,
                state,
                width,
                height,
                last_pts: -1,
                src_rect: None,
                frames: 0,
                playing: true,
            })
        }
    }

    pub fn error(&self) -> Option<u32> {
        match self.state.error.load(Ordering::Acquire) {
            0 => None,
            e => Some(e),
        }
    }

    pub fn set_playing(&mut self, play: bool) -> Result<()> {
        if play != self.playing {
            unsafe {
                if play {
                    self.engine.Play()?;
                } else {
                    self.engine.Pause()?;
                }
            }
            self.playing = play;
        }
        Ok(())
    }

    /// "Cover" crop: fill the monitor, crop the overflow evenly.
    fn compute_src_rect(&mut self) {
        if self.src_rect.is_some() {
            return;
        }
        let (mut vw, mut vh) = (0u32, 0u32);
        unsafe {
            let _ = self.engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh));
        }
        if vw == 0 || vh == 0 {
            return;
        }
        let (tw, th) = (self.width as f32, self.height as f32);
        let scale = (tw / vw as f32).max(th / vh as f32);
        let fx = tw / (vw as f32 * scale);
        let fy = th / (vh as f32 * scale);
        self.src_rect = Some(MFVideoNormalizedRect {
            left: (1.0 - fx) / 2.0,
            top: (1.0 - fy) / 2.0,
            right: 1.0 - (1.0 - fx) / 2.0,
            bottom: 1.0 - (1.0 - fy) / 2.0,
        });
        eprintln!("video {vw}x{vh} -> surface {}x{}", self.width, self.height);
        crate::stage("metadata loaded");
    }

    /// Presents a frame if the engine has a new one. Returns true if a frame was shown.
    pub fn tick(&mut self) -> Result<bool> {
        if !self.playing || !self.state.loaded.load(Ordering::Acquire) {
            return Ok(false);
        }
        self.compute_src_rect();
        unsafe {
            let pts = match self.engine.OnVideoStreamTick() {
                Ok(p) if p != self.last_pts => p,
                _ => return Ok(false),
            };
            self.last_pts = pts;
            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let dst = RECT { left: 0, top: 0, right: self.width as i32, bottom: self.height as i32 };
            let src = self.src_rect.as_ref().map(|r| r as *const _);
            let black = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
            self.engine.TransferVideoFrame(&back, src, &dst, Some(&black))?;
            self.swapchain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        self.frames += 1;
        Ok(true)
    }
}

impl Drop for VideoWallpaper {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}
