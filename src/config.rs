// Persistent config stored next to the executable (rust-aec.cfg).
// Format: simple key=value lines.
//
// Device selections (written by the tray menu):
//   mic=<id>  speaker=<id>  output=<id>
//
// Echo-canceller tuning (written by the tray's settings menus; can also be
// edited by hand, then restart rust-aec):
//   suppression=stock|light|minimal|off   default light
//   reference=mono|stereo                 default mono
//   filter_blocks=<13..150>               default 60 (4 ms of room per block)
//   mic_delay_ms=<0..100>                 default 40

use std::collections::HashMap;
use std::path::PathBuf;

pub struct Config {
    pub mic: Option<String>,
    pub speaker: Option<String>,
    pub output: Option<String>,
}

/// How hard the non-linear stage may cut whatever the linear filter leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suppression {
    /// WebRTC defaults: tuned for a microphone close to the mouth. With a
    /// distant mic and loud speakers it gates the talker along with the music.
    Stock,
    /// Suppress only where leftover echo clearly dominates the voice.
    Light,
    /// Barely suppress; leaves more music but never touches the voice.
    Minimal,
    /// Linear cancellation only.
    Off,
}

/// Shortest and longest `filter_blocks` accepted from the config file.
/// The upper limit was 60 until the bench (docs/rust-aec/BENCH.md) showed
/// that on steady noise in the synthetic room 100 blocks reach the noise
/// floor with the linear filter alone, where 60 stop about 10 dB short.
/// 150 gave nothing more than 100.
pub const MIN_FILTER_BLOCKS: usize = 13;
pub const MAX_FILTER_BLOCKS: usize = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tuning {
    pub suppression: Suppression,
    pub stereo_reference: bool,
    pub filter_blocks: usize,
    pub mic_delay_ms: usize,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            suppression: Suppression::Light,
            stereo_reference: false,
            // 240 ms of room. Was 25 until v0.5.0: in the bench 60 blocks never
            // removed less than 25 and removed far more on steady sound, and
            // the owner preferred it by ear on his own setup.
            filter_blocks: 60,
            mic_delay_ms: 40,
        }
    }
}

impl Tuning {
    /// Parse tuning keys from config text; unknown or bad values keep defaults.
    pub fn parse(text: &str) -> Self {
        let map = parse_lines(text);
        let mut t = Self::default();
        if let Some(v) = map.get("suppression") {
            t.suppression = match v.to_ascii_lowercase().as_str() {
                "stock" => Suppression::Stock,
                "light" => Suppression::Light,
                "minimal" => Suppression::Minimal,
                "off" => Suppression::Off,
                _ => t.suppression,
            };
        }
        if let Some(v) = map.get("reference") {
            t.stereo_reference = match v.to_ascii_lowercase().as_str() {
                "stereo" => true,
                "mono" => false,
                _ => t.stereo_reference,
            };
        }
        if let Some(n) = map.get("filter_blocks").and_then(|v| v.parse::<usize>().ok()) {
            t.filter_blocks = n.clamp(MIN_FILTER_BLOCKS, MAX_FILTER_BLOCKS);
        }
        if let Some(n) = map.get("mic_delay_ms").and_then(|v| v.parse::<usize>().ok()) {
            t.mic_delay_ms = n.min(100);
        }
        t
    }
}

impl Suppression {
    /// The value as written in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Suppression::Stock => "stock",
            Suppression::Light => "light",
            Suppression::Minimal => "minimal",
            Suppression::Off => "off",
        }
    }
}

const DEVICE_KEYS: [&str; 3] = ["mic", "speaker", "output"];
const TUNING_KEYS: [&str; 4] = ["suppression", "reference", "filter_blocks", "mic_delay_ms"];

/// The folder the executable is in: where the config file lives, and the
/// calibration folder.
pub fn exe_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.to_path_buf())
}

fn config_path() -> Option<PathBuf> {
    Some(exe_dir()?.join("rust-aec.cfg"))
}

fn read_text() -> Option<String> {
    std::fs::read_to_string(config_path()?).ok()
}

fn parse_lines(text: &str) -> HashMap<&str, &str> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim(), v.trim());
        }
    }
    map
}

pub fn load() -> Config {
    let text = read_text().unwrap_or_default();
    let map = parse_lines(&text);
    Config {
        mic: map.get("mic").map(|s| s.to_string()),
        speaker: map.get("speaker").map(|s| s.to_string()),
        output: map.get("output").map(|s| s.to_string()),
    }
}

pub fn load_tuning() -> Tuning {
    Tuning::parse(&read_text().unwrap_or_default())
}

/// Rebuild the config text with new device lines, keeping every other line
/// (tuning keys, comments) exactly as the user wrote it.
fn merge_devices(
    existing: &str,
    mic: Option<&str>,
    speaker: Option<&str>,
    output: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    if let Some(id) = mic {
        lines.push(format!("mic={id}"));
    }
    if let Some(id) = speaker {
        lines.push(format!("speaker={id}"));
    }
    if let Some(id) = output {
        lines.push(format!("output={id}"));
    }
    for line in existing.lines() {
        let key = line.split_once('=').map(|(k, _)| k.trim()).unwrap_or("");
        if !DEVICE_KEYS.contains(&key) && !line.trim().is_empty() {
            lines.push(line.to_string());
        }
    }
    lines.join("\n")
}

