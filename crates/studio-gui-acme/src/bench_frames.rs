//! `pixel-studio-next --bench-frames`: measures whole frames of the real application in a
//! real window on the real renderer, prints JSON and closes by itself.
//!
//! The wrapper drives [`App`] through the same platform callbacks as a user would, from a
//! script; real input to the window is ignored. AcmeUI drains window requests right after
//! it rendered and presented a frame, so the time from the end of `frame` to that call is
//! the render + submit + present time, including any wait for a free swapchain image.
//!
//! Vsync (AcmeUI always uses `Fifo`) hides the cost in back-to-back frames, so each workload
//! runs twice: `continuous` (next frame requested immediately; shows the real frame rate)
//! and `paced` (one frame every 40 ms, longer than two 60 Hz refreshes, so the swapchain is
//! empty and presenting does not block; shows the real CPU cost).

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use acme_core::Scene;
use acme_platform::{
    Application, FrameContext, PlatformEvent, RenderBackendPreference, WindowConfig, WindowId,
    WindowRequest,
};
use image::{DynamicImage, Rgba, RgbaImage};
use studio_gui_acme::app::App;
use studio_gui_acme::contracts::ViewTransform;
use studio_gui_acme::host::NativeHost;
use studio_gui_acme::view::{STATUS_HEIGHT, TOOLBAR_HEIGHT};

const DOC: (u32, u32) = (4000, 3000);
/// Toolbar, status bar and the two separators, in logical pixels.
const CHROME_HEIGHT: f32 = TOOLBAR_HEIGHT + STATUS_HEIGHT + 2.0;
const PACE: Duration = Duration::from_millis(40);
/// Pointer moves per frame, like a 480 Hz mouse at 60 Hz.
const MOVES_PER_FRAME: usize = 8;
const REFRESH_60: f64 = 1000.0 / 60.0;
const WARMUP_FRAMES: usize = 30;
/// Hard stop, counted from the first frame.
const WATCHDOG: Duration = Duration::from_secs(70);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Work {
    StrokeFit,
    StrokeActual,
    Pan,
    Zoom,
}

struct Phase {
    name: &'static str,
    work: Work,
    paced: bool,
    frames: usize,
}

const fn phase(name: &'static str, work: Work, paced: bool, frames: usize) -> Phase {
    Phase {
        name,
        work,
        paced,
        frames,
    }
}

const PHASES: [Phase; 8] = [
    phase("stroke_fit/continuous", Work::StrokeFit, false, 600),
    phase("stroke_100pct/continuous", Work::StrokeActual, false, 600),
    phase("pan/continuous", Work::Pan, false, 240),
    phase("zoom/continuous", Work::Zoom, false, 240),
    phase("stroke_fit/paced", Work::StrokeFit, true, 150),
    phase("stroke_100pct/paced", Work::StrokeActual, true, 150),
    phase("pan/paced", Work::Pan, true, 100),
    phase("zoom/paced", Work::Zoom, true, 100),
];

/// Milliseconds of one frame.
#[derive(Clone, Copy, Default)]
struct Sample {
    events: f64,
    built: f64,
    chrome: f64,
    canvas: f64,
    render: f64,
    whole: f64,
    interval: Option<f64>,
    upload_bytes: u64,
}

struct PhaseResult {
    name: &'static str,
    samples: Vec<Sample>,
    /// Pointer-down event (takes the undo snapshot), strokes only.
    press_ms: Option<f64>,
    chrome_builds: u64,
}

#[derive(Default)]
struct Report {
    scale: f32,
    window: (u32, u32),
    canvas: (u32, u32),
    phases: Vec<PhaseResult>,
    watchdog: bool,
    complete: bool,
    foreground_restored: bool,
}

struct Pending {
    start: Instant,
    built: Instant,
    sample: Sample,
}

struct BenchApp {
    app: App,
    size: (f64, f64),
    cpu: bool,
    report: Rc<RefCell<Report>>,
    warmup: usize,
    phase: usize,
    step: usize,
    samples: Vec<Sample>,
    press_ms: Option<f64>,
    builds_before: u64,
    pending: Option<Pending>,
    last_present: Option<Instant>,
    started: Option<Instant>,
    pointer: (f32, f32),
    done: bool,
    foreground: usize,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

impl BenchApp {
    fn phase_frames(&self, phase: &Phase) -> usize {
        // The software renderer is far slower; keep the run short.
        if self.cpu {
            phase.frames / 5
        } else {
            phase.frames
        }
    }

    fn canvas(&self) -> (f32, f32, f32, f32) {
        let r = self.app.canvas_rect();
        (
            r.origin.x.get(),
            r.origin.y.get(),
            r.size.width.get(),
            r.size.height.get(),
        )
    }

