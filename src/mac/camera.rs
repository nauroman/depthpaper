//! Webcam capture through AVFoundation. Pictures stay in memory and are never stored.

use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureCenterStageControlMode, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceDiscoverySession,
    AVCaptureDeviceFormat, AVCaptureDeviceInput, AVCaptureDevicePosition, AVCaptureDeviceTypeBuiltInWideAngleCamera,
    AVCaptureDeviceTypeExternal, AVCaptureOutput, AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVFrameRateRange, AVMediaType, AVMediaTypeVideo,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMClock, CMSampleBuffer, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
    kCVReturnSuccess,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSString};

use crate::face::Frame;

/// macOS does not let the program use the camera.
#[derive(Debug)]
struct Blocked;

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("macOS does not allow DepthPaper to use the camera")
    }
}

impl std::error::Error for Blocked {}

/// Whether macOS refuses the camera to this program.
pub fn refused(e: &anyhow::Error) -> bool {
    e.is::<Blocked>()
}

struct Picture {
    buffer: CFRetained<CVPixelBuffer>,
    /// When it was taken, in seconds of the session's clock.
    taken: f64,
}

// SAFETY: Core Video buffers may be used from any thread; this one has a single owner.
unsafe impl Send for Picture {}

/// The newest picture. An older one nobody has fetched is replaced.
#[derive(Default)]
struct Latest {
    slot: Mutex<(Option<Picture>, u32)>,
    came: Condvar,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[name = "DepthPaperPictures"]
    #[ivars = Arc<Latest>]
    struct Pictures;

    unsafe impl NSObjectProtocol for Pictures {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Pictures {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        unsafe fn came(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            let (buffer, taken) = unsafe { (sample.image_buffer(), sample.presentation_time_stamp().seconds()) };
            if let Some(buffer) = buffer {
                let mut slot = self.ivars().slot.lock().unwrap();
                if slot.0.replace(Picture { buffer, taken }).is_some() {
                    slot.1 += 1;
                }
                self.ivars().came.notify_one();
            }
        }
    }
);

pub struct Camera {
    session: Retained<AVCaptureSession>,
    device: Retained<AVCaptureDevice>,
    clock: CFRetained<CMClock>,
    latest: Arc<Latest>,
    /// The output does not keep it alive.
    _pictures: Retained<Pictures>,
    _queue: DispatchRetained<DispatchQueue>,
    heard: Instant,
    pub name: String,
    pub w: usize,
    pub h: usize,
    pub fps: f32,
    /// Pictures skipped because a newer one was already waiting.
    pub skipped: u32,
}

/// Prepares the calling thread; every thread that uses a camera calls this once.
pub fn init_thread() -> Result<()> {
    crate::desktop::urgent();
    Ok(())
}

fn video() -> &'static AVMediaType {
    unsafe { AVMediaTypeVideo }.expect("macOS knows videos")
}

/// Asks the user if macOS has not yet done so, and waits for the answer.
fn allowed() -> bool {
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video()) };
    if status != AVAuthorizationStatus::NotDetermined {
        return status == AVAuthorizationStatus::Authorized;
    }
    let (tx, rx) = mpsc::channel();
    let answer = RcBlock::new(move |yes: Bool| {
        let _ = tx.send(yes.as_bool());
    });
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video(), &answer) };
    rx.recv().unwrap_or(false)
}

/// The cameras in the order of preference: the Mac's own first, an iPhone last, because macOS
/// would switch it on although it is lying somewhere.
fn devices() -> Vec<Retained<AVCaptureDevice>> {
    unsafe {
        let kinds = NSArray::from_slice(&[AVCaptureDeviceTypeBuiltInWideAngleCamera, AVCaptureDeviceTypeExternal]);
        let found = AVCaptureDeviceDiscoverySession::discoverySessionWithDeviceTypes_mediaType_position(
            &kinds,
            Some(video()),
            AVCaptureDevicePosition::Unspecified,
        );
        let mut all: Vec<_> = found.devices().iter().collect();
        all.sort_by_key(|d| {
            let name = d.localizedName().to_string().to_lowercase();
            let built_in = &*d.deviceType() == AVCaptureDeviceTypeBuiltInWideAngleCamera;
            (d.isContinuityCamera(), name.contains("virtual"), !built_in)
        });
        all
    }
}

fn name(d: &AVCaptureDevice) -> String {
    unsafe { d.localizedName() }.to_string()
}

pub fn list() -> Result<Vec<String>> {
    Ok(devices().iter().map(|d| name(d)).collect())
}

