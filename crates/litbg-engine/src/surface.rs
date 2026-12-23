//! One wallpaper surface per monitor: a child window behind the desktop icons, a
//! DirectComposition flip-model swap chain, and a D3D11 video processor that converts the
//! decoder's NV12 surface straight into the back buffer ("cover" crop, BT.709).

use std::mem::ManuallyDrop;
use std::sync::Once;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Media::MediaFoundation::{IMFDXGIBuffer, IMFSample};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, Result, w};

use crate::colour::Rgb;
use crate::decoder::Decoder;
use crate::desktop::{self, Layout, Monitor};
use crate::gpu::Gpu;

const CLASS: windows::core::PCWSTR = w!("LITbg.Surface");

unsafe extern "system" fn surface_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Explorer restarting destroys its children, including us: rebuild everything.
        WM_DESTROY => {
            crate::REBUILD.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn register_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(surface_proc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    });
}

/// A decoded picture as the video processor takes it.
fn input_view(gpu: &Gpu, vp_enum: &ID3D11VideoProcessorEnumerator, sample: &IMFSample) -> Result<Option<ID3D11VideoProcessorInputView>> {
    unsafe {
        let dxgi: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
        let mut tex: Option<ID3D11Texture2D> = None;
        dxgi.GetResource(&ID3D11Texture2D::IID, &mut tex as *mut _ as *mut _)?;
        let tex = tex.unwrap();
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: dxgi.GetSubresourceIndex()? },
            },
        };
        let mut view = None;
        gpu.vdev.CreateVideoProcessorInputView(&tex, vp_enum, &desc, Some(&mut view))?;
        Ok(view)
    }
}

fn output_view(gpu: &Gpu, vp_enum: &ID3D11VideoProcessorEnumerator, to: &ID3D11Texture2D) -> Result<Option<ID3D11VideoProcessorOutputView>> {
    let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
    };
    let mut view = None;
    unsafe { gpu.vdev.CreateVideoProcessorOutputView(to, vp_enum, &desc, Some(&mut view))? };
    Ok(view)
}

fn convert(gpu: &Gpu, vp: &ID3D11VideoProcessor, from: Option<ID3D11VideoProcessorInputView>, to: &Option<ID3D11VideoProcessorOutputView>) -> Result<()> {
    let mut stream = D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: ManuallyDrop::new(from), ..Default::default() };
    unsafe {
        let r = gpu.vctx.VideoProcessorBlt(vp, to.as_ref().unwrap(), 0, std::slice::from_ref(&stream));
        ManuallyDrop::drop(&mut stream.pInputSurface);
        r
    }
}

/// The colours of a decoded picture: it is shrunk on the graphics card, and only the small copy is
/// read back. Done once per wallpaper.
pub fn shrink(gpu: &Gpu, sample: &IMFSample, d: &Decoder) -> Result<Vec<Rgb>> {
    const SIDE: u32 = 32;
    unsafe {
        let rate = DXGI_RATIONAL { Numerator: d.fps.0, Denominator: d.fps.1 };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: d.width,
            InputHeight: d.height,
            OutputFrameRate: rate,
            OutputWidth: SIDE,
            OutputHeight: SIDE,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let vp_enum = gpu.vdev.CreateVideoProcessorEnumerator(&content)?;
        let vp = gpu.vdev.CreateVideoProcessor(&vp_enum, 0)?;
        set_colours(gpu, &vp);
        // The decoder's texture can be taller than the picture, with green below it.
        let whole = RECT { left: 0, top: 0, right: d.width as i32, bottom: d.height as i32 };
        gpu.vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&whole));
        gpu.vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: SIDE,
            Height: SIDE,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let (mut small, mut copy) = (None, None);
        gpu.device.CreateTexture2D(&desc, None, Some(&mut small))?;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        gpu.device.CreateTexture2D(&desc, None, Some(&mut copy))?;
        let (small, copy) = (small.unwrap(), copy.unwrap());
        convert(gpu, &vp, input_view(gpu, &vp_enum, sample)?, &output_view(gpu, &vp_enum, &small)?)?;
        gpu.ctx.CopyResource(&copy, &small);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        gpu.ctx.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let mut pixels = Vec::with_capacity((SIDE * SIDE) as usize);
        for y in 0..SIDE {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add((y * m.RowPitch) as usize), SIDE as usize * 4);
            pixels.extend(row.as_chunks::<4>().0.iter().map(|p| [p[2], p[1], p[0]]));
        }
        gpu.ctx.Unmap(&copy, 0);
        Ok(pixels)
    }
}

