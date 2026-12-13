use super::*;
use crate::calibrate::flow::samples::screens;

fn text_boxes(screen: &Screen) -> Vec<(f32, f32, f32, f32, String)> {
    screen
        .draws
        .iter()
        .filter_map(|d| match d {
            Draw::Text { x, y, w, h, text, .. } => Some((*x, *y, *w, *h, text.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn every_screen_stays_inside_the_window_and_no_two_texts_share_space() {
    for (name, view) in screens() {
        let screen = layout(&view, Pointer::default(), true);
        for draw in &screen.draws {
            let (x, y, w, h) = match draw {
                Draw::Rect { x, y, w, h, .. } | Draw::Text { x, y, w, h, .. } => (*x, *y, *w, *h),
                Draw::Line { x1, y1, x2, y2, .. } => (x1.min(*x2), y1.min(*y2), (x2 - x1).abs(), (y2 - y1).abs()),
            };
            assert!(x >= 0.0 && y >= 0.0 && x + w <= WIDTH && y + h <= HEIGHT, "{name}: {draw:?} leaves the window");
        }
        let boxes = text_boxes(&screen);
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                assert!(apart, "{name}: {:?} and {:?} overlap", a.4, b.4);
            }
        }
        for (i, a) in screen.targets.iter().enumerate() {
            assert!(a.x >= 0.0 && a.y >= 0.0 && a.x + a.w <= WIDTH && a.y + a.h <= HEIGHT, "{name}");
            for b in &screen.targets[i + 1..] {
                let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                assert!(apart, "{name}: two targets overlap");
            }
        }
    }
}

#[test]
fn only_what_can_be_pressed_takes_clicks() {
    let all = screens();
    let screen_of = |wanted: &str| {
        let view = all.iter().find(|(name, _)| *name == wanted).map(|(_, v)| v.clone()).unwrap();
        layout(&view, Pointer::default(), true)
    };
    let (right_x, left_x, y) = (WIDTH - PAD - 10.0, PAD + 10.0, BUTTON_Y + 10.0);

    // A grey Start is not a target; a blue one is.
    assert_eq!(screen_of("01-music-waiting").hit(right_x, y), None);
    assert_eq!(screen_of("02-music-ready").hit(right_x, y), Some(Action::Primary));
    // Nothing to press while recording.
    assert!(screen_of("03-music-recording").targets.is_empty());
    // Result: the setting on the left, again on the right, the report link.
    let result = screen_of("08-result");
    assert_eq!(result.hit(left_x, y), Some(Action::Primary));
    assert_eq!(result.hit(right_x, y), Some(Action::Secondary));
    assert_eq!(result.hit(PAD + 40.0, STATUS_Y + 26.0), Some(Action::OpenReport));
    assert_eq!(result.hit(PAD + 40.0, BODY_Y + 10.0), None);
    // "Applied" is a state, not a button.
    let applied = screen_of("09-applied");
    assert_eq!(applied.hit(left_x, y), None);
    assert_eq!(applied.hit(right_x, y), Some(Action::Secondary));
}

#[test]
fn hover_and_press_change_only_the_button_under_the_pointer() {
    let view = screens().into_iter().find(|(name, _)| *name == "08-result").unwrap().1;
    let plain = layout(&view, Pointer::default(), true);
    let hover = layout(&view, Pointer { hover: Some(Action::Primary), pressed: None }, true);
    let down = layout(&view, Pointer { hover: Some(Action::Primary), pressed: Some(Action::Primary) }, true);
    let changed = |a: &Screen, b: &Screen| a.draws.iter().zip(&b.draws).filter(|(x, y)| x != y).count();
    assert_eq!(changed(&plain, &hover), 1);
    assert_eq!(changed(&hover, &down), 1);
    assert_eq!(plain.targets, down.targets);
}

#[test]
fn the_recording_dot_blinks() {
    let view = screens().into_iter().find(|(name, _)| *name == "03-music-recording").unwrap().1;
    let lit = layout(&view, Pointer::default(), true);
    let dark = layout(&view, Pointer::default(), false);
    assert_eq!(lit.draws.len(), dark.draws.len() + 1);
}

#[test]
fn shapes_are_painted_with_soft_edges_at_any_scale() {
    for scale in [1.0f32, 1.25, 1.5, 2.0] {
        let (width, height) = pixel_size(scale);
        let mut pixels = vec![0u32; width * height];
        let mut surface = Surface { pixels: &mut pixels, width, height };
        let screen = Screen {
            draws: vec![Draw::Rect { x: 100.0, y: 100.0, w: 80.0, h: 40.0, radius: 10.0, color: 0x0000FF }],
            targets: Vec::new(),
        };
        paint(&mut surface, &screen, scale);
        let at = |x: f32, y: f32| pixels[(y * scale) as usize * width + (x * scale) as usize];
        assert_eq!(at(10.0, 10.0), BACKGROUND);
        assert_eq!(at(140.0, 120.0), 0x0000FF);
        // The very corner of the box is outside the rounding.
        assert_eq!(at(100.2, 100.2), BACKGROUND);
        // Somewhere along the rounding a pixel is neither colour.
        let soft = pixels.iter().filter(|p| **p != BACKGROUND && **p != 0x0000FF).count();
        assert!(soft > 0 && soft < (200.0 * scale) as usize, "scale {scale}: {soft} soft pixels");
    }
}

#[test]
fn painting_outside_the_surface_is_clipped() {
    let (width, height) = (20, 10);
    let mut pixels = vec![0u32; width * height];
    let mut surface = Surface { pixels: &mut pixels, width, height };
    surface.round_rect(-50.0, -50.0, 500.0, 500.0, 4.0, 0x112233);
    surface.line(-10.0, 5.0, 100.0, 5.0, 3.0, 0xFFFFFF);
    surface.round_rect(5.0, 5.0, 0.0, 3.0, 1.0, 0xFF0000);
    assert_eq!(pixels[0], 0x112233);
    assert_eq!(pixels[5 * width + 10], 0xFFFFFF);
}

#[test]
fn a_bmp_has_the_right_size_and_colours() {
    let file = bmp(&[0xFF0000, 0x00FF00, 0x0000FF, 0x123456, 0, 0], 3, 2);
    assert_eq!(&file[..2], b"BM");
    // Rows of three pixels are padded to twelve bytes.
    assert_eq!(file.len(), 54 + 12 * 2);
    assert_eq!(u32::from_le_bytes(file[2..6].try_into().unwrap()) as usize, file.len());
    // The bottom row comes first; the top row's first pixel is red, stored blue-green-red.
    assert_eq!(&file[54..57], &[0x56, 0x34, 0x12]);
    assert_eq!(&file[66..69], &[0x00, 0x00, 0xFF]);
}

/// Not a check: writes every screen's shapes as a BMP and its text as
/// JSON, for looking at the layout away from Windows.
///   RUST_AEC_SCREENS=/tmp/screens cargo test --lib screen::tests::dump -- --ignored
#[test]
#[ignore]
fn dump() {
    let Ok(dir) = std::env::var("RUST_AEC_SCREENS") else { return };
    let scale: f32 = std::env::var("RUST_AEC_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    std::fs::create_dir_all(&dir).unwrap();
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    for (name, view) in screens() {
        let screen = layout(&view, Pointer::default(), true);
        let (width, height) = pixel_size(scale);
        let mut pixels = vec![0u32; width * height];
        paint(&mut Surface { pixels: &mut pixels, width, height }, &screen, scale);
        std::fs::write(format!("{dir}/{name}.bmp"), bmp(&pixels, width, height)).unwrap();
        let texts: Vec<String> = screen
            .draws
            .iter()
            .filter_map(|d| match d {
                Draw::Text { x, y, w, h, text, font, color, align, fit } => {
                    let (size, weight, underline) = font.spec();
                    Some(format!(
                        "{{\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h},\"text\":{},\"size\":{size},\"weight\":{weight},\
                         \"underline\":{underline},\"color\":{color},\"align\":{},\"fit\":{}}}",
                        quote(text),
                        quote(&format!("{align:?}")),
                        quote(&format!("{fit:?}")),
                    ))
                }
                _ => None,
            })
            .collect();
        std::fs::write(format!("{dir}/{name}.json"), format!("[{}]", texts.join(",\n"))).unwrap();
    }
}
