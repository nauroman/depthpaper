//! Webcam capture through Media Foundation. Pictures stay in memory and are never stored.

use anyhow::{Context, Result, bail, ensure};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::PWSTR;

use crate::face::Frame;

pub struct Camera {
    reader: IMFSourceReader,
    source: IMFMediaSource,
    pub name: String,
    pub w: usize,
    pub h: usize,
    pub fps: f32,
    stride: usize,
    /// Age in seconds of a picture that did not have to wait in a queue.
    fresh: f64,
    /// Pictures skipped because a newer one was already waiting.
    pub skipped: u32,
}

/// Seconds since the camera took the picture. Both clocks count 100 ns ticks of the same timer.
fn age(sample: &IMFSample) -> Option<f64> {
    unsafe {
        let t = sample.GetUINT64(&MFSampleExtension_DeviceTimestamp).ok()?;
        let a = (MFGetSystemTime() - t as i64) as f64 * 1e-7;
        (0.0..5.0).contains(&a).then_some(a)
    }
}

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

fn pair(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// Prepares the calling thread; every thread that uses a camera calls this once.
pub fn init_thread() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_LITE).context("Media Foundation is not available")?;
    }
    Ok(())
}

fn devices() -> Result<Vec<(String, IMFActivate)>> {
    unsafe {
        let mut attr = None;
        MFCreateAttributes(&mut attr, 1)?;
        let attr = attr.context("no attribute store")?;
        attr.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut list = std::ptr::null_mut();
        let mut n = 0;
        MFEnumDeviceSources(&attr, &mut list, &mut n)?;
        let mut out = vec![];
        for i in 0..n as usize {
            if let Some(a) = (*list.add(i)).take() {
                let mut name = PWSTR::null();
                let mut len = 0;
                a.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut len)?;
                out.push((name.to_string().unwrap_or_default(), a));
                CoTaskMemFree(Some(name.0 as *const _));
            }
        }
        CoTaskMemFree(Some(list as *const _));
        Ok(out)
    }
}

pub fn list() -> Result<Vec<String>> {
    Ok(devices()?.into_iter().map(|d| d.0).collect())
}

/// All video modes of a camera as text, for diagnostics.
pub fn modes(want: Option<&str>) -> Result<Vec<String>> {
    let (name, activate) = choose(want)?;
    unsafe {
        let source: IMFMediaSource = activate.ActivateObject().with_context(|| format!("cannot open {name}"))?;
        let reader = MFCreateSourceReaderFromMediaSource(&source, None)?;
        let mut out = vec![];
        for i in 0.. {
            let t = match reader.GetNativeMediaType(STREAM, i) {
                Ok(t) => t,
                Err(e) => {
                    out.push(format!("end of list after {i}: {e}"));
                    break;
                }
            };
            let sub = t.GetGUID(&MF_MT_SUBTYPE).map(|g| g.data1.to_le_bytes()).unwrap_or_default();
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE).map(pair);
            let rate = t.GetUINT64(&MF_MT_FRAME_RATE).map(pair);
            out.push(format!("{} {size:?} {rate:?}", String::from_utf8_lossy(&sub)));
        }
        let _ = source.Shutdown();
        Ok(out)
    }
}

/// The camera whose name contains `want`, or the first real one.
fn choose(want: Option<&str>) -> Result<(String, IMFActivate)> {
    let mut found = devices()?;
    ensure!(!found.is_empty(), "no camera is connected");
    let pick = match want {
        Some(w) => found
            .iter()
            .position(|d| d.0.to_lowercase().contains(&w.to_lowercase()))
            .with_context(|| format!("camera \"{w}\" is not connected"))?,
        None => found.iter().position(|d| !d.0.to_lowercase().contains("virtual")).unwrap_or(0),
    };
    Ok(found.swap_remove(pick))
}

