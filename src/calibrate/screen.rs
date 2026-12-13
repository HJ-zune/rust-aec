// How the Calibrate window looks: a `View` (flow.rs) laid out as shapes
// and text on a fixed grid, and the shapes painted into a pixel buffer.
//
// Nothing here is Windows-specific. The Windows side (calibrate_ui.rs)
// gives `paint` the window's pixels, draws the text itself with the system
// font, and maps clicks to `Target`s. Sizes are in units of one pixel at
// 100% display scaling; `paint` multiplies by the scale of the display.
//
// The window is one fixed size with one column:
//
//   STEP 1 OF 2
//   Title                                  0:32
//   Body, up to three lines
//   +-----------------------------------------+
//   | level strip / progress / comparison     |
//   +-----------------------------------------+
//   o status, up to two lines
//   [ primary button    ] [ other button      ]

use super::flow::{Action, BARS, Button, ButtonKind, Strip, Tone, View};

pub const WIDTH: f32 = 480.0;
pub const HEIGHT: f32 = 394.0;

const PAD: f32 = 28.0;
const INNER: f32 = WIDTH - 2.0 * PAD;

const STEP_Y: f32 = 24.0;
const TITLE_Y: f32 = 43.0;
const BODY_Y: f32 = 84.0;
const STRIP_Y: f32 = 162.0;
const STRIP_H: f32 = 96.0;
const STATUS_Y: f32 = 272.0;
const BUTTON_Y: f32 = 328.0;
const BUTTON_H: f32 = 38.0;
const BUTTON_GAP: f32 = 12.0;

// Colours, 0xRRGGBB.
pub const BACKGROUND: u32 = 0xFFFFFF;
const INK: u32 = 0x111827;
const TEXT: u32 = 0x374151;
const MUTED: u32 = 0x6B7280;
const PANEL: u32 = 0xF3F5F7;
const TRACK: u32 = 0xD9DEE4;
const QUIET_BAR: u32 = 0xA3ACB8;
/// The two blues of the program's icon, the darker one deepened so white
/// text on it stays readable.
const ACCENT: u32 = 0x0277BD;
const ACCENT_HOVER: u32 = 0x026AA7;
const ACCENT_DOWN: u32 = 0x015A8E;
const ACCENT_LIGHT: u32 = 0x4FC3F7;
const GOOD: u32 = 0x1B7F3B;
const GOOD_FILL: u32 = 0xE6F4EA;
const WARN: u32 = 0x9A5B00;
const WARN_DOT: u32 = 0xF29900;
const LIVE: u32 = 0xC5221F;
const BORDER: u32 = 0xC9CFD6;
const DISABLED_FILL: u32 = 0xE7EAEE;
const DISABLED_TEXT: u32 = 0x9AA3AE;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Step,
    Title,
    Count,
    Body,
    Small,
    SmallBold,
    Button,
    Link,
}

impl Font {
    /// Height in pixels at 100% scaling, weight (400 regular, 600
    /// semibold) and whether it is underlined.
    pub fn spec(self) -> (f32, u32, bool) {
        match self {
            Font::Step => (12.0, 600, false),
            Font::Title | Font::Count => (22.0, 600, false),
            Font::Body => (14.0, 400, false),
            Font::Small => (13.0, 400, false),
            Font::SmallBold => (13.0, 600, false),
            Font::Button => (14.0, 600, false),
            Font::Link => (13.0, 400, true),
        }
    }

    pub const ALL: [Font; 8] =
        [Font::Step, Font::Title, Font::Count, Font::Body, Font::Small, Font::SmallBold, Font::Button, Font::Link];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// How text uses its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Wrapped at words, from the top.
    Wrap,
    /// One line, centred vertically, cut with "..." at the end if too long.
    Line,
    /// One line holding a file path, cut in the middle if too long.
    Path,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Draw {
    /// A filled rectangle with rounded corners (radius 0 for square).
    Rect { x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32 },
    /// A line with round ends.
    Line { x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32 },
    Text { x: f32, y: f32, w: f32, h: f32, text: String, font: Font, color: u32, align: Align, fit: Fit },
}

/// Something that can be clicked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: Action,
}

/// What the pointer is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pointer {
    pub hover: Option<Action>,
    pub pressed: Option<Action>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screen {
    pub draws: Vec<Draw>,
    pub targets: Vec<Target>,
}