/// Width, height and the fastest rate of a video mode.
fn mode(f: &AVCaptureDeviceFormat) -> Option<(i32, i32, Retained<AVFrameRateRange>)> {
    unsafe {
        let size = CMVideoFormatDescriptionGetDimensions(&f.formatDescription());
        let ranges = f.videoSupportedFrameRateRanges();
        let best = ranges.iter().max_by(|a, b| a.maxFrameRate().total_cmp(&b.maxFrameRate()))?;
        Some((size.width, size.height, best))
    }
}

/// All video modes of a camera as text, for diagnostics.
pub fn modes(want: Option<&str>) -> Result<Vec<String>> {
    let d = choose(want)?;
    let all = unsafe { d.formats() };
    Ok(all
        .iter()
        .filter_map(|f| mode(&f))
        .map(|(w, h, r)| format!("{w}x{h} up to {:.0} fps, value {:.0}", unsafe { r.maxFrameRate() }, value(w, h, unsafe { r.maxFrameRate() })))
        .collect())
}

/// Smoothness needs frame rate first, then enough pixels on the iris. More than 1440 lines only
/// cost time. A square picture is a cut-out of the wide one and shows less.
fn value(w: i32, h: i32, fps: f64) -> f64 {
    let lines = h as f64;
    let square = if (w as f64) < 1.4 * lines { 1000.0 } else { 0.0 };
    fps.min(60.0) * 40.0 + lines.min(1440.0) - (lines - 1440.0).max(0.0) * 0.5 - square
}

/// The camera whose name contains `want`, or the first real one.
fn choose(want: Option<&str>) -> Result<Retained<AVCaptureDevice>> {
    let mut found = devices();
    ensure!(!found.is_empty(), "no camera is connected");
    let pick = match want {
        Some(w) => found
            .iter()
            .position(|d| name(d).to_lowercase().contains(&w.to_lowercase()))
            .with_context(|| format!("camera \"{w}\" is not connected"))?,
        None => 0,
    };
    Ok(found.swap_remove(pick))
}

impl Camera {
    /// Opens the camera whose name contains `want`, or the first real one.
    pub fn open(want: Option<&str>) -> Result<Self> {
        if !allowed() {
            return Err(Blocked.into());
        }
        autoreleasepool(|_| unsafe { Self::start(choose(want)?) })
    }

    unsafe fn start(device: Retained<AVCaptureDevice>) -> Result<Self> {
        unsafe {
            let name = name(&device);
            // Center Stage would keep the face in the middle of the picture by moving the
            // picture: exactly the movement that is to be measured.
            AVCaptureDevice::setCenterStageControlMode(AVCaptureCenterStageControlMode::App);
            AVCaptureDevice::setCenterStageEnabled(false);

            let why = |e: Retained<objc2_foundation::NSError>| anyhow!("cannot open {name}: {}", e.localizedDescription());
            let session = AVCaptureSession::new();
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(why)?;
            ensure!(session.canAddInput(&input), "{name} cannot be used");
            session.addInput(&input);

            let output = AVCaptureVideoDataOutput::new();
            let layout = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
            let key: &NSString = kCVPixelBufferPixelFormatTypeKey.as_ref();
            let settings: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(&[key], &[layout.as_ref()]);
            output.setVideoSettings(Some(&settings));
            output.setAlwaysDiscardsLateVideoFrames(true);
            let latest = Arc::new(Latest::default());
            let pictures: Retained<Pictures> = {
                let this = Pictures::alloc().set_ivars(latest.clone());
                msg_send![super(this), init]
            };
            let queue = DispatchQueue::new("DepthPaper camera", DispatchQueueAttr::SERIAL);
            output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*pictures)), Some(&queue));
            ensure!(session.canAddOutput(&output), "{name} delivers no pictures to programs");
            session.addOutput(&output);
            if let Some(c) = output.connectionWithMediaType(video()) {
                if c.isVideoMirroringSupported() {
                    c.setAutomaticallyAdjustsVideoMirroring(false);
                    c.setVideoMirrored(false);
                }
            }

            let formats = device.formats();
            let best = formats
                .iter()
                .filter_map(|f| mode(&f).map(|m| (value(m.0, m.1, m.2.maxFrameRate()), f, m.2)))
                .max_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, format, rate)) = best else { bail!("{name} offers no suitable video mode") };
            // The session chooses a mode of its own unless it starts while the device is locked.
            device.lockForConfiguration().map_err(why)?;
            device.setActiveFormat(&format);
            device.setActiveVideoMinFrameDuration(rate.minFrameDuration());
            device.setActiveVideoMaxFrameDuration(rate.minFrameDuration());
            session.startRunning();
            device.unlockForConfiguration();

            let mut c = Self {
                clock: session.synchronizationClock().map_or_else(|| CMClock::host_time_clock(), Into::into),
                session,
                device,
                latest,
                _pictures: pictures,
                _queue: queue,
                heard: Instant::now(),
                name,
                w: 0,
                h: 0,
                fps: rate.maxFrameRate() as f32,
                skipped: 0,
            };
            // Only a picture tells its real size.
            for _ in 0..10 {
                if let Some((w, h)) = c.next(|f| (f.w, f.h))? {
                    (c.w, c.h, c.skipped) = (w, h, 0);
                    return Ok(c);
                }
            }
            bail!("{} delivers no pictures", c.name)
        }
    }

    /// Waits for the next picture and hands it to `f`. Returns `None` when there was no picture.
    pub fn next<T>(&mut self, f: impl FnOnce(&Frame) -> T) -> Result<Option<T>> {
        let picture = {
            let slot = self.latest.slot.lock().unwrap();
            let (mut slot, _) =
                self.latest.came.wait_timeout_while(slot, Duration::from_millis(500), |s| s.0.is_none()).unwrap();
            self.skipped = slot.1;
            slot.0.take()
        };
        let Some(p) = picture else {
            // After the computer has slept or the camera was unplugged only a new start helps.
            let gone = unsafe { !self.device.isConnected() || !self.session.isRunning() };
            ensure!(!gone && self.heard.elapsed() < Duration::from_secs(8), "the camera stopped");
            return Ok(None);
        };
        self.heard = Instant::now();
        let now = unsafe { self.clock.time().seconds() };
        let age = Some(now - p.taken).filter(|a| (0.0..5.0).contains(a));
        with_pixels(&p.buffer, age, f).map(Some)
    }
}

