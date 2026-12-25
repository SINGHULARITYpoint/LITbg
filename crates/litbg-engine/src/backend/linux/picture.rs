//! Pictures and animations as a GStreamer source. GStreamer's own decoders for these are spread
//! over packages that many systems lack, so this reads them itself: PNG, JPEG, GIF, WebP and BMP.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, Frames, ImageDecoder, ImageFormat, ImageReader, RgbaImage, imageops::FilterType};

/// Browsers show frames that ask for (almost) no time this long, and files count on it.
const UNTIMED: Duration = Duration::from_millis(100);

fn open(path: &Path) -> Result<ImageReader<BufReader<File>>, String> {
    // By content, because pictures from the web often have the wrong ending.
    ImageReader::open(path).and_then(ImageReader::with_guessed_format).map_err(|e| e.to_string())
}

/// The frames of an animation, or `None` when the picture does not move.
fn frames(path: &Path) -> Result<Option<Frames<'static>>, String> {
    let reader = open(path)?;
    let wrong = |e: image::ImageError| e.to_string();
    Ok(match reader.format() {
        Some(ImageFormat::Gif) => Some(GifDecoder::new(reader.into_inner()).map_err(wrong)?.into_frames()),
        Some(ImageFormat::WebP) => {
            let d = WebPDecoder::new(reader.into_inner()).map_err(wrong)?;
            d.has_animation().then(|| d.into_frames())
        }
        Some(ImageFormat::Png) => {
            let d = PngDecoder::new(reader.into_inner()).map_err(wrong)?;
            if d.is_apng().map_err(wrong)? { Some(d.apng().map_err(wrong)?.into_frames()) } else { None }
        }
        _ => None,
    })
}

/// A picture that does not move, the right way up and no larger than needed to cover `screen`.
fn still(path: &Path, screen: (u32, u32)) -> Result<RgbaImage, String> {
    let mut decoder = open(path)?.into_decoder().map_err(|e| e.to_string())?;
    let way_up = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    picture.apply_orientation(way_up);
    let (w, h) = (picture.width(), picture.height());
    let scale = (screen.0 as f64 / w as f64).max(screen.1 as f64 / h as f64);
    if scale < 1.0 {
        let size = |v: u32| ((v as f64 * scale).ceil() as u32).max(1);
        picture = picture.resize_exact(size(w), size(h), FilterType::Triangle);
    }
    Ok(picture.into_rgba8())
}

/// A frame, when to show it, and for how long.
type Shown = (RgbaImage, gst::ClockTime, gst::ClockTime);

/// Plays an animation from start to end, over and over.
struct Reel {
    path: PathBuf,
    frames: Frames<'static>,
    at: gst::ClockTime,
    /// This round gave a frame, so another round is worth it.
    any: bool,
}

impl Reel {
    fn next(&mut self) -> Result<Shown, String> {
        loop {
            match self.frames.next() {
                Some(Ok(frame)) => {
                    let asked = Duration::from(frame.delay());
                    let time = if asked <= Duration::from_millis(10) { UNTIMED } else { asked };
                    let (at, time) = (self.at, gst::ClockTime::try_from(time).unwrap_or(gst::ClockTime::from_mseconds(100)));
                    self.at += time;
                    self.any = true;
                    return Ok((frame.into_buffer(), at, time));
                }
                Some(Err(e)) if !self.any => return Err(e.to_string()),
                // The end, or a damaged part after good frames.
                _ if self.any => {
                    self.any = false;
                    self.frames = frames(&self.path)?.ok_or("the picture changed")?;
                }
                _ => return Err("an animation without frames".into()),
            }
        }
    }
}

fn buffer(picture: RgbaImage, at: gst::ClockTime, time: Option<gst::ClockTime>) -> gst::Buffer {
    let mut buffer = gst::Buffer::from_slice(picture.into_raw());
    if let Some(b) = buffer.get_mut() {
        b.set_pts(at);
        b.set_duration(time);
    }
    buffer
}