impl Screen {
    /// The action under a point, if any.
    pub fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.targets.iter().find(|t| x >= t.x && x < t.x + t.w && y >= t.y && y < t.y + t.h).map(|t| t.action)
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        self.draws.push(Draw::Rect { x, y, w, h, radius, color });
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, x: f32, y: f32, w: f32, h: f32, text: &str, font: Font, color: u32, align: Align, fit: Fit) {
        self.draws.push(Draw::Text { x, y, w, h, text: text.to_string(), font, color, align, fit });
    }
}

/// Lay a view out. `blink` is the half of each second in which the
/// recording dot is lit.
pub fn layout(view: &View, pointer: Pointer, blink: bool) -> Screen {
    let mut s = Screen::default();

    s.text(PAD, STEP_Y, INNER, 16.0, &view.step.to_uppercase(), Font::Step, ACCENT, Align::Left, Fit::Line);
    let count_w = if view.countdown.is_some() { 84.0 } else { 0.0 };
    s.text(PAD, TITLE_Y, INNER - count_w, 32.0, &view.title, Font::Title, INK, Align::Left, Fit::Line);
    if let Some(countdown) = &view.countdown {
        s.text(PAD + INNER - count_w, TITLE_Y, count_w, 32.0, countdown, Font::Count, ACCENT, Align::Right, Fit::Line);
    }
    s.text(PAD, BODY_Y, INNER, 62.0, &view.body, Font::Body, TEXT, Align::Left, Fit::Wrap);

    s.rect(PAD, STRIP_Y, INNER, STRIP_H, 10.0, PANEL);
    strip(&mut s, &view.strip);

    if let Some(status) = &view.status {
        let (dot, ink) = match status.tone {
            Tone::Idle => (QUIET_BAR, MUTED),
            Tone::Good => (GOOD, GOOD),
            Tone::Warn => (WARN_DOT, WARN),
            Tone::Live => (LIVE, LIVE),
        };
        if status.tone != Tone::Live || blink {
            s.rect(PAD, STATUS_Y + 5.0, 8.0, 8.0, 4.0, dot);
        }
        s.text(PAD + 16.0, STATUS_Y, INNER - 16.0, 38.0, &status.text, Font::Small, ink, Align::Left, Fit::Wrap);
    }
    if let Some(link) = &view.link {
        s.text(PAD, STATUS_Y, INNER, 18.0, &link.lead, Font::Small, MUTED, Align::Left, Fit::Line);
        let ink = if pointer.hover == Some(Action::OpenReport) { ACCENT_DOWN } else { ACCENT };
        s.text(PAD, STATUS_Y + 19.0, INNER, 18.0, &link.path, Font::Link, ink, Align::Left, Fit::Path);
        s.targets.push(Target { x: PAD, y: STATUS_Y + 17.0, w: INNER, h: 22.0, action: Action::OpenReport });
    }

    // Two buttons share the row; one button takes the right half, where
    // the hand already is after the screen before.
    let half = (INNER - BUTTON_GAP) / 2.0;
    for (i, b) in view.buttons.iter().take(2).enumerate() {
        let x = if view.buttons.len() == 1 || i == 1 { PAD + half + BUTTON_GAP } else { PAD };
        button(&mut s, b, x, half, pointer);
    }
    s
}