    /// Looping stroke position inside the visible part of the document.
    fn stroke_point(&self, i: usize) -> (f32, f32) {
        let (x, y, w, h) = self.canvas();
        let v = self.app.model.view;
        let span = |origin: f32, len: f32, pan: f32, doc: u32| {
            let lo = pan.max(0.0);
            let hi = (pan + doc as f32 * v.zoom).min(len);
            (origin + (lo + hi) / 2.0, (hi - lo) * 0.45)
        };
        let (cx, rx) = span(x, w, v.pan.0, DOC.0);
        let (cy, ry) = span(y, h, v.pan.1, DOC.1);
        let t = i as f32 / MOVES_PER_FRAME as f32 * 40.0 / w;
        (cx + rx * (t * 2.3).sin(), cy + ry * (t * 3.1).cos())
    }

    fn button(&mut self, button: u16, pressed: bool) {
        let (x, y) = self.pointer;
        self.app.event(PlatformEvent::PointerButton {
            window: WindowId(0),
            pressed,
            x,
            y,
            button,
            pointer: 0,
            shift: false,
            ctrl: false,
            alt: false,
        });
    }

    fn move_to(&mut self, p: (f32, f32)) {
        self.pointer = p;
        self.app.event(PlatformEvent::PointerMoved {
            window: WindowId(0),
            x: p.0,
            y: p.1,
        });
    }

    /// Puts the view and the pointer where `work` starts. Not measured.
    fn begin_phase(&mut self, work: Work) {
        let (x, y, w, h) = self.canvas();
        self.app.model.view = match work {
            Work::StrokeFit => ViewTransform::fit(DOC, (w, h)),
            _ => {
                // 100 % means one document pixel per physical pixel.
                let zoom = 1.0 / self.report.borrow().scale;
                ViewTransform {
                    zoom,
                    pan: (
                        ((w - DOC.0 as f32 * zoom) / 2.0).round(),
                        ((h - DOC.1 as f32 * zoom) / 2.0).round(),
                    ),
                }
            }
        };
        self.builds_before = self.app.chrome_builds();
        self.pointer = match work {
            Work::StrokeFit | Work::StrokeActual => self.stroke_point(0),
            _ => (x + w / 2.0, y + h / 2.0),
        };
        self.app.take_window_requests(WindowId(0));
    }

    /// The input of one frame.
    fn step(&mut self, work: Work) {
        match work {
            Work::StrokeFit | Work::StrokeActual => {
                if self.step == 0 {
                    let start = Instant::now();
                    self.button(0, true);
                    self.press_ms = Some(ms(start.elapsed()));
                }
                for k in 0..MOVES_PER_FRAME {
                    let p = self.stroke_point(self.step * MOVES_PER_FRAME + k);
                    self.move_to(p);
                }
            }
            Work::Pan => {
                if self.step == 0 {
                    self.button(2, true);
                }
                // Out and back again every 40 frames.
                let sign = if (self.step / 20).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                for _ in 0..MOVES_PER_FRAME {
                    let p = self.pointer;
                    self.move_to((p.0 + 2.5 * sign, p.1 + 1.25 * sign));
                }
            }
            Work::Zoom => {
                let (x, y) = self.pointer;
                let inward = (self.step / 12).is_multiple_of(2);
                self.app.event(PlatformEvent::Scroll {
                    window: WindowId(0),
                    delta_x: 0.0,
                    delta_y: if inward { 32.0 } else { -32.0 },
                    lines: true,
                    x,
                    y,
                    shift: false,
                    ctrl: true,
                    alt: false,
                    meta: false,
                });
            }
        }
    }

    fn end_phase(&mut self) {
        let phase = &PHASES[self.phase];
        match phase.work {
            Work::StrokeFit | Work::StrokeActual => self.button(0, false),
            Work::Pan => self.button(2, false),
            Work::Zoom => {}
        }
        self.report.borrow_mut().phases.push(PhaseResult {
            name: phase.name,
            samples: std::mem::take(&mut self.samples),
            press_ms: self.press_ms.take(),
            chrome_builds: self.app.chrome_builds() - self.builds_before,
        });
        self.phase += 1;
        self.step = 0;
        self.last_present = None;
    }

