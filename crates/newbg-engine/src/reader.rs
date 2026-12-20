//! Lean GPU video path: Media Foundation source reader (video stream only, hardware decode
//! through the D3D11 device manager) + D3D11 video processor that converts the decoder's
//! NV12 surface straight into the DirectComposition swap chain back buffer.
//!
//! Compared with the Media Engine path this skips the audio pipeline entirely, keeps one
//! decoder alive across loops (seek instead of re-open), and adds no intermediate RGB
//! surfaces.

use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HMODULE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, HSTRING, Interface, Result};

fn propvariant_i64(v: i64) -> PROPVARIANT {
    PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_I8,
                Anonymous: PROPVARIANT_0_0_0 { hVal: v },
                ..Default::default()
            }),
        },
    }
}

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

pub struct ReaderWallpaper {
    _device: ID3D11Device,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    swapchain: IDXGISwapChain1,
    _manager: IMFDXGIDeviceManager,
    reader: IMFSourceReader,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    #[allow(dead_code)] // needed again once resize/DPI changes land in Phase 1
    width: u32,
    #[allow(dead_code)]
    height: u32,
    pending: Option<(i64, IMFSample)>,
    loop_offset: i64,
    last_pts: i64,
    frame_dur: i64,
    clock_base: Option<Instant>,
    playing: bool,
    pub frames: u64,
    pub late: u64,
    pub loops: u64,
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

impl ReaderWallpaper {
    pub fn new(hwnd: HWND, adapter: &IDXGIAdapter1, width: u32, height: u32, path: &str) -> Result<Self> {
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
            crate::stage("d3d11 device");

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

            let mut token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&device, token)?;

            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.unwrap();
            attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 0)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs)?;
            // Video only: no audio decoder is ever created.
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO_STREAM, true)?;

            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(VIDEO_STREAM, None, &out_type)?;
            let cur = reader.GetCurrentMediaType(VIDEO_STREAM)?;
            let (vw, vh) = unpack(cur.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let (fr_n, fr_d) = cur.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((30, 1));
            let frame_dur = if fr_n > 0 { 10_000_000i64 * fr_d as i64 / fr_n as i64 } else { 333_333 };
            eprintln!("video {vw}x{vh} @ {:.2} fps -> surface {width}x{height}", fr_n as f64 / fr_d.max(1) as f64);
            crate::stage("source reader ready");

            let vdev: ID3D11VideoDevice = device.cast()?;
            let vctx: ID3D11VideoContext = ctx.cast()?;
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: fr_n, Denominator: fr_d.max(1) },
                InputWidth: vw,
                InputHeight: vh,
                OutputFrameRate: DXGI_RATIONAL { Numerator: fr_n, Denominator: fr_d.max(1) },
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let vp_enum = vdev.CreateVideoProcessorEnumerator(&content)?;
            let vp = vdev.CreateVideoProcessor(&vp_enum, 0)?;

            // Cover crop in source pixels.
            let scale = (width as f32 / vw as f32).max(height as f32 / vh as f32);
            let cw = (width as f32 / scale).round() as i32;
            let ch = (height as f32 / scale).round() as i32;
            let src = RECT {
                left: (vw as i32 - cw) / 2,
                top: (vh as i32 - ch) / 2,
                right: (vw as i32 - cw) / 2 + cw,
                bottom: (vh as i32 - ch) / 2 + ch,
            };
            let dst = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src));
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst));
            vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&dst));
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            if let Ok(vctx1) = vctx.cast::<ID3D11VideoContext1>() {
                vctx1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
                vctx1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            }
            crate::stage("video processor");

            Ok(Self {
                _device: device,
                _dcomp: dcomp,
                _target: target,
                _visual: visual,
                swapchain,
                _manager: manager,
                reader,
                vdev,
                vctx,
                vp_enum,
                vp,
                width,
                height,
                pending: None,
                loop_offset: 0,
                last_pts: 0,
                frame_dur,
                clock_base: None,
                playing: true,
                frames: 0,
                late: 0,
                loops: 0,
            })
        }
    }

    pub fn error(&self) -> Option<u32> {
        None
    }

    pub fn set_playing(&mut self, play: bool) -> Result<()> {
        if play && !self.playing {
            // Restart the clock at the frame we stopped on.
            self.clock_base = None;
        }
        self.playing = play;
        Ok(())
    }

    fn read_next(&mut self) -> Result<Option<(i64, IMFSample)>> {
        for _ in 0..3 {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample: Option<IMFSample> = None;
            unsafe {
                self.reader.ReadSample(VIDEO_STREAM, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            }
            if let Some(s) = sample {
                self.last_pts = ts;
                return Ok(Some((ts + self.loop_offset, s)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                // Loop by seeking; the decoder stays alive.
                self.loop_offset += self.last_pts + self.frame_dur;
                self.loops += 1;
                crate::stage("loop: seek to start");
                unsafe {
                    self.reader.SetCurrentPosition(&GUID::zeroed(), &propvariant_i64(0))?;
                }
            }
        }
        Ok(None)
    }

    fn present(&mut self, sample: &IMFSample) -> Result<()> {
        unsafe {
            let buf = sample.GetBufferByIndex(0)?;
            let dxgi: IMFDXGIBuffer = buf.cast()?;
            let mut tex: Option<ID3D11Texture2D> = None;
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut tex as *mut _ as *mut _)?;
            let tex = tex.unwrap();
            let slice = dxgi.GetSubresourceIndex()?;

            let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: slice },
                },
            };
            let mut in_view: Option<ID3D11VideoProcessorInputView> = None;
            self.vdev.CreateVideoProcessorInputView(&tex, &self.vp_enum, &in_desc, Some(&mut in_view))?;

            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
            self.vdev.CreateVideoProcessorOutputView(&back, &self.vp_enum, &out_desc, Some(&mut out_view))?;

            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(in_view),
                ..Default::default()
            };
            let r = self.vctx.VideoProcessorBlt(&self.vp, out_view.as_ref().unwrap(), 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r?;
            self.swapchain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        Ok(())
    }

    pub fn tick(&mut self) -> Result<bool> {
        if !self.playing {
            return Ok(false);
        }
        if self.pending.is_none() {
            self.pending = self.read_next()?;
        }
        let Some((pts, _)) = self.pending.as_ref() else { return Ok(false) };
        let pts = *pts;
        let now = Instant::now();
        let at = |base: Instant| base + Duration::from_nanos(pts.max(0) as u64 * 100);
        let base = *self.clock_base.get_or_insert(now - Duration::from_nanos(pts.max(0) as u64 * 100));
        if now < at(base) {
            return Ok(false);
        }
        if now.duration_since(at(base)) > Duration::from_millis(250) {
            // Fell far behind (system stall): rebase instead of fast-forwarding.
            self.clock_base = Some(now - Duration::from_nanos(pts.max(0) as u64 * 100));
            self.late += 1;
        }
        let (_, sample) = self.pending.take().unwrap();
        self.present(&sample)?;
        self.frames += 1;
        Ok(true)
    }
}
