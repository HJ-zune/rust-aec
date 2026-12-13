// The Calibrate window on Windows.
//
// One small window on its own thread, so the tray stays responsive. What
// it shows and does is decided in calibrate/flow.rs and laid out in
// calibrate/screen.rs; this file opens the window, feeds the flow (audio
// from the engine's tap, the clock, clicks and keys), paints, and carries
// out what the flow asks for: run the analysis, save a setting, open the
// report.
//
// The window is drawn here rather than built from system controls: the
// program has no manifest, so system buttons would look like Windows 95,
// and the level strip has to be drawn anyway. Shapes are painted into the
// window's pixel buffer by screen.rs; text is drawn on top with GDI in
// Segoe UI.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EndPaint, FONT_QUALITY, GdiFlush, GetDC, HBITMAP,
    HDC, HFONT, InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, ReleaseDC, SRCCOPY, ScreenToClient, SelectObject,
    SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, GetDpiForSystem, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    HTCLIENT, IDC_ARROW, IDC_HAND, IDI_APPLICATION, IsIconic, KillTimer, LoadCursorW, LoadIconW, MSG, PostQuitMessage,
    RegisterClassW, SPI_GETWORKAREA, SW_RESTORE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursor,
    SetForegroundWindow, SetTimer, ShowWindow, SystemParametersInfoW, TranslateMessage, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_EX_TOPMOST, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};
use windows::core::PCWSTR;

use crate::calibrate::flow::{Action, Effect, Flow, samples};
use crate::calibrate::screen::{self, Align, Draw, Fit, Font, Pointer, Screen, Surface};
use crate::calibrate::tap::Tap;
use crate::calibrate::{self, Outcome, Take};
use crate::config;
use crate::engine::EngineCommand;

/// One calibration at a time.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The open window, for bringing it to the front when Calibrate is picked
/// again. Zero when there is none.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

const TIMER_ID: usize = 1;
/// The window looks at the audio and the pointer this often.
const TICK_MS: u32 = 33;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
const VK_SPACE: usize = 0x20;

thread_local! {
    /// The window's state, on the thread that owns the window.
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Open the Calibrate window, or bring it to the front if it is open.
pub fn start(cmd_tx: Sender<EngineCommand>) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        let hwnd = HWND(WINDOW.load(Ordering::SeqCst) as *mut c_void);
        if !hwnd.0.is_null() {
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
        return;
    }
    let spawned = thread::Builder::new().name("calibrate".into()).spawn(move || {
        run(cmd_tx);
        // Dropping the state lets go of the tap, so the engine releases
        // the microphone if nothing else needs it.
        UI.with(|ui| ui.borrow_mut().take());
        WINDOW.store(0, Ordering::SeqCst);
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

// ------------------------------------------------------------ drawing --

/// The fonts of the window at one display scale.
struct Fonts {
    handles: Vec<(Font, HFONT)>,
}

impl Fonts {
    fn new(scale: f32, quality: FONT_QUALITY) -> Self {
        let handles = Font::ALL
            .iter()
            .map(|font| {
                let (size, weight, underline) = font.spec();
                // GDI lists the semibold cut as a family of its own.
                let face = wide(if weight >= 600 { "Segoe UI Semibold" } else { "Segoe UI" });
                let handle = unsafe {
                    CreateFontW(
                        -((size * scale).round() as i32),
                        0,
                        0,
                        0,
                        weight as i32,
                        0,
                        u32::from(underline),
                        0,
                        u32::from(DEFAULT_CHARSET.0),
                        u32::from(OUT_DEFAULT_PRECIS.0),
                        u32::from(CLIP_DEFAULT_PRECIS.0),
                        u32::from(quality.0),
                        0,
                        PCWSTR(face.as_ptr()),
                    )
                };
                (*font, handle)
            })
            .collect();
        Self { handles }
    }

    fn get(&self, font: Font) -> Option<HFONT> {
        self.handles.iter().find(|(f, _)| *f == font).map(|(_, h)| *h)
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for (_, handle) in &self.handles {
            unsafe {
                let _ = DeleteObject(*handle);
            }
        }
    }
}

/// The picture of the window: pixels this program can write directly and
/// GDI can draw text on.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    width: usize,
    height: usize,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Option<Self> {
        unsafe {
            let screen_dc = GetDC(None);
            let dc = CreateCompatibleDC(screen_dc);
            ReleaseDC(None, screen_dc);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    // Negative: rows from the top.
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) if !bits.is_null() => bitmap,
                _ => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT);
            Some(Self { dc, bitmap, bits: bits.cast(), width, height })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // The bitmap is width x height 32-bit pixels and lives as long as
        // this canvas.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.width * self.height) }
    }

    /// Paint a screen: its shapes, then its text on top.
    fn draw(&mut self, screen: &Screen, fonts: &Fonts, scale: f32) {
        unsafe {
            let _ = GdiFlush();
        }
        let (width, height) = (self.width, self.height);
        screen::paint(&mut Surface { pixels: self.pixels(), width, height }, screen, scale);
        for draw in &screen.draws {
            let Draw::Text { x, y, w, h, text, font, color, align, fit } = draw else { continue };
            let Some(handle) = fonts.get(*font) else { continue };
            let mut rect = RECT {
                left: (x * scale).round() as i32,
                top: (y * scale).round() as i32,
                right: ((x + w) * scale).round() as i32,
                bottom: ((y + h) * scale).round() as i32,
            };
            let side = match align {
                Align::Left => DT_LEFT,
                Align::Center => DT_CENTER,
                Align::Right => DT_RIGHT,
            };
            let format: DRAW_TEXT_FORMAT = DT_NOPREFIX
                | side
                | match fit {
                    Fit::Wrap => DT_WORDBREAK,
                    Fit::Line => DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                    Fit::Path => DT_SINGLELINE | DT_VCENTER | DT_PATH_ELLIPSIS,
                };
            // 0x00BBGGRR for GDI.
            let bgr = ((color & 0xFF) << 16) | (color & 0xFF00) | ((color >> 16) & 0xFF);
            let mut buffer: Vec<u16> = text.encode_utf16().collect();
            unsafe {
                SelectObject(self.dc, handle);
                SetTextColor(self.dc, COLORREF(bgr));
                DrawTextW(self.dc, &mut buffer, &mut rect, format);
            }
        }
        unsafe {
            let _ = GdiFlush();
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap);
        }
    }
}