/// A source that gives the picture at `path`, repeating it if it moves. `screen` is the size in
/// pixels of the largest screen it goes on.
pub fn source(path: &Path, screen: (u32, u32)) -> Result<gst_app::AppSrc, String> {
    let made = |size: (u32, u32)| -> Result<gst_app::AppSrc, String> {
        let info = gst_video::VideoInfo::builder(gst_video::VideoFormat::Rgba, size.0, size.1).build().map_err(|e| e.to_string())?;
        let caps = info.to_caps().map_err(|e| e.to_string())?;
        // Ask for a frame when none is waiting: the next is decoded while this one shows.
        Ok(gst_app::AppSrc::builder().caps(&caps).format(gst::Format::Time).max_bytes(1).block(false).build())
    };
    if frames(path)?.is_none() {
        let picture = still(path, screen)?;
        let source = made(picture.dimensions())?;
        let waiting = Mutex::new(Some(picture));
        source.set_callbacks(
            gst_app::AppSrcCallbacks::builder()
                .need_data(move |source, _| {
                    if let Some(picture) = waiting.lock().ok().and_then(|mut w| w.take()) {
                        let _ = source.push_buffer(buffer(picture, gst::ClockTime::ZERO, None));
                    }
                })
                .build(),
        );
        return Ok(source);
    }
    // The decoder has to stay on one thread. The thread ends when the source is gone.
    let (give, take) = mpsc::sync_channel::<Result<Shown, String>>(1);
    let path = path.to_path_buf();
    std::thread::Builder::new()
        .name("picture".into())
        .spawn(move || {
            let mut reel = match frames(&path).and_then(|f| f.ok_or("the picture changed".into())) {
                Ok(frames) => Reel { path, frames, at: gst::ClockTime::ZERO, any: false },
                Err(e) => return drop(give.send(Err(e))),
            };
            loop {
                let next = reel.next();
                let last = next.is_err();
                if give.send(next).is_err() || last {
                    return;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let first = take.recv().map_err(|e| e.to_string())??;
    let source = made(first.0.dimensions())?;
    let mut first = Some(first);
    source.set_callbacks(
        gst_app::AppSrcCallbacks::builder()
            .need_data(move |source, _| {
                // When there is no next frame, the last one stays.
                if let Some((picture, at, time)) = first.take().or_else(|| take.recv().ok()?.ok()) {
                    let _ = source.push_buffer(buffer(picture, at, Some(time)));
                }
            })
            .build(),
    );
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Frame, Rgba, codecs::gif::GifEncoder};

    fn file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("litbg-picture-{}-{name}", std::process::id()))
    }

    #[test]
    fn animations_repeat_and_keep_their_timing() {
        let path = file("a.gif");
        let mut gif = GifEncoder::new(File::create(&path).unwrap());
        for (colour, ms) in [(10u8, 200u32), (200, 0)] {
            let picture = RgbaImage::from_pixel(4, 2, Rgba([colour, 0, 0, 255]));
            gif.encode_frame(Frame::from_parts(picture, 0, 0, Delay::from_numer_denom_ms(ms, 1))).unwrap();
        }
        drop(gif);
        let mut reel = Reel { path: path.clone(), frames: frames(&path).unwrap().unwrap(), at: gst::ClockTime::ZERO, any: false };
        let starts: Vec<u64> = (0..4).map(|_| reel.next().unwrap().1.mseconds()).collect();
        assert_eq!(starts, [0, 200, 300, 500]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn large_pictures_shrink_to_cover_the_screen() {
        let path = file("large.bmp");
        RgbaImage::new(400, 100).save_with_format(&path, ImageFormat::Bmp).unwrap();
        assert_eq!(still(&path, (100, 50)).unwrap().dimensions(), (200, 50));
        assert_eq!(still(&path, (1000, 1000)).unwrap().dimensions(), (400, 100));
        assert!(frames(&path).unwrap().is_none());
        std::fs::remove_file(path).unwrap();
    }
}