    /// Called when the platform finished rendering and presenting the pending frame.
    fn presented(&mut self, pending: Pending) -> Vec<WindowRequest> {
        let now = Instant::now();
        let mut sample = pending.sample;
        sample.render = ms(now - pending.built);
        sample.whole = ms(now - pending.start);
        sample.interval = self.last_present.map(|last| ms(now - last));
        self.last_present = Some(now);
        let overdue = self.started.is_some_and(|s| s.elapsed() > WATCHDOG);
        if self.warmup > 0 {
            self.warmup -= 1;
        } else if self.phase < PHASES.len() {
            self.samples.push(sample);
            self.step += 1;
            if self.step >= self.phase_frames(&PHASES[self.phase]) || overdue {
                self.end_phase();
            }
        }
        let complete = self.phase >= PHASES.len();
        if complete || overdue {
            self.done = true;
            let mut report = self.report.borrow_mut();
            report.complete = complete;
            report.watchdog = overdue && !complete;
            return vec![WindowRequest::Close];
        }
        if self.paced() {
            Vec::new()
        } else {
            vec![WindowRequest::RequestRedraw]
        }
    }

    fn paced(&self) -> bool {
        self.warmup == 0 && PHASES.get(self.phase).is_some_and(|p| p.paced)
    }
}

impl Application for BenchApp {
    fn window_config(&self) -> WindowConfig {
        WindowConfig {
            title: "Pixel Studio frame benchmark".into(),
            width: self.size.0,
            height: self.size.1,
            // Windows limits a window to the screen size unless its minimum is larger.
            min_width: Some(self.size.0),
            min_height: Some(self.size.1),
            position: Some((0.0, 0.0)),
            decorations: false,
            undecorated_shadow: false,
        }
    }

    fn render_backend(&self) -> RenderBackendPreference {
        if self.cpu {
            RenderBackendPreference::Cpu
        } else {
            RenderBackendPreference::Gpu
        }
    }

    /// Real input is ignored; only the size matters.
    fn event(&mut self, event: PlatformEvent) -> bool {
        match event {
            PlatformEvent::Resized { .. } => self.app.event(event),
            _ => false,
        }
    }

    fn on_gpu_recovered(&mut self, window: WindowId) {
        self.app.on_gpu_recovered(window);
    }

    fn take_window_requests(&mut self, _window: WindowId) -> Vec<WindowRequest> {
        self.app.take_window_requests(WindowId(0));
        match self.pending.take() {
            Some(pending) => self.presented(pending),
            None => Vec::new(),
        }
    }

    fn background_poll_interval(&self) -> Option<Duration> {
        (self.paced() && !self.done).then_some(PACE)
    }

    fn background_tick(&mut self) -> bool {
        self.paced()
    }

    fn frame(&mut self, context: FrameContext) -> Scene {
        if self.started.is_none() {
            self.started = Some(Instant::now());
            let restored = win::yield_input(self.foreground);
            self.report.borrow_mut().foreground_restored = restored;
        }
        if self.warmup > 0 {
            let scene = self.app.frame(context.clone());
            let scale = context.scale_factor;
            let (_, _, w, h) = self.canvas();
            let px = |v: f32| (v * scale).round() as u32;
            let mut report = self.report.borrow_mut();
            report.scale = scale;
            report.window = (px(context.logical_width), px(context.logical_height));
            report.canvas = (px(w), px(h));
            drop(report);
            let now = Instant::now();
            self.pending = Some(Pending {
                start: now,
                built: now,
                sample: Sample::default(),
            });
            return scene;
        }
        let work = PHASES[self.phase.min(PHASES.len() - 1)].work;
        if self.step == 0 {
            self.begin_phase(work);
        }
        let start = Instant::now();
        if !self.done {
            self.step(work);
        }
        let events = ms(start.elapsed());
        let scene = self.app.frame(context);
        let built = Instant::now();
        let stats = self.app.frame_stats();
        self.pending = Some(Pending {
            start,
            built,
            sample: Sample {
                events,
                built: ms(built - start),
                chrome: ms(stats.chrome),
                canvas: ms(stats.canvas),
                upload_bytes: stats.paint.upload_bytes,
                ..Sample::default()
            },
        });
        scene
    }
}

/// p50, p95, p99 and max as JSON (nearest rank).
fn stats(values: impl Iterator<Item = f64>) -> String {
    let mut v: Vec<f64> = values.collect();
    if v.is_empty() {
        return "null".into();
    }
    v.sort_by(f64::total_cmp);
    let at = |p: f64| v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
    format!(
        "{{\"p50\": {:.3}, \"p95\": {:.3}, \"p99\": {:.3}, \"max\": {:.3}}}",
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.0)
    )
}

fn escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '"' | '\\' => vec!['\\', c],
            c if c.is_control() => vec![' '],
            c => vec![c],
        })
        .collect()
}

