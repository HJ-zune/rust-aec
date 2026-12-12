pub fn resize_zeroed(buf: &mut Vec<f32>, len: usize) {
    buf.resize(len, 0.0);
    buf.fill(0.0);
}

pub unsafe fn convert_to_f32_mono_into(
    buffer: *const u8,
    frames: usize,
    channels: usize,
    bits: u16,
    out: &mut Vec<f32>,
) {
    resize_zeroed(out, frames);

    match bits {
        32 => {
            let data =
                unsafe { std::slice::from_raw_parts(buffer as *const f32, frames * channels) };
            for (i, frame) in data.chunks(channels).enumerate() {
                let sum: f32 = frame.iter().sum();
                out[i] = sum / channels as f32;
            }
        }
        16 => {
            let data =
                unsafe { std::slice::from_raw_parts(buffer as *const i16, frames * channels) };
            for (i, frame) in data.chunks(channels).enumerate() {
                let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                out[i] = sum / channels as f32;
            }
        }
        _ => {}
    }
}

pub fn resample_into(input: &[f32], from_rate: usize, to_rate: usize, out: &mut Vec<f32>) {
    if from_rate == to_rate || input.is_empty() {
        out.resize(input.len(), 0.0);
        out.copy_from_slice(input);
        return;
    }

    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((input.len() as f64) / ratio).ceil() as usize;
    out.resize(out_len, 0.0);

    for (i, sample) in out.iter_mut().enumerate() {
        let src_idx = i as f64 * ratio;
        let idx = src_idx as usize;
        let frac = (src_idx - idx as f64) as f32;
        let s0 = input[idx.min(input.len() - 1)];
        let s1 = input[(idx + 1).min(input.len() - 1)];
        *sample = s0 + frac * (s1 - s0);
    }
}

/// Convert a device buffer to interleaved stereo f32 (L, R per frame).
///
/// Mono devices are duplicated. On surround devices the front pair is kept and
/// the remaining channels are folded equally into both sides.
pub unsafe fn convert_to_f32_stereo_into(
    buffer: *const u8,
    frames: usize,
    channels: usize,
    bits: u16,
    out: &mut Vec<f32>,
) {
    resize_zeroed(out, frames * 2);
    if channels == 0 {
        return;
    }

    let mut put = |i: usize, frame: &mut dyn Iterator<Item = f32>| {
        let l = frame.next().unwrap_or(0.0);
        let r = if channels >= 2 { frame.next().unwrap_or(0.0) } else { l };
        let rest: f32 = frame.sum();
        let fold = if channels > 2 { rest / (channels - 2) as f32 * 0.5 } else { 0.0 };
        out[2 * i] = l + fold;
        out[2 * i + 1] = r + fold;
    };

    match bits {
        32 => {
            let data =
                unsafe { std::slice::from_raw_parts(buffer as *const f32, frames * channels) };
            for (i, frame) in data.chunks(channels).enumerate() {
                put(i, &mut frame.iter().copied());
            }
        }
        16 => {
            let data =
                unsafe { std::slice::from_raw_parts(buffer as *const i16, frames * channels) };
            for (i, frame) in data.chunks(channels).enumerate() {
                put(i, &mut frame.iter().map(|&s| s as f32 / 32768.0));
            }
        }
        _ => {}
    }
}

/// Resample interleaved stereo. `left` and `right` are scratch buffers.
pub fn resample_stereo_into(
    input: &[f32],
    from_rate: usize,
    to_rate: usize,
    left: &mut Vec<f32>,
    right: &mut Vec<f32>,
    scratch: &mut Vec<f32>,
    out: &mut Vec<f32>,
) {
    scratch.clear();
    scratch.extend(input.iter().step_by(2));
    resample_into(scratch, from_rate, to_rate, left);
    scratch.clear();
    scratch.extend(input.iter().skip(1).step_by(2));
    resample_into(scratch, from_rate, to_rate, right);

    out.clear();
    out.reserve(left.len() * 2);
    for (l, r) in left.iter().zip(right.iter()) {
        out.push(*l);
        out.push(*r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_conversion_keeps_sides_apart() {
        let dev: [f32; 6] = [0.1, -0.2, 0.3, -0.4, 0.5, -0.6];
        let mut out = Vec::new();
        unsafe { convert_to_f32_stereo_into(dev.as_ptr() as *const u8, 3, 2, 32, &mut out) };
        assert_eq!(out, dev);
    }

    #[test]
    fn mono_device_is_duplicated() {
        let dev: [i16; 2] = [16384, -16384];
        let mut out = Vec::new();
        unsafe { convert_to_f32_stereo_into(dev.as_ptr() as *const u8, 2, 1, 16, &mut out) };
        assert_eq!(out, [0.5, 0.5, -0.5, -0.5]);
    }

    #[test]
    fn surround_folds_extra_channels_into_both_sides() {
        let dev: [f32; 4] = [0.2, 0.4, 0.1, 0.3];
        let mut out = Vec::new();
        unsafe { convert_to_f32_stereo_into(dev.as_ptr() as *const u8, 1, 4, 32, &mut out) };
        assert!((out[0] - 0.3).abs() < 1e-6 && (out[1] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn stereo_resample_halves_rate() {
        let input: Vec<f32> = (0..8).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let (mut l, mut r, mut s, mut out) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        resample_stereo_into(&input, 96_000, 48_000, &mut l, &mut r, &mut s, &mut out);
        assert_eq!(out, [0.0, -0.0, 2.0, -2.0, 4.0, -4.0, 6.0, -6.0]);
    }
}
