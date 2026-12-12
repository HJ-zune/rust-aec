// Minimal WAV reader and writer for the bench and calibrate tools.
//
// Reads PCM (16, 24, 32-bit integer) and IEEE float (32, 64-bit) files,
// including WAVE_FORMAT_EXTENSIBLE headers such as the ones REW exports.
// Writes 32-bit float or 16-bit PCM. Samples are interleaved f32.
//
// Hand-written so the project needs no extra dependency.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

const FORMAT_PCM: u16 = 1;
const FORMAT_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// Decoded audio: interleaved samples in -1.0..1.0.
#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn mono(sample_rate: u32, samples: Vec<f32>) -> Self {
        Self { sample_rate, channels: 1, samples }
    }

    /// Frames (samples per channel).
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }

    /// One channel as its own vector.
    pub fn channel(&self, index: usize) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        self.samples.iter().skip(index).step_by(ch).copied().collect()
    }

    /// All channels averaged to one.
    pub fn to_mono(&self) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        self.samples
            .chunks_exact(ch)
            .map(|f| f.iter().sum::<f32>() / ch as f32)
            .collect()
    }

    /// Interleaved stereo: mono is duplicated, extra channels are dropped.
    pub fn to_stereo_interleaved(&self) -> Vec<f32> {
        let ch = self.channels.max(1) as usize;
        let mut out = Vec::with_capacity(self.frames() * 2);
        for f in self.samples.chunks_exact(ch) {
            out.push(f[0]);
            out.push(if ch >= 2 { f[1] } else { f[0] });
        }
        out
    }
}

/// Output sample format for `write`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    Float32,
    Pcm16,
}

pub fn read(path: impl AsRef<Path>) -> Result<Wav> {
    let path = path.as_ref();
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    decode(&bytes).with_context(|| format!("decoding {}", path.display()))
}

pub fn write(path: impl AsRef<Path>, wav: &Wav, format: SampleFormat) -> Result<()> {
    let path = path.as_ref();
    fs::write(path, encode(wav, format)).with_context(|| format!("writing {}", path.display()))
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

pub fn decode(bytes: &[u8]) -> Result<Wav> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("not a RIFF/WAVE file");
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None; // tag, channels, rate, bits
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(bytes, pos + 4) as usize;
        let body_start = pos + 8;
        // Some writers leave the data size as 0 or too large; clamp to the file.
        let body_end = body_start.saturating_add(size).min(bytes.len());
        let body = &bytes[body_start..body_end];
        match id {
            b"fmt " => {
                if body.len() < 16 {
                    bail!("fmt chunk too short");
                }
                let mut tag = u16_at(body, 0);
                let channels = u16_at(body, 2);
                let rate = u32_at(body, 4);
                let bits = u16_at(body, 14);
                if tag == FORMAT_EXTENSIBLE {
                    if body.len() < 26 {
                        bail!("extensible fmt chunk too short");
                    }
                    // The first two bytes of the sub-format GUID are the real tag.
                    tag = u16_at(body, 24);
                }
                fmt = Some((tag, channels, rate, bits));
            }
            b"data" => {
                data = Some(if size == 0 { &bytes[body_start..] } else { body });
            }
            _ => {}
        }
        // Chunks are padded to an even length.
        pos = body_start.saturating_add(size).saturating_add(size & 1);
    }
    let (tag, channels, sample_rate, bits) = fmt.context("no fmt chunk")?;
    let data = data.context("no data chunk")?;
    if channels == 0 {
        bail!("zero channels");
    }
    let samples: Vec<f32> = match (tag, bits) {
        (FORMAT_PCM, 16) => data
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect(),
        (FORMAT_PCM, 24) => data
            .chunks_exact(3)
            .map(|b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        (FORMAT_PCM, 32) => data
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
            .collect(),
        (FORMAT_FLOAT, 32) => data
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        (FORMAT_FLOAT, 64) => data
            .chunks_exact(8)
            .map(|b| f64::from_le_bytes(b.try_into().unwrap()) as f32)
            .collect(),
        _ => bail!("unsupported WAV format: tag {tag}, {bits} bits"),
    };
    let whole = samples.len() - samples.len() % channels as usize;
    let mut samples = samples;
    samples.truncate(whole);
    Ok(Wav { sample_rate, channels, samples })
}