// ------------------------------------------------------------- window --

/// An analysis running on its own thread.
struct Analysis {
    progress: Arc<(AtomicUsize, AtomicUsize)>,
    result: Receiver<(Result<Outcome, String>, Option<PathBuf>)>,
}

struct Ui {
    hwnd: HWND,
    scale: f32,
    cmd_tx: Sender<EngineCommand>,
    flow: Flow,
    tap: Option<Arc<Tap>>,
    analysis: Option<Analysis>,
    pointer: Pointer,
    screen: Screen,
    canvas: Canvas,
    fonts: Fonts,
    opened: Instant,
    last_tick: Instant,
}

/// What a message handler leaves to do once the state is no longer
/// borrowed: these calls can send messages back to this window.
#[derive(Default)]
struct After {
    open: Option<PathBuf>,
    close: bool,
}

impl Ui {
    /// Everything that happens on the timer.
    fn tick(&mut self) -> After {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;

        // Listen to the engine only while the flow needs audio.
        if self.flow.wants_audio() {
            if self.tap.is_none() {
                let tap = Tap::new();
                if self.cmd_tx.send(EngineCommand::Tap(tap.clone())).is_ok() {
                    self.tap = Some(tap);
                }
            }
            if let Some(tap) = &self.tap {
                let audio = tap.drain();
                self.flow.audio(&audio.reference, &audio.mic, audio.gap);
            }
        }
        self.flow.tick(dt);
        if !self.flow.wants_audio() {
            self.tap = None;
        }

        if let Some(analysis) = &self.analysis {
            self.flow
                .progress(analysis.progress.0.load(Ordering::Relaxed), analysis.progress.1.load(Ordering::Relaxed));
            match analysis.result.try_recv() {
                Ok((result, report)) => {
                    self.flow.analysed(result, report);
                    self.analysis = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.flow.analysed(Err("the analysis stopped unexpectedly".into()), None);
                    self.analysis = None;
                }
            }
        }

        // Where the pointer is, in the layout's units.
        let mut point = POINT::default();
        self.pointer.hover = None;
        unsafe {
            if GetCursorPos(&mut point).is_ok() && ScreenToClient(self.hwnd, &mut point).as_bool() {
                self.pointer.hover = self.screen.hit(point.x as f32 / self.scale, point.y as f32 / self.scale);
            }
        }

        let after = self.effects();
        self.redraw();
        after
    }

