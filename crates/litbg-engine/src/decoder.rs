//! Video-only Media Foundation source reader with hardware decode, a presentation clock,
//! and seamless looping by seeking (the decoder is never re-created).

use std::mem::ManuallyDrop;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Variant::VT_I8;
use windows::core::{GUID, HSTRING, Interface, Result};

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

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

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

pub struct Decoder {
    reader: IMFSourceReader,
    pub width: u32,
    pub height: u32,
    pub fps: (u32, u32),
    frame_dur: i64,
    pending: Option<(i64, IMFSample)>,
    loop_offset: i64,
    last_pts: i64,
    clock_base: Option<Instant>,
    pub loops: u64,
    pub late: u64,
}

impl Decoder {
    pub fn open(manager: &IMFDXGIDeviceManager, path: &Path) -> Result<Self> {
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.unwrap();
            attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 0)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attrs)?;
            // Video only: no audio decoder is ever created.
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO_STREAM, true)?;

            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(VIDEO_STREAM, None, &out_type)?;
            let cur = reader.GetCurrentMediaType(VIDEO_STREAM)?;
            let (width, height) = unpack(cur.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let (n, d) = cur.GetUINT64(&MF_MT_FRAME_RATE).map(unpack).unwrap_or((30, 1));
            let fps = (n.max(1), d.max(1));
            let frame_dur = 10_000_000i64 * fps.1 as i64 / fps.0 as i64;
            crate::stage("decoder open");
            Ok(Self {
                reader,
                width,
                height,
                fps,
                frame_dur,
                pending: None,
                loop_offset: 0,
                last_pts: 0,
                clock_base: None,
                loops: 0,
                late: 0,
            })
        }
    }

    /// Decodes the first frame ahead of time, so that the next `poll` returns it at once.
    pub fn prime(&mut self) -> Result<()> {
        if self.pending.is_none() {
            self.pending = self.read_next()?;
        }
        let Some((_, sample)) = &self.pending else {
            return Err(windows::core::Error::new(MF_E_INVALID_STREAM_DATA, "the video has no pictures"));
        };
        // Only pictures that are already on the graphics card can be shown.
        if unsafe { sample.GetBufferByIndex(0) }.and_then(|b| b.cast::<IMFDXGIBuffer>()).is_err() {
            return Err(windows::core::Error::new(MF_E_UNSUPPORTED_FORMAT, "the graphics card can't decode this kind of video"));
        }
        Ok(())
    }

    /// Call after a pause so playback resumes at the held frame instead of skipping ahead.
    pub fn reset_clock(&mut self) {
        self.clock_base = None;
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
                self.loop_offset += self.last_pts + self.frame_dur;
                self.loops += 1;
                unsafe {
                    self.reader.SetCurrentPosition(&GUID::zeroed(), &propvariant_i64(0))?;
                }
            }
        }
        Ok(None)
    }

    /// Returns the next frame once its presentation time has come.
    pub fn poll(&mut self) -> Result<Option<IMFSample>> {
        if self.pending.is_none() {
            self.pending = self.read_next()?;
        }
        let Some((pts, _)) = self.pending.as_ref() else { return Ok(None) };
        let offset = Duration::from_nanos(pts.max(&0).unsigned_abs() * 100);
        let now = Instant::now();
        let base = *self.clock_base.get_or_insert(now - offset);
        let due = base + offset;
        if now < due {
            return Ok(None);
        }
        if now.duration_since(due) > Duration::from_millis(250) {
            // Fell far behind (system stall): rebase instead of fast-forwarding.
            self.clock_base = Some(now - offset);
            self.late += 1;
        }
        Ok(self.pending.take().map(|(_, s)| s))
    }
}