fn phase_json(p: &PhaseResult) -> String {
    let col = |f: fn(&Sample) -> f64| stats(p.samples.iter().map(f));
    let intervals: Vec<f64> = p.samples.iter().filter_map(|s| s.interval).collect();
    let dropped: u64 = if p.name.ends_with("/continuous") {
        intervals
            .iter()
            .map(|i| ((i / REFRESH_60).round() as u64).saturating_sub(1))
            .sum()
    } else {
        0
    };
    let press = p.press_ms.map_or("null".into(), |v| format!("{v:.3}"));
    let upload = p.samples.iter().map(|s| s.upload_bytes).max().unwrap_or(0);
    let uploads = p.samples.iter().filter(|s| s.upload_bytes > 0).count();
    [
        format!("    \"name\": \"{}\"", p.name),
        format!("    \"frames\": {}", p.samples.len()),
        format!("    \"input_events_ms\": {}", col(|s| s.events)),
        format!("    \"event_to_frame_built_ms\": {}", col(|s| s.built)),
        format!("    \"chrome_ms\": {}", col(|s| s.chrome)),
        format!("    \"canvas_paint_ms\": {}", col(|s| s.canvas)),
        format!("    \"render_submit_present_ms\": {}", col(|s| s.render)),
        format!("    \"whole_frame_ms\": {}", col(|s| s.whole)),
        format!(
            "    \"present_interval_ms\": {}",
            stats(intervals.into_iter())
        ),
        format!("    \"dropped_at_60hz\": {dropped}"),
        format!("    \"stroke_press_ms\": {press}"),
        format!("    \"chrome_rebuilds\": {}", p.chrome_builds),
        format!("    \"frames_with_image_upload\": {uploads}"),
        format!("    \"max_image_upload_bytes\": {upload}"),
    ]
    .join(",\n")
}

fn report_json(report: &Report, cpu: bool, requested: (u32, u32)) -> String {
    let phases: Vec<String> = report
        .phases
        .iter()
        .map(|p| format!("  {{\n{}\n  }}", phase_json(p)))
        .collect();
    let (adapter, present) = if cpu {
        ("software renderer (softbuffer)".into(), "none")
    } else {
        (adapter_info(), "Fifo (fixed by acme-render-wgpu)")
    };
    let (display, hz) = win::display();
    [
        "{".to_owned(),
        format!("\"complete\": {},", report.complete),
        format!("\"stopped_by_watchdog\": {},", report.watchdog),
        format!("\"adapter\": \"{}\",", escape(&adapter)),
        format!("\"present_mode\": \"{present}\","),
        format!("\"display\": \"{}x{} @ {hz} Hz\",", display.0, display.1),
        format!("\"scale_factor\": {},", report.scale),
        format!(
            "\"window_physical\": \"{}x{}\",",
            report.window.0, report.window.1
        ),
        format!("\"canvas_requested\": \"{}x{}\",", requested.0, requested.1),
        format!(
            "\"canvas_physical\": \"{}x{}\",",
            report.canvas.0, report.canvas.1
        ),
        format!("\"document\": \"{}x{}\",", DOC.0, DOC.1),
        format!("\"moves_per_frame\": {MOVES_PER_FRAME},"),
        format!("\"pace_ms\": {},", PACE.as_millis()),
        format!("\"input_left_to_user\": {},", report.foreground_restored),
        format!("\"peak_working_set_mib\": {:.1},", win::peak_mib()),
        format!("\"phases\": [\n{}\n]", phases.join(",\n")),
        "}".to_owned(),
    ]
    .join("\n")
}

/// AcmeUI exposes neither its adapter nor its backend, so this repeats its exact adapter
/// request (except for the surface) after the window closed.
fn adapter_info() -> String {
    let instance = wgpu::Instance::default();
    let request = instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
    });
    let mut request = std::pin::pin!(request);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let adapter = loop {
        if let std::task::Poll::Ready(result) = request.as_mut().poll(&mut context) {
            break result;
        }
        std::thread::yield_now();
    };
    match adapter {
        Ok(adapter) => {
            let i = adapter.get_info();
            format!(
                "{} / {:?} / {:?} / driver {} {} (same request repeated)",
                i.name, i.backend, i.device_type, i.driver, i.driver_info
            )
        }
        Err(error) => format!("unknown: {error}"),
    }
}

fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once('x')?;
    let size = (w.parse().ok()?, h.parse().ok()?);
    ((64..=8192).contains(&size.0) && (64..=8192).contains(&size.1)).then_some(size)
}