    /// Carry out what the flow asks for.
    fn effects(&mut self) -> After {
        let mut after = After::default();
        while let Some(effect) = self.flow.take_effect() {
            match effect {
                Effect::Analyse { music, voice } => self.analysis = Some(analyse(music, voice)),
                Effect::Apply(tuning) => {
                    config::save_tuning(tuning);
                    let _ = self.cmd_tx.send(EngineCommand::ReloadTuning);
                }
                Effect::OpenReport(path) => after.open = Some(path),
            }
        }
        after
    }

    fn press(&mut self, action: Action) -> After {
        self.flow.press(action);
        let after = self.effects();
        self.redraw();
        after
    }

    /// Lay the current view out and repaint if anything changed.
    fn redraw(&mut self) {
        let blink = self.opened.elapsed().as_millis() % 1000 < 600;
        let screen = screen::layout(&self.flow.view(), self.pointer, blink);
        if screen != self.screen {
            self.screen = screen;
            self.canvas.draw(&self.screen, &self.fonts, self.scale);
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    fn action_at(&self, lparam: LPARAM) -> Option<Action> {
        let x = (lparam.0 & 0xFFFF) as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        self.screen.hit(x / self.scale, y / self.scale)
    }
}

/// Save the takes, score every setting and write the report, off the
/// window's thread.
fn analyse(music: Take, voice: Take) -> Analysis {
    let progress = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
    let (tx, result) = bounded(1);
    let shared = progress.clone();
    let spawned = thread::Builder::new().name("calibrate-analysis".into()).spawn(move || {
        // The takes are kept: they can be replayed with rust-aec-bench calibrate.
        let folder = config::exe_dir().map(|dir| dir.join(calibrate::FOLDER));
        if let Some(folder) = &folder {
            let _ = calibrate::save_takes(folder, &music, &voice);
        }
        let current = config::load_tuning();
        // Half the cores: the live engine keeps running next to the analysis.
        let threads = thread::available_parallelism().map_or(1, |n| n.get() / 2).max(1);
        let options = calibrate::Options { current, threads };
        let outcome = calibrate::analyse(&music, &voice, &options, &|done, total| {
            shared.0.store(done, Ordering::Relaxed);
            shared.1.store(total, Ordering::Relaxed);
        });
        let _ = tx.send(match outcome {
            Ok(outcome) => {
                let report = folder
                    .map(|folder| folder.join(calibrate::REPORT_FILE))
                    .filter(|path| std::fs::write(path, outcome.report()).is_ok());
                (Ok(outcome), report)
            }
            Err(e) => (Err(format!("{e:#}")), None),
        });
    });
    // If the thread could not start, its sender is gone and the window
    // reports that the analysis stopped.
    drop(spawned);
    Analysis { progress, result }
}

/// Run `f` on the window's state. `None` when there is no state or it is
/// in use further up the stack (a handler that caused another message).
fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|cell| cell.try_borrow_mut().ok().and_then(|mut ui| ui.as_mut().map(f)))
}