pub fn encode(wav: &Wav, format: SampleFormat) -> Vec<u8> {
    let (tag, bits) = match format {
        SampleFormat::Float32 => (FORMAT_FLOAT, 32u16),
        SampleFormat::Pcm16 => (FORMAT_PCM, 16u16),
    };
    let channels = wav.channels.max(1);
    let block_align = channels * bits / 8;
    let data_len = wav.samples.len() * (bits as usize / 8);
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&wav.sample_rate.to_le_bytes());
    out.extend_from_slice(&(wav.sample_rate * block_align as u32).to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    match format {
        SampleFormat::Float32 => {
            for s in &wav.samples {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        SampleFormat::Pcm16 => {
            for s in &wav.samples {
                let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_round_trip_is_exact() {
        let wav = Wav { sample_rate: 48_000, channels: 2, samples: vec![0.0, 1.0, -0.5, 0.25, 1e-6, -1.0] };
        let back = decode(&encode(&wav, SampleFormat::Float32)).unwrap();
        assert_eq!(back, wav);
        assert_eq!(back.frames(), 3);
    }

    #[test]
    fn pcm16_round_trip_is_within_one_step() {
        let wav = Wav::mono(44_100, vec![0.0, 0.5, -0.5, 0.999, -1.0]);
        let back = decode(&encode(&wav, SampleFormat::Pcm16)).unwrap();
        assert_eq!(back.sample_rate, 44_100);
        for (a, b) in wav.samples.iter().zip(&back.samples) {
            assert!((a - b).abs() < 1.0 / 16384.0, "{a} vs {b}");
        }
    }

    #[test]
    fn reads_extensible_float_with_extra_chunks() {
        // Header as REW writes it: WAVE_FORMAT_EXTENSIBLE, float sub-format,
        // with an odd-sized unknown chunk before the data.
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF\0\0\0\0WAVE");
        b.extend_from_slice(b"fmt ");
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&FORMAT_EXTENSIBLE.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48_000u32.to_le_bytes());
        b.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(&22u16.to_le_bytes()); // cbSize
        b.extend_from_slice(&32u16.to_le_bytes()); // valid bits
        b.extend_from_slice(&4u32.to_le_bytes()); // channel mask
        b.extend_from_slice(&FORMAT_FLOAT.to_le_bytes()); // sub-format GUID starts with the tag
        b.extend_from_slice(&[0u8; 14]);
        b.extend_from_slice(b"junk");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 0]); // 3 bytes + pad
        b.extend_from_slice(b"data");
        b.extend_from_slice(&8u32.to_le_bytes());
        b.extend_from_slice(&0.5f32.to_le_bytes());
        b.extend_from_slice(&(-0.25f32).to_le_bytes());
        let wav = decode(&b).unwrap();
        assert_eq!(wav, Wav::mono(48_000, vec![0.5, -0.25]));
    }

    #[test]
    fn reads_24_bit_pcm_with_sign() {
        let mut wav = encode(&Wav::mono(48_000, vec![]), SampleFormat::Pcm16);
        wav[34] = 24; // bits per sample
        wav.extend_from_slice(&[0x00, 0x00, 0x40]); // +0.5
        wav.extend_from_slice(&[0x00, 0x00, 0xC0]); // -0.5
        let n = 6u32.to_le_bytes();
        wav[40..44].copy_from_slice(&n);
        assert_eq!(decode(&wav).unwrap().samples, vec![0.5, -0.5]);
    }

    #[test]
    fn channel_helpers() {
        let wav = Wav { sample_rate: 48_000, channels: 2, samples: vec![1.0, 0.0, 0.5, -0.5] };
        assert_eq!(wav.channel(1), vec![0.0, -0.5]);
        assert_eq!(wav.to_mono(), vec![0.5, 0.0]);
        assert_eq!(Wav::mono(48_000, vec![0.25]).to_stereo_interleaved(), vec![0.25, 0.25]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(b"not a wav file at all").is_err());
    }
}