/// Video is BT.709 with studio levels; the screen wants full-range RGB.
fn set_colours(gpu: &Gpu, vp: &ID3D11VideoProcessor) {
    if let Ok(vctx1) = gpu.vctx.cast::<ID3D11VideoContext1>() {
        unsafe {
            vctx1.VideoProcessorSetStreamColorSpace1(vp, 0, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            vctx1.VideoProcessorSetOutputColorSpace1(vp, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        }
    }
}

pub struct Surface {
    pub hwnd: HWND,
    pub monitor: Monitor,
    swapchain: IDXGISwapChain1,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    vp: Option<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor)>,
    pub covered: bool,
    pub presented: u64,
}

impl Surface {
    pub fn new(gpu: &Gpu, layout: Layout, monitor: Monitor) -> Result<Self> {
        register_class();
        let (w, h) = monitor.size();
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS,
                w!("LITbg"),
                WS_POPUP,
                monitor.rect.left,
                monitor.rect.top,
                w as i32,
                h as i32,
                None,
                None,
                Some(hinst.into()),
                None,
            )?;
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !(WS_POPUP.0 as isize)) | WS_CHILD.0 as isize);
            desktop::attach(hwnd, layout, monitor.rect)?;

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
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
            let swapchain = gpu.factory.CreateSwapChainForComposition(&gpu.device, &desc, None)?;
            let target = gpu.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = gpu.dcomp.CreateVisual()?;
            visual.SetContent(&swapchain)?;
            target.SetRoot(&visual)?;
            gpu.dcomp.Commit()?;
            crate::stage("surface");
            Ok(Self {
                hwnd,
                monitor,
                swapchain,
                _target: target,
                _visual: visual,
                vp: None,
                covered: false,
                presented: 0,
            })
        }
    }

    /// Sets up the video processor for a decoder's frame size.
    pub fn configure(&mut self, gpu: &Gpu, vw: u32, vh: u32, fps: (u32, u32)) -> Result<()> {
        let (w, h) = self.monitor.size();
        unsafe {
            let rate = DXGI_RATIONAL { Numerator: fps.0, Denominator: fps.1 };
            let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: vw,
                InputHeight: vh,
                OutputFrameRate: rate,
                OutputWidth: w,
                OutputHeight: h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let vp_enum = gpu.vdev.CreateVideoProcessorEnumerator(&content)?;
            let vp = gpu.vdev.CreateVideoProcessor(&vp_enum, 0)?;

            let (x, y, cw, ch) = crate::shared::cover((vw, vh), (w, h));
            let src = RECT { left: x as i32, top: y as i32, right: (x + cw) as i32, bottom: (y + ch) as i32 };
            let dst = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            let vctx = &gpu.vctx;
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&src));
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&dst));
            vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&dst));
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            set_colours(gpu, &vp);
            self.vp = Some((vp_enum, vp));
        }
        Ok(())
    }

    /// Converts the decoded frame into this surface's back buffer and presents it.
    pub fn present(&mut self, gpu: &Gpu, sample: &IMFSample) -> Result<()> {
        let Some((vp_enum, vp)) = self.vp.as_ref() else { return Ok(()) };
        unsafe {
            let in_view = input_view(gpu, vp_enum, sample)?;
            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            convert(gpu, vp, in_view, &output_view(gpu, vp_enum, &back)?)?;
            // Present without waiting for vblank: frames are already paced by the decoder clock.
            self.swapchain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        self.presented += 1;
        Ok(())
    }
}

impl Surface {
    /// Shows a picture that already has this screen's size.
    pub fn present_picture(&mut self, gpu: &Gpu, picture: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            gpu.ctx.CopyResource(&back, picture);
            self.swapchain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        self.presented += 1;
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            // Our WM_DESTROY handler would flag a rebuild; this teardown is deliberate.
            let was = crate::REBUILD.load(Ordering::SeqCst);
            let _ = DestroyWindow(self.hwnd);
            crate::REBUILD.store(was, Ordering::SeqCst);
        }
    }
}