fn finish(hwnd: HWND, after: Option<After>) {
    let Some(after) = after else { return };
    unsafe {
        if let Some(path) = after.open {
            let (op, file) = (wide("open"), wide(&path.to_string_lossy()));
            ShellExecuteW(hwnd, PCWSTR(op.as_ptr()), PCWSTR(file.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        }
        if after.close {
            let _ = DestroyWindow(hwnd);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER if wparam.0 == TIMER_ID => {
                finish(hwnd, with_ui(Ui::tick));
                LRESULT(0)
            }
            WM_PAINT => {
                let painted = with_ui(|ui| {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut paint);
                    let _ = BitBlt(dc, 0, 0, ui.canvas.width as i32, ui.canvas.height as i32, ui.canvas.dc, 0, 0, SRCCOPY);
                    let _ = EndPaint(hwnd, &paint);
                });
                match painted {
                    Some(()) => LRESULT(0),
                    None => DefWindowProcW(hwnd, msg, wparam, lparam),
                }
            }
            // The whole window is painted in WM_PAINT.
            WM_ERASEBKGND => LRESULT(1),
            WM_LBUTTONDOWN => {
                with_ui(|ui| {
                    ui.pointer.pressed = ui.action_at(lparam);
                    ui.pointer.hover = ui.pointer.pressed;
                    ui.redraw();
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let after = with_ui(|ui| {
                    let pressed = ui.pointer.pressed.take();
                    match (pressed, ui.action_at(lparam)) {
                        (Some(down), Some(up)) if down == up => ui.press(up),
                        _ => {
                            ui.redraw();
                            After::default()
                        }
                    }
                });
                finish(hwnd, after);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let after = with_ui(|ui| match wparam.0 {
                    VK_RETURN | VK_SPACE => ui.press(Action::Primary),
                    VK_ESCAPE => After { close: true, ..After::default() },
                    _ => After::default(),
                });
                finish(hwnd, after);
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                let over = with_ui(|ui| ui.pointer.hover.is_some()).unwrap_or(false);
                if let Ok(cursor) = LoadCursorW(None, if over { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(cursor);
                }
                LRESULT(1)
            }
            WM_DESTROY => {
                let _ = KillTimer(hwnd, TIMER_ID);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn run(cmd_tx: Sender<EngineCommand>) {
    unsafe {
        // The rest of the program lets Windows stretch it on scaled
        // displays; this window draws itself sharp at the display's scale.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        let scale = (GetDpiForSystem() as f32 / 96.0).clamp(1.0, 4.0);
        let (width, height) = screen::pixel_size(scale);
        let Some(canvas) = Canvas::new(width, height) else { return };

        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let class_name = wide("RustAecCalibrate");
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hIcon: LoadIconW(instance, PCWSTR(1 as *const u16))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        // Fails harmlessly the second time the window is opened.
        RegisterClassW(&class);

        // A fixed-size window in the bottom right corner, above the tray it
        // was opened from and out of the way of the music player. It stays
        // on top: the person has to see it while they deal with their music.
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut frame = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        let _ = AdjustWindowRectEx(&mut frame, style, false, WS_EX_TOPMOST);
        let (outer_w, outer_h) = (frame.right - frame.left, frame.bottom - frame.top);
        let mut work = RECT { left: 0, top: 0, right: 1280, bottom: 720 };
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let margin = (24.0 * scale) as i32;
        let x = (work.right - outer_w - margin).max(work.left);
        let y = (work.bottom - outer_h - margin).max(work.top);

        let title = wide(calibrate::WINDOW_TITLE);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            outer_w,
            outer_h,
            None,
            None,
            instance,
            None,
        ) else {
            return;
        };

        let now = Instant::now();
        let mut ui = Ui {
            hwnd,
            scale,
            cmd_tx,
            flow: Flow::new(),
            tap: None,
            analysis: None,
            pointer: Pointer::default(),
            screen: Screen::default(),
            canvas,
            fonts: Fonts::new(scale, CLEARTYPE_QUALITY),
            opened: now,
            last_tick: now,
        };
        ui.redraw();
        UI.with(|cell| *cell.borrow_mut() = Some(ui));
        WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);

        SetTimer(hwnd, TIMER_ID, TICK_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ------------------------------------------------------------ pictures --

/// Draw every screen of the window into BMP files in `dir`, at 100% and
/// 150% scaling, exactly as the window would show them. For checking the
/// looks on a machine nobody is sitting at (`rust-aec --render-calibrate`).
/// Returns how many files were written.
pub fn render_screens(dir: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let mut written = 0;
    for (percent, scale) in [(100, 1.0f32), (150, 1.5)] {
        let (width, height) = screen::pixel_size(scale);
        // Grey smoothing: colour fringes look wrong once a picture is scaled.
        // (Made before the canvas so it outlives it: a font must not be
        // deleted while a canvas still has it selected.)
        let fonts = Fonts::new(scale, ANTIALIASED_QUALITY);
        let Some(mut canvas) = Canvas::new(width, height) else {
            return Err(std::io::Error::other("no drawing surface"));
        };
        for (name, view) in samples::screens() {
            let laid_out = screen::layout(&view, Pointer::default(), true);
            canvas.draw(&laid_out, &fonts, scale);
            let file = screen::bmp(canvas.pixels(), width, height);
            std::fs::write(dir.join(format!("{name}@{percent}.bmp")), file)?;
            written += 1;
        }
    }
    Ok(written)
}