/// Hands the pixels of a buffer to `f` without copying them, if that is possible.
fn with_pixels<T>(b: &CVPixelBuffer, age: Option<f64>, f: impl FnOnce(&Frame) -> T) -> Result<T> {
    ensure!(
        CVPixelBufferGetPixelFormatType(b) == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        "unsupported picture layout"
    );
    unsafe {
        let read_only = CVPixelBufferLockFlags::ReadOnly;
        ensure!(CVPixelBufferLockBaseAddress(b, read_only) == kCVReturnSuccess, "the picture cannot be read");
        let (w, h) = (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b));
        let plane = |i: usize, rows: usize| {
            let (at, stride) = (CVPixelBufferGetBaseAddressOfPlane(b, i), CVPixelBufferGetBytesPerRowOfPlane(b, i));
            (!at.is_null() && stride >= w).then(|| (std::slice::from_raw_parts(at as *const u8, stride * rows), stride))
        };
        let out = match (plane(0, h), plane(1, h / 2)) {
            (Some((y, stride)), Some((uv, other))) => {
                let same: Vec<u8>;
                let uv = if other == stride {
                    uv
                } else {
                    same = restride(uv, other, stride, w);
                    &same
                };
                Ok(f(&Frame { w, h, stride, y, uv, age }))
            }
            _ => Err(anyhow!("unsupported picture layout")),
        };
        CVPixelBufferUnlockBaseAddress(b, read_only);
        out
    }
}

/// The same rows with another distance between them.
fn restride(d: &[u8], from: usize, to: usize, w: usize) -> Vec<u8> {
    let mut out = vec![0; d.len() / from * to];
    for (a, b) in d.chunks_exact(from).zip(out.chunks_exact_mut(to)) {
        b[..w].copy_from_slice(&a[..w]);
    }
    out
}

impl Drop for Camera {
    fn drop(&mut self) {
        // Turns the camera light off right away.
        unsafe { self.session.stopRunning() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_a_smooth_wide_picture() {
        assert!(value(1280, 720, 60.0) > value(1920, 1080, 30.0));
        assert!(value(1920, 1080, 30.0) > value(1280, 720, 30.0));
        assert!(value(1920, 1080, 30.0) > value(1552, 1552, 30.0));
        assert!(value(2560, 1440, 30.0) > value(3840, 2160, 30.0));
    }

    #[test]
    fn rows_move_together_with_their_distance() {
        let d = [1, 2, 9, 9, 3, 4, 9, 9];
        assert_eq!(restride(&d, 4, 3, 2), [1, 2, 0, 3, 4, 0]);
        assert_eq!(restride(&d, 4, 6, 2), [1, 2, 0, 0, 0, 0, 3, 4, 0, 0, 0, 0]);
    }
}