pub fn save(mic: Option<&str>, speaker: Option<&str>, output: Option<&str>) {
    let Some(path) = config_path() else { return };
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::write(path, merge_devices(&existing, mic, speaker, output));
}

/// Rebuild the config text with the four tuning keys set to `t`, keeping
/// every other line (device selections, comments) as it is. All four keys
/// are written, defaults included, so the file says what is in use.
fn merge_tuning(existing: &str, t: Tuning) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in existing.lines() {
        let trimmed = line.trim();
        let key = if trimmed.starts_with('#') {
            ""
        } else {
            trimmed.split_once('=').map(|(k, _)| k.trim()).unwrap_or("")
        };
        if !TUNING_KEYS.contains(&key) && !trimmed.is_empty() {
            lines.push(line.to_string());
        }
    }
    lines.push(format!("suppression={}", t.suppression.key()));
    lines.push(format!("reference={}", if t.stereo_reference { "stereo" } else { "mono" }));
    lines.push(format!("filter_blocks={}", t.filter_blocks));
    lines.push(format!("mic_delay_ms={}", t.mic_delay_ms));
    lines.join("\n")
}

/// Write the tuning keys to the config file. The engine reads them when it
/// next builds its canceller.
pub fn save_tuning(t: Tuning) {
    let Some(path) = config_path() else { return };
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::write(path, merge_tuning(&existing, t));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_tuning_reads_back_and_keeps_the_other_lines() {
        let t = Tuning { suppression: Suppression::Minimal, stereo_reference: true, filter_blocks: 60, mic_delay_ms: 20 };
        let before = "mic=a\n# my note\nsuppression=stock\nspeaker=b\n filter_blocks = 13 \noutput=c\nunknown=kept";
        let after = merge_tuning(before, t);
        assert_eq!(Tuning::parse(&after), t);
        // Device lines, the comment and the unknown key survive, in order.
        let kept: Vec<&str> = after.lines().take(5).collect();
        assert_eq!(kept, ["mic=a", "# my note", "speaker=b", "output=c", "unknown=kept"]);
        // Each tuning key appears once.
        for key in TUNING_KEYS {
            assert_eq!(after.lines().filter(|l| l.starts_with(&format!("{key}="))).count(), 1, "{key}");
        }
        // Saving devices afterwards keeps the tuning, and the other way round.
        let devices = merge_devices(&after, Some("x"), None, Some("z"));
        assert_eq!(Tuning::parse(&devices), t);
        let again = merge_tuning(&devices, Tuning::default());
        assert_eq!(Tuning::parse(&again), Tuning::default());
        assert!(again.contains("mic=x") && again.contains("output=z") && again.contains("# my note"));
        // An empty file gets just the four keys.
        assert_eq!(merge_tuning("", t).lines().count(), 4);
    }

    #[test]
    fn a_commented_out_tuning_line_is_kept_as_a_comment() {
        let after = merge_tuning("# filter_blocks=60 was too slow", Tuning::default());
        assert!(after.starts_with("# filter_blocks=60 was too slow\n"));
        assert_eq!(Tuning::parse(&after), Tuning::default());
    }

    #[test]
    fn suppression_keys_parse_back() {
        for s in [Suppression::Stock, Suppression::Light, Suppression::Minimal, Suppression::Off] {
            assert_eq!(Tuning::parse(&format!("suppression={}", s.key())).suppression, s);
        }
    }

    #[test]
    fn defaults_when_file_has_only_devices() {
        assert_eq!(Tuning::parse("mic=a\nspeaker=b\noutput=c"), Tuning::default());
    }

    #[test]
    fn parses_and_clamps_tuning() {
        let t = Tuning::parse(
            "suppression = Minimal\nreference=stereo\nfilter_blocks=500\nmic_delay_ms=25\n# suppression=off",
        );
        assert_eq!(t.suppression, Suppression::Minimal);
        assert!(t.stereo_reference);
        assert_eq!(t.filter_blocks, 150);
        assert_eq!(Tuning::parse("filter_blocks=100").filter_blocks, 100);
        assert_eq!(Tuning::parse("filter_blocks=2").filter_blocks, 13);
        assert_eq!(t.mic_delay_ms, 25);
    }

    #[test]
    fn bad_values_fall_back_to_defaults() {
        let t = Tuning::parse("suppression=loud\nreference=5.1\nfilter_blocks=abc");
        assert_eq!(t, Tuning::default());
    }

    #[test]
    fn saving_devices_keeps_tuning_lines() {
        let before = "mic=old\nsuppression=off\n# my note\noutput=x\nreference=stereo";
        let after = merge_devices(before, Some("new"), None, Some("y"));
        assert_eq!(after, "mic=new\noutput=y\nsuppression=off\n# my note\nreference=stereo");
        assert_eq!(Tuning::parse(&after).suppression, Suppression::Off);
    }
}