fn button(s: &mut Screen, b: &Button, x: f32, w: f32, pointer: Pointer) {
    let (y, h) = (BUTTON_Y, BUTTON_H);
    let hover = b.enabled && pointer.hover == Some(b.action);
    let down = hover && pointer.pressed == Some(b.action);
    match b.kind {
        ButtonKind::Primary => {
            let (fill, ink) = match (b.enabled, down, hover) {
                (false, _, _) => (DISABLED_FILL, DISABLED_TEXT),
                (true, true, _) => (ACCENT_DOWN, 0xFFFFFF),
                (true, false, true) => (ACCENT_HOVER, 0xFFFFFF),
                (true, false, false) => (ACCENT, 0xFFFFFF),
            };
            s.rect(x, y, w, h, 6.0, fill);
            s.text(x, y, w, h, &b.label, Font::Button, ink, Align::Center, Fit::Line);
        }
        ButtonKind::Secondary => {
            let fill = if down { DISABLED_FILL } else if hover { PANEL } else { BACKGROUND };
            s.rect(x, y, w, h, 6.0, BORDER);
            s.rect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 5.0, fill);
            s.text(x, y, w, h, &b.label, Font::Button, INK, Align::Center, Fit::Line);
        }
        ButtonKind::Done => {
            s.rect(x, y, w, h, 6.0, GOOD_FILL);
            // A tick, then the label, together centred on the button.
            let label_w = b.label.chars().count() as f32 * 7.6;
            let left = x + (w - (12.0 + 8.0 + label_w)) / 2.0;
            let mid = y + h / 2.0;
            let line = |x1: f32, y1: f32, x2: f32, y2: f32| Draw::Line {
                x1: left + x1,
                y1: mid + y1,
                x2: left + x2,
                y2: mid + y2,
                width: 2.0,
                color: GOOD,
            };
            s.draws.push(line(0.5, 0.5, 4.0, 4.0));
            s.draws.push(line(4.0, 4.0, 11.0, -4.0));
            s.text(left + 20.0, y, label_w + 24.0, h, &b.label, Font::Button, GOOD, Align::Left, Fit::Line);
        }
    }
    if b.enabled && b.kind != ButtonKind::Done {
        s.targets.push(Target { x, y, w, h, action: b.action });
    }
}

fn strip(s: &mut Screen, strip: &Strip) {
    let mid = STRIP_Y + STRIP_H / 2.0;
    // 56 bars of 4 with gaps of 3 fill the panel between its 16 margins.
    let slot = |i: usize| PAD + 16.0 + i as f32 * 7.0;
    let bar = |s: &mut Screen, i: usize, height: Option<f32>, color: u32| match height {
        Some(h) => {
            let h = (h.clamp(0.0, 1.0) * 68.0).max(4.0);
            s.rect(slot(i), mid - h / 2.0, 4.0, h, 2.0, color);
        }
        None => s.rect(slot(i), mid - 2.0, 4.0, 4.0, 2.0, TRACK),
    };
    match strip {
        Strip::Listening { bars, ready } => {
            // Newest at the right edge.
            let color = if *ready { ACCENT_LIGHT } else { QUIET_BAR };
            let shown = &bars[bars.len().saturating_sub(BARS)..];
            let empty = BARS - shown.len();
            for i in 0..BARS {
                bar(s, i, (i >= empty).then(|| shown[i - empty]), color);
            }
        }
        Strip::Recording { bars } => {
            for i in 0..BARS {
                bar(s, i, bars.get(i).copied(), ACCENT);
            }
        }
        Strip::Empty => {
            for i in 0..BARS {
                bar(s, i, None, TRACK);
            }
        }
        Strip::Progress { done, total } => {
            let (x, w) = (PAD + 16.0, INNER - 32.0);
            s.rect(x, mid - 4.0, w, 8.0, 4.0, TRACK);
            if *total > 0 && *done > 0 {
                let filled = (w * *done as f32 / *total as f32).clamp(8.0, w);
                s.rect(x, mid - 4.0, filled, 8.0, 4.0, ACCENT);
            }
        }
        Strip::Compare { rows, caption } => {
            let top = STRIP_Y + if rows.len() > 1 { 14.0 } else { 26.0 };
            let (track_x, track_w) = (PAD + 72.0, INNER - 72.0 - 76.0);
            // Bars start at zero, so their lengths compare honestly.
            let full = rows.iter().map(|r| r.db).fold(12.0f32, f32::max);
            for (i, row) in rows.iter().take(2).enumerate() {
                let y = top + i as f32 * 26.0;
                let (font, ink, fill) =
                    if row.strong { (Font::SmallBold, INK, ACCENT) } else { (Font::Small, MUTED, QUIET_BAR) };
                s.text(PAD + 16.0, y, 52.0, 20.0, &row.label, font, ink, Align::Left, Fit::Line);
                s.rect(track_x, y + 4.0, track_w, 12.0, 6.0, TRACK);
                let filled = (track_w * row.db.max(0.0) / full).clamp(12.0, track_w);
                s.rect(track_x, y + 4.0, filled, 12.0, 6.0, fill);
                let value = format!("{:.0} dB", row.db);
                s.text(PAD + INNER - 68.0, y, 52.0, 20.0, &value, font, ink, Align::Right, Fit::Line);
            }
            s.text(PAD + 16.0, STRIP_Y + STRIP_H - 28.0, INNER - 32.0, 18.0, caption, Font::Small, MUTED, Align::Left, Fit::Line);
        }
    }
}