/// Runs the benchmark. `args` are the arguments after `--bench-frames`.
pub fn run(args: &[String]) -> ExitCode {
    let (mut canvas, mut cpu) = ((1920, 1080), false);
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let ok = match (arg, args.next()) {
            ("--canvas", Some(value)) => parse_size(value).map(|size| canvas = size).is_some(),
            ("--backend", Some(value @ ("gpu" | "cpu"))) => {
                cpu = value == "cpu";
                true
            }
            _ => false,
        };
        if !ok {
            eprintln!("usage: pixel-studio-next --bench-frames [--canvas WxH] [--backend gpu|cpu]");
            return ExitCode::from(2);
        }
    }
    let scale = win::scale_factor();
    let mut seed = 1u32;
    let image = RgbaImage::from_fn(DOC.0, DOC.1, |x, y| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let n = (seed >> 27) as u8;
        Rgba([(x / 16) as u8 ^ n, (y / 12) as u8 ^ n, 96 + n, 255])
    });
    let mut app = App::with_language(Box::new(NativeHost), false);
    app.model.doc.load(DynamicImage::ImageRgba8(image), None);
    app.model.settings.stroke_width = 40.0;
    app.model.settings.color1 = [200, 30, 60, 255];

    let report = Rc::new(RefCell::new(Report::default()));
    let bench = BenchApp {
        app,
        size: (
            f64::from(canvas.0) / scale,
            f64::from(canvas.1) / scale + f64::from(CHROME_HEIGHT),
        ),
        cpu,
        report: Rc::clone(&report),
        warmup: WARMUP_FRAMES,
        phase: 0,
        step: 0,
        samples: Vec::new(),
        press_ms: None,
        builds_before: 0,
        pending: None,
        last_present: None,
        started: None,
        pointer: (0.0, 0.0),
        done: false,
        foreground: win::foreground(),
    };
    if let Err(error) = acme_platform::run(bench) {
        eprintln!("pixel-studio-next: {error}");
        return ExitCode::FAILURE;
    }
    let report = report.borrow();
    println!("{}", report_json(&report, cpu, canvas));
    if report.complete {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The few OS facts AcmeUI does not provide.
#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, SetThreadDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, HWND_TOPMOST,
        IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE,
    };

    pub fn scale_factor() -> f64 {
        // SAFETY: plain state queries; the previous thread context is restored.
        unsafe {
            let old = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let dpi = GetDpiForSystem();
            if !old.is_null() {
                SetThreadDpiAwarenessContext(old);
            }
            f64::from(dpi.max(96)) / 96.0
        }
    }

    pub fn foreground() -> usize {
        // SAFETY: no arguments, returns a handle or null.
        unsafe { GetForegroundWindow() as usize }
    }

    unsafe extern "system" fn first_visible(hwnd: HWND, out: LPARAM) -> i32 {
        // SAFETY: `out` is the `HWND` slot passed by `yield_input` below.
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            *(out as *mut HWND) = hwnd;
        }
        0
    }

    /// Keeps the benchmark window visible without keyboard focus and gives the focus back
    /// to the window that had it. Returns whether the benchmark window is not focused.
    pub fn yield_input(previous: usize) -> bool {
        let mut hwnd: HWND = std::ptr::null_mut();
        // SAFETY: the callback only runs during the call and writes to the live local.
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(first_visible),
                &raw mut hwnd as LPARAM,
            );
            if hwnd.is_null() {
                return false;
            }
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE as isize);
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            if GetForegroundWindow() == hwnd && previous != 0 {
                SetForegroundWindow(previous as HWND);
            }
            GetForegroundWindow() != hwnd
        }
    }

    /// Size and refresh rate of the primary display.
    pub fn display() -> ((u32, u32), u32) {
        // SAFETY: `mode` is a zeroed plain struct with its size set, as the API requires.
        unsafe {
            let mut mode: DEVMODEW = std::mem::zeroed();
            mode.dmSize = size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) == 0 {
                return ((0, 0), 0);
            }
            (
                (mode.dmPelsWidth, mode.dmPelsHeight),
                mode.dmDisplayFrequency,
            )
        }
    }

    pub fn peak_mib() -> f64 {
        // SAFETY: `counters` is a zeroed plain struct of the size passed along.
        unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size);
            counters.PeakWorkingSetSize as f64 / (1024.0 * 1024.0)
        }
    }
}

#[cfg(not(windows))]
mod win {
    pub fn scale_factor() -> f64 {
        1.0
    }
    pub fn foreground() -> usize {
        0
    }
    pub fn yield_input(_previous: usize) -> bool {
        false
    }
    pub fn display() -> ((u32, u32), u32) {
        ((0, 0), 0)
    }
    pub fn peak_mib() -> f64 {
        0.0
    }
}
