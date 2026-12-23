//! Still pictures without a web view: decoded once by Windows' own picture codecs, cut and scaled
//! to the screen, and copied to the GPU in strips so that even a huge photo needs little memory.

use std::path::Path;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VT_UI2;
use windows::core::{HSTRING, Interface, Result, w};

use crate::colour::Rgb;
use crate::shared::cover;

const STRIP: u32 = 128;

/// How a camera held the picture (EXIF orientation 1 to 8), as the turn that sets it upright.
fn turn(frame: &IWICBitmapFrameDecode) -> WICBitmapTransformOptions {
    let orientation = unsafe {
        let Ok(meta) = frame.GetMetadataQueryReader() else { return WICBitmapTransformRotate0 };
        let mut v = PROPVARIANT::default();
        if meta.GetMetadataByName(w!("/app1/ifd/{ushort=274}"), &mut v).is_err() {
            return WICBitmapTransformRotate0;
        }
        let inner = &v.Anonymous.Anonymous;
        let n = if inner.vt == VT_UI2 { inner.Anonymous.uiVal } else { 1 };
        let _ = PropVariantClear(&mut v);
        n
    };
    match orientation {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        5 => WICBitmapTransformOptions(WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0),
        6 => WICBitmapTransformRotate90,
        7 => WICBitmapTransformOptions(WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    }
}

/// Loads `path` as a texture of exactly `size`, with about a thousand of its pixels for the taskbar's
/// colour. Works on any thread that has COM.
pub fn load(ctx: &ID3D11DeviceContext, path: &Path, size: (u32, u32)) -> Result<(ID3D11Texture2D, Vec<Rgb>)> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = wic.CreateDecoderFromFilename(&HSTRING::from(path.as_os_str()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let mut source: IWICBitmapSource = frame.cast()?;
        let turned = turn(&frame);
        if turned != WICBitmapTransformRotate0 {
            // Turning reads the picture out of order, so it has to be decoded into memory first.
            let whole = wic.CreateBitmapFromSource(&source, WICBitmapCacheOnLoad)?;
            let r = wic.CreateBitmapFlipRotator()?;
            r.Initialize(&whole, turned)?;
            source = r.cast()?;
        }
        let (mut iw, mut ih) = (0, 0);
        source.GetSize(&mut iw, &mut ih)?;
        let (x, y, cw, ch) = cover((iw, ih), size);
        let clip = wic.CreateBitmapClipper()?;
        clip.Initialize(&source, &WICRect { X: x as i32, Y: y as i32, Width: cw as i32, Height: ch as i32 })?;
        let scale = wic.CreateBitmapScaler()?;
        scale.Initialize(&clip, size.0, size.1, WICBitmapInterpolationModeFant)?;
        let pixels = wic.CreateFormatConverter()?;
        pixels.Initialize(&scale, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;

        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        ctx.GetDevice()?.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = texture.unwrap();

        let stride = size.0 * 4;
        let mut strip = vec![0u8; (stride * STRIP) as usize];
        let mut few: Vec<Rgb> = Vec::new();
        let (step_x, step_y) = ((size.0 / 32).max(1), (size.1 / 32).max(1));
        for top in (0..size.1).step_by(STRIP as usize) {
            let rows = STRIP.min(size.1 - top);
            let bytes = &mut strip[..(stride * rows) as usize];
            pixels.CopyPixels(&WICRect { X: 0, Y: top as i32, Width: size.0 as i32, Height: rows as i32 }, stride, bytes)?;
            for y in (top..top + rows).filter(|y| y % step_y == step_y / 2) {
                let row = &bytes[((y - top) * stride) as usize..][..stride as usize];
                few.extend(row.as_chunks::<4>().0.iter().skip(step_x as usize / 2).step_by(step_x as usize).map(|p| [p[2], p[1], p[0]]));
            }
            let area = D3D11_BOX { left: 0, top, front: 0, right: size.0, bottom: top + rows, back: 1 };
            ctx.UpdateSubresource(&texture, 0, Some(&area), bytes.as_ptr() as *const _, stride, 0);
        }
        Ok((texture, few))
    }
}