// ----------------------------------------------------------- painting --

/// Pixels of a window or picture: 0x00RRGGBB, rows from the top.
pub struct Surface<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    pub height: usize,
}

fn blend(under: u32, over: u32, alpha: f32) -> u32 {
    if alpha >= 1.0 {
        return over;
    }
    let mix = |shift: u32| {
        let (u, o) = (((under >> shift) & 0xFF) as f32, ((over >> shift) & 0xFF) as f32);
        ((u + (o - u) * alpha).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

impl Surface<'_> {
    pub fn fill(&mut self, color: u32) {
        self.pixels.fill(color);
    }

    /// Paint every pixel of a box by how much of it a shape covers.
    /// `distance` is the signed distance from a point to the shape's edge,
    /// negative inside.
    fn cover(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: u32, distance: impl Fn(f32, f32) -> f32) {
        let clampi = |v: f32, max: usize| (v.max(0.0) as usize).min(max);
        let (left, right) = (clampi(x0.floor(), self.width), clampi(x1.ceil(), self.width));
        let (top, bottom) = (clampi(y0.floor(), self.height), clampi(y1.ceil(), self.height));
        for py in top..bottom {
            let row = &mut self.pixels[py * self.width..(py + 1) * self.width];
            for (px, pixel) in row.iter_mut().enumerate().take(right).skip(left) {
                let alpha = 0.5 - distance(px as f32 + 0.5, py as f32 + 0.5);
                if alpha > 0.0 {
                    *pixel = blend(*pixel, color, alpha.min(1.0));
                }
            }
        }
    }

    /// A filled rectangle with rounded corners, in pixels.
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: u32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let (cx, cy, hx, hy) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
        self.cover(x, y, x + w, y + h, color, |px, py| {
            let (qx, qy) = ((px - cx).abs() - hx, (py - cy).abs() - hy);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            outside + qx.max(qy).min(0.0) - r
        });
    }

    /// A line with round ends, in pixels.
    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32) {
        let half = width / 2.0;
        let (dx, dy) = (x2 - x1, y2 - y1);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        self.cover(
            x1.min(x2) - half - 1.0,
            y1.min(y2) - half - 1.0,
            x1.max(x2) + half + 1.0,
            y1.max(y2) + half + 1.0,
            color,
            |px, py| {
                let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
                let (ex, ey) = (px - (x1 + t * dx), py - (y1 + t * dy));
                (ex * ex + ey * ey).sqrt() - half
            },
        );
    }
}

/// Size of the window's inside in pixels at a display scale (1.0 = 100%).
pub fn pixel_size(scale: f32) -> (usize, usize) {
    ((WIDTH * scale).round() as usize, (HEIGHT * scale).round() as usize)
}

/// Paint the background and every shape of a screen. Text is left to the
/// caller, who has the fonts; it goes on top.
pub fn paint(surface: &mut Surface, screen: &Screen, scale: f32) {
    surface.fill(BACKGROUND);
    for draw in &screen.draws {
        match *draw {
            Draw::Rect { x, y, w, h, radius, color } => {
                // Edges on whole pixels, so straight sides stay sharp at
                // 125% and 150%.
                let (x0, y0) = ((x * scale).round(), (y * scale).round());
                let (x1, y1) = (((x + w) * scale).round(), ((y + h) * scale).round());
                surface.round_rect(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0), radius * scale, color);
            }
            Draw::Line { x1, y1, x2, y2, width, color } => {
                surface.line(x1 * scale, y1 * scale, x2 * scale, y2 * scale, width * scale, color);
            }
            Draw::Text { .. } => {}
        }
    }
}

/// A 24-bit BMP file of a pixel buffer.
pub fn bmp(pixels: &[u32], width: usize, height: usize) -> Vec<u8> {
    let row = (width * 3).div_ceil(4) * 4;
    let size = 54 + row * height;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&((row * height) as u32).to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    // Rows from the bottom, blue first.
    for y in (0..height).rev() {
        for x in 0..width {
            let p = pixels.get(y * width + x).copied().unwrap_or(0);
            out.extend_from_slice(&[(p & 0xFF) as u8, ((p >> 8) & 0xFF) as u8, ((p >> 16) & 0xFF) as u8]);
        }
        out.resize(out.len() + row - width * 3, 0);
    }
    out
}

#[cfg(test)]
mod tests;