impl Camera {
    /// Opens the camera whose name contains `want`, or the first real one.
    pub fn open(want: Option<&str>) -> Result<Self> {
        let (name, activate) = choose(want)?;
        unsafe {
            let source: IMFMediaSource = activate.ActivateObject().with_context(|| format!("cannot open {name}"))?;
            let mut attr = None;
            MFCreateAttributes(&mut attr, 2)?;
            let attr = attr.context("no attribute store")?;
            attr.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            attr.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attr)?;

            // Smoothness needs frame rate first, then enough pixels on the iris. More than
            // 1440 lines only cost USB bandwidth. Some cameras offer a single mode.
            let mut best: Option<(f64, IMFMediaType)> = None;
            for i in 0.. {
                let Ok(t) = reader.GetNativeMediaType(STREAM, i) else { break };
                let (Ok(size), Ok(rate)) = (t.GetUINT64(&MF_MT_FRAME_SIZE), t.GetUINT64(&MF_MT_FRAME_RATE)) else {
                    continue;
                };
                let ((w, h), (num, den)) = (pair(size), pair(rate));
                let fps = num as f64 / den.max(1) as f64;
                if w == 0 || h == 0 {
                    continue;
                }
                let lines = h as f64;
                let score = fps.min(60.0) * 40.0 + lines.min(1440.0) - (lines - 1440.0).max(0.0) * 0.5;
                if best.as_ref().is_none_or(|b| score > b.0) {
                    best = Some((score, t));
                }
            }
            let Some((_, native)) = best else { bail!("{name} offers no suitable video mode") };
            reader.SetCurrentMediaType(STREAM, None, &native)?;

            let want = MFCreateMediaType()?;
            want.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            want.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(STREAM, None, &want).context("camera cannot deliver NV12")?;
            let got = reader.GetCurrentMediaType(STREAM)?;
            let (w, h) = pair(got.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let (num, den) = pair(got.GetUINT64(&MF_MT_FRAME_RATE)?);
            let stride = got.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32, |s| s as i32);
            ensure!(stride >= w as i32, "unsupported picture layout");
            Ok(Self {
                reader,
                source,
                name,
                w: w as usize,
                h: h as usize,
                fps: num as f32 / den.max(1) as f32,
                stride: stride as usize,
                fresh: f64::MAX,
                skipped: 0,
            })
        }
    }

    /// Waits for the next picture and hands it to `f`. Returns `None` when there was no picture.
    pub fn next<T>(&mut self, f: impl FnOnce(&Frame) -> T) -> Result<Option<T>> {
        unsafe {
            let mut tries = 0;
            let sample = loop {
                let (mut flags, mut sample) = (0u32, None);
                let asked = std::time::Instant::now();
                self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
                    bail!("the camera stopped");
                }
                let Some(sample) = sample else { return Ok(None) };
                let Some(a) = age(&sample) else { break sample };
                self.fresh = (self.fresh + 0.00005).min(a);
                // Pictures pile up when analysing them takes about as long as the camera needs
                // for the next one. This one came at once and is old: a newer one is waiting.
                let queued = asked.elapsed().as_secs_f64() < 0.004;
                if !queued || a < self.fresh + 0.7 / self.fps as f64 || tries >= 30 {
                    break sample;
                }
                tries += 1;
                self.skipped += 1;
            };
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let bytes = std::slice::from_raw_parts(data, len as usize);
            let age = age(&sample);
            // Some drivers pad the picture height, which moves the colour plane down.
            let rows = (len as usize / self.stride) * 2 / 3;
            let out = if rows >= self.h {
                let (y, uv) = bytes.split_at(self.stride * rows);
                Some(f(&Frame { w: self.w, h: self.h, stride: self.stride, y, uv, age }))
            } else {
                None
            };
            buffer.Unlock()?;
            Ok(out)
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // Turns the camera light off right away.
        unsafe {
            let _ = self.source.Shutdown();
        }
    }
}
