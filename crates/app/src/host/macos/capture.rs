//! Screen capture with ScreenCaptureKit: the display's frames as NV12 IOSurfaces, which go
//! straight to the encoder (no copy, no colour conversion on the CPU). Frames only arrive when
//! something on screen changed, so a still desktop costs nothing. The Mac's sound comes along
//! on the same stream.

use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyDisplayMode, CGDisplayIsBuiltin, CGDisplayMode, CGMainDisplayID,
    kCGDisplayStreamYCbCrMatrix_ITU_R_709_2,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput, SCStreamOutputType,
};

pub type OnFrame = Box<dyn Fn(&CMSampleBuffer) + Send + Sync>;

pub struct Ivars {
    on_frame: OnFrame,
    on_audio: OnFrame,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "MacbridgeStreamOutput"]
    #[ivars = Ivars]
    pub struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind == SCStreamOutputType::Screen {
                (self.ivars().on_frame)(sample);
            } else if kind == SCStreamOutputType::Audio {
                (self.ivars().on_audio)(sample);
            }
        }
    }
);

impl StreamOutput {
    fn new(on_frame: OnFrame, on_audio: OnFrame) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars { on_frame, on_audio });
        unsafe { msg_send![super(this), init] }
    }
}

pub struct Display {
    pub sc: Retained<SCDisplay>,
    pub id: CGDirectDisplayID,
    /// Size in pixels (what the panel shows) and in points (what macOS lays out).
    pub pixels: (u32, u32),
    pub points: (u32, u32),
}

fn describe(e: *mut NSError) -> String {
    match unsafe { e.as_ref() } {
        Some(e) => e.localizedDescription().to_string(),
        None => "unknown error".into(),
    }
}

const PERMISSION: &str = "Screen Recording isn't allowed. Turn it on for this app (or your terminal) in \
                          System Settings › Privacy & Security › Screen & System Audio Recording, then restart it.";

fn displays() -> Result<Vec<Retained<SCDisplay>>, String> {
    let (tx, rx) = mpsc::channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        let r = match unsafe { content.as_ref() } {
            Some(c) => Ok(unsafe { c.displays() }.to_vec()),
            None => Err(describe(error)),
        };
        let _ = tx.send(r);
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(d)) => Ok(d),
        Ok(Err(e)) => Err(format!("{PERMISSION} ({e})")),
        Err(_) => Err(PERMISSION.into()),
    }
}

fn describe_display(sc: Retained<SCDisplay>) -> Display {
    let id = unsafe { sc.displayID() };
    let points = (unsafe { sc.width() } as u32, unsafe { sc.height() } as u32);
    let mode = CGDisplayCopyDisplayMode(id);
    let pixels = (CGDisplayMode::pixel_width(mode.as_deref()) as u32, CGDisplayMode::pixel_height(mode.as_deref()) as u32);
    let pixels = if pixels.0 == 0 { points } else { pixels };
    Display { sc, id, pixels, points }
}

/// The Mac's own screen (or, on a Mac without one, the main display).
pub fn builtin_display() -> Result<Display, String> {
    let displays = displays()?;
    let main = CGMainDisplayID();
    let sc = displays
        .iter()
        .find(|d| CGDisplayIsBuiltin(unsafe { d.displayID() }))
        .or_else(|| displays.iter().find(|d| unsafe { d.displayID() } == main))
        .or(displays.first())
        .cloned()
        .ok_or("no display to capture")?;
    Ok(describe_display(sc))
}

/// A display by its ID, waiting a little for one that was just added to show up.
pub fn display_by_id(id: CGDirectDisplayID) -> Result<Display, String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(sc) = displays()?.into_iter().find(|d| unsafe { d.displayID() } == id) {
            return Ok(describe_display(sc));
        }
        if std::time::Instant::now() > deadline {
            return Err("the virtual display didn't appear".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A running capture; dropping it stops it.
pub struct Capture {
    stream: Retained<SCStream>,
    _output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    _audio_queue: DispatchRetained<DispatchQueue>,
}

// The stream is only touched to stop it, which ScreenCaptureKit allows from any thread.
unsafe impl Send for Capture {}
unsafe impl Sync for Capture {}

fn wait_for(what: &str, start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>)) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(if error.is_null() { Ok(()) } else { Err(describe(error)) });
    });
    start(&done);
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(r) => r.map_err(|e| format!("{what}: {e}")),
        Err(_) => Err(format!("{what}: no answer from ScreenCaptureKit")),
    }
}

/// Captures `display` scaled to width x height at up to `fps`, calling `on_frame` per frame on a
/// queue of its own, and `on_audio` with the Mac's sound (48 kHz stereo) on another.
pub fn start(
    display: &Display,
    width: u32,
    height: u32,
    fps: u32,
    show_cursor: bool,
    on_frame: OnFrame,
    on_audio: OnFrame,
) -> Result<Capture, String> {
    unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display.sc, &NSArray::new());
        let config = SCStreamConfiguration::new();
        config.setWidth(width as usize);
        config.setHeight(height as usize);
        config.setMinimumFrameInterval(CMTime::new(1, fps.max(1) as i32));
        config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        config.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
        // One more than the minimum: the encoder keeps the last frame for keyframe requests.
        config.setQueueDepth(4);
        config.setShowsCursor(show_cursor);
        config.setCapturesAudio(true);
        config.setSampleRate(proto::audio::SAMPLE_RATE as _);
        config.setChannelCount(proto::audio::CHANNELS as _);
        // Not our own sound (there is none, but never echo).
        config.setExcludesCurrentProcessAudio(true);

        let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, None);
        let output = StreamOutput::new(on_frame, on_audio);
        let queue = DispatchQueue::new("deskbridge.capture", DispatchQueueAttr::SERIAL);
        let audio_queue = DispatchQueue::new("deskbridge.audio", DispatchQueueAttr::SERIAL);
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                Some(&queue),
            )
            .map_err(|e| format!("capture output: {}", e.localizedDescription()))?;
        if let Err(e) = stream.addStreamOutput_type_sampleHandlerQueue_error(
            ProtocolObject::from_ref(&*output),
            SCStreamOutputType::Audio,
            Some(&audio_queue),
        ) {
            eprintln!("no sound: {}", e.localizedDescription());
        }
        wait_for("starting capture", |done| stream.startCaptureWithCompletionHandler(Some(done)))
            .map_err(|e| if e.contains("declined") || e.contains("TCC") { PERMISSION.to_string() } else { e })?;
        Ok(Capture { stream, _output: output, _queue: queue, _audio_queue: audio_queue })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = wait_for("stopping capture", |done| unsafe { self.stream.stopCaptureWithCompletionHandler(Some(done)) });
    }
}

/// Whether macOS lets this app record the screen (and the sound with it).
pub fn allowed() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

/// Asks for it: macOS shows its prompt the first time, after that System Settings.
pub fn request() {
    let _ = objc2_core_graphics::CGRequestScreenCaptureAccess();
}
