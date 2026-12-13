// What the tray's settings menus show and what a click on them does.
//
// Kept apart from the Win32 code in tray.rs so it builds and is tested on
// any OS: tray.rs only turns these lists into menu items and hands a clicked
// id back to `apply`.
//
// Two levels:
//   "Music removal"  one plain choice for everyday use (the suppression level)
//   "Advanced"       the four tuning keys as they are in rust-aec.cfg

use crate::config::{Suppression, Tuning};

/// First menu id used here. Ids up to `ID_BASE + ID_SPAN` belong to this module.
pub const ID_BASE: u32 = 4000;
pub const ID_SPAN: u32 = 100;

const ID_SIMPLE: u32 = ID_BASE;
const ID_SIMPLE_CUSTOM: u32 = ID_BASE + 9;
const ID_SUPPRESSION: u32 = ID_BASE + 10;
const ID_FILTER: u32 = ID_BASE + 20;
const ID_FILTER_CUSTOM: u32 = ID_BASE + 29;
const ID_REFERENCE: u32 = ID_BASE + 30;
const ID_MIC_DELAY: u32 = ID_BASE + 40;
const ID_MIC_DELAY_CUSTOM: u32 = ID_BASE + 49;
const ID_RESET: u32 = ID_BASE + 90;

/// The everyday choice, in the order shown. `stock` is last and carries a
/// warning: in the bench it cut 35% to 83% of a quiet voice.
const SIMPLE: [(Suppression, &str); 3] = [
    (Suppression::Minimal, "Cleanest voice"),
    (Suppression::Light, "Balanced"),
    (Suppression::Stock, "Least music (can cut quiet speech)"),
];

const SUPPRESSION: [(Suppression, &str); 4] = [
    (Suppression::Stock, "Stock (strongest, WebRTC's own)"),
    (Suppression::Light, "Light"),
    (Suppression::Minimal, "Minimal"),
    (Suppression::Off, "Off (linear filter only)"),
];

/// Filter lengths offered, in blocks of 4 ms.
pub const FILTER_BLOCKS: [usize; 5] = [25, 40, 60, 100, 150];

/// Microphone delays offered, in ms. 0 is left out on purpose: in the bench
/// it broke the canceller, and it stays reachable through the config file.
pub const MIC_DELAY_MS: [usize; 4] = [20, 40, 60, 100];

/// One clickable line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: u32,
    pub label: String,
    /// Shown with a radio mark.
    pub checked: bool,
    /// Greyed-out lines only report a value; clicking them does nothing.
    pub enabled: bool,
}

/// A submenu of choices of which one is ticked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Name plus the current value, so the setting can be read without
    /// opening the submenu: "Music removal: Balanced".
    pub label: String,
    pub items: Vec<Item>,
}

/// Everything the tray shows for tuning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsMenu {
    /// Top-level submenu.
    pub simple: Group,
    /// Submenus inside "Advanced".
    pub advanced: Vec<Group>,
    /// Last line of "Advanced".
    pub reset: Item,
}

fn mark_default(label: &str, is_default: bool) -> String {
    if is_default { format!("{label} (default)") } else { label.to_string() }
}

fn choice(id: u32, label: &str, checked: bool, is_default: bool) -> Item {
    Item { id, label: mark_default(label, is_default), checked, enabled: true }
}

/// A greyed, ticked line for a value the menu does not offer (set by hand
/// in the config file).
fn custom(id: u32, label: String) -> Item {
    Item { id, label, checked: true, enabled: false }
}

fn filter_label(blocks: usize) -> String {
    format!("{} ms of room ({} blocks)", blocks * 4, blocks)
}

/// The everyday name of a suppression level, as "Music removal" shows it.
pub fn simple_name(s: Suppression) -> &'static str {
    match s {
        Suppression::Minimal => "Cleanest voice",
        Suppression::Light => "Balanced",
        Suppression::Stock => "Least music",
        Suppression::Off => "Suppression off",
    }
}

/// A tuning in the words of the menus: "Balanced, filter 240 ms, mono".
pub fn describe(t: Tuning) -> String {
    format!(
        "{}, filter {} ms, {}",
        simple_name(t.suppression),
        t.filter_blocks * 4,
        if t.stereo_reference { "stereo" } else { "mono" }
    )
}

/// Build the menus for the tuning in use.
pub fn build(t: Tuning) -> SettingsMenu {
    let d = Tuning::default();

    // Music removal.
    let mut items: Vec<Item> = SIMPLE
        .iter()
        .enumerate()
        .map(|(i, (s, label))| choice(ID_SIMPLE + i as u32, label, *s == t.suppression, *s == d.suppression))
        .collect();
    let current = SIMPLE.iter().find(|(s, _)| *s == t.suppression).map(|(_, label)| *label);
    if current.is_none() {
        items.push(custom(ID_SIMPLE_CUSTOM, "Custom (see Advanced)".to_string()));
    }
    let simple = Group {
        label: format!("Music removal: {}", current.map_or("Custom", |l| l.split(" (").next().unwrap_or(l))),
        items,
    };

    // Advanced: suppression.
    let suppression = Group {
        label: format!(
            "Suppression: {}",
            SUPPRESSION
                .iter()
                .find(|(s, _)| *s == t.suppression)
                .map_or("?", |(_, l)| l.split(" (").next().unwrap_or(l))
        ),
        items: SUPPRESSION
            .iter()
            .enumerate()
            .map(|(i, (s, label))| choice(ID_SUPPRESSION + i as u32, label, *s == t.suppression, *s == d.suppression))
            .collect(),
    };

    // Advanced: filter length.
    let mut items: Vec<Item> = FILTER_BLOCKS
        .iter()
        .enumerate()
        .map(|(i, b)| choice(ID_FILTER + i as u32, &filter_label(*b), *b == t.filter_blocks, *b == d.filter_blocks))
        .collect();
    if !FILTER_BLOCKS.contains(&t.filter_blocks) {
        items.push(custom(ID_FILTER_CUSTOM, format!("{}, from the config file", filter_label(t.filter_blocks))));
    }
    let filter = Group { label: format!("Filter length: {} ms", t.filter_blocks * 4), items };

    // Advanced: reference.
    let reference = Group {
        label: format!("Reference: {}", if t.stereo_reference { "Stereo" } else { "Mono" }),
        items: vec![
            choice(ID_REFERENCE, "Mono", !t.stereo_reference, !d.stereo_reference),
            choice(ID_REFERENCE + 1, "Stereo", t.stereo_reference, d.stereo_reference),
        ],
    };

    // Advanced: microphone delay.
    let mut items: Vec<Item> = MIC_DELAY_MS
        .iter()
        .enumerate()
        .map(|(i, ms)| choice(ID_MIC_DELAY + i as u32, &format!("{ms} ms"), *ms == t.mic_delay_ms, *ms == d.mic_delay_ms))
        .collect();
    if !MIC_DELAY_MS.contains(&t.mic_delay_ms) {
        items.push(custom(ID_MIC_DELAY_CUSTOM, format!("{} ms, from the config file", t.mic_delay_ms)));
    }
    let mic_delay = Group { label: format!("Microphone delay: {} ms", t.mic_delay_ms), items };

    SettingsMenu {
        simple,
        advanced: vec![suppression, filter, reference, mic_delay],
        reset: Item {
            id: ID_RESET,
            label: "Reset to defaults".to_string(),
            checked: false,
            // Nothing to reset when everything is at its default.
            enabled: t != d,
        },
    }
}

/// Whether a menu id belongs to this module.
pub fn owns(id: u32) -> bool {
    (ID_BASE..ID_BASE + ID_SPAN).contains(&id)
}

/// The tuning after a click on `id`. `None` when the id is not a choice
/// (a greyed line, an unknown id) or when the click changes nothing.
pub fn apply(id: u32, t: Tuning) -> Option<Tuning> {
    let pick = |base: u32, len: usize| -> Option<usize> {
        let i = id.checked_sub(base)? as usize;
        (i < len).then_some(i)
    };
    let mut new = t;
    if let Some(i) = pick(ID_SIMPLE, SIMPLE.len()) {
        new.suppression = SIMPLE[i].0;
    } else if let Some(i) = pick(ID_SUPPRESSION, SUPPRESSION.len()) {
        new.suppression = SUPPRESSION[i].0;
    } else if let Some(i) = pick(ID_FILTER, FILTER_BLOCKS.len()) {
        new.filter_blocks = FILTER_BLOCKS[i];
    } else if let Some(i) = pick(ID_REFERENCE, 2) {
        new.stereo_reference = i == 1;
    } else if let Some(i) = pick(ID_MIC_DELAY, MIC_DELAY_MS.len()) {
        new.mic_delay_ms = MIC_DELAY_MS[i];
    } else if id == ID_RESET {
        new = Tuning::default();
    } else {
        return None;
    }
    (new != t).then_some(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_items(m: &SettingsMenu) -> Vec<&Item> {
        let mut v: Vec<&Item> = m.simple.items.iter().collect();
        for g in &m.advanced {
            v.extend(g.items.iter());
        }
        v.push(&m.reset);
        v
    }

    #[test]
    fn defaults_show_one_tick_per_group_and_nothing_to_reset() {
        let m = build(Tuning::default());
        assert_eq!(m.simple.label, "Music removal: Balanced");
        for g in std::iter::once(&m.simple).chain(&m.advanced) {
            let ticked: Vec<&Item> = g.items.iter().filter(|i| i.checked).collect();
            assert_eq!(ticked.len(), 1, "{}", g.label);
            assert!(ticked[0].label.ends_with("(default)"), "{}", ticked[0].label);
            assert!(g.items.iter().all(|i| i.enabled));
        }
        assert!(!m.reset.enabled);
        let labels: Vec<&str> = m.advanced.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Suppression: Light", "Filter length: 240 ms", "Reference: Mono", "Microphone delay: 40 ms"]
        );
    }

    #[test]
    fn ids_are_unique_and_inside_the_span() {
        // A tuning that also brings out every "custom" line.
        let odd = Tuning { suppression: Suppression::Off, stereo_reference: true, filter_blocks: 33, mic_delay_ms: 7 };
        for t in [Tuning::default(), odd] {
            let m = build(t);
            let items = all_items(&m);
            for (i, a) in items.iter().enumerate() {
                assert!(owns(a.id), "{}", a.label);
                for b in &items[i + 1..] {
                    assert_ne!(a.id, b.id, "{} and {}", a.label, b.label);
                }
            }
        }
        assert!(!owns(ID_BASE - 1) && !owns(ID_BASE + ID_SPAN) && !owns(1000) && !owns(9999));
    }

    #[test]
    fn every_enabled_line_selects_itself() {
        let start = Tuning { suppression: Suppression::Off, stereo_reference: true, filter_blocks: 33, mic_delay_ms: 7 };
        for item in all_items(&build(start)) {
            // Greyed lines and the lines already ticked change nothing.
            if !item.enabled || item.checked {
                assert_eq!(apply(item.id, start), None, "{}", item.label);
                continue;
            }
            let after = apply(item.id, start).unwrap_or_else(|| panic!("{} changed nothing", item.label));
            if item.id == ID_RESET {
                assert_eq!(after, Tuning::default());
                continue;
            }
            // After the click the same line is the ticked one of its group.
            let again = build(after);
            let same = all_items(&again).into_iter().find(|i| i.id == item.id).unwrap();
            assert!(same.checked, "{}", item.label);
            // And clicking it again changes nothing.
            assert_eq!(apply(item.id, after), None);
        }
    }

    #[test]
    fn a_click_changes_only_its_own_key() {
        let t = Tuning::default();
        let m = build(t);
        let filter_100 = m.advanced[1].items.iter().find(|i| i.label.starts_with("400 ms")).unwrap();
        assert_eq!(apply(filter_100.id, t), Some(Tuning { filter_blocks: 100, ..t }));
        let cleanest = &m.simple.items[0];
        assert_eq!(cleanest.label, "Cleanest voice");
        assert_eq!(apply(cleanest.id, t), Some(Tuning { suppression: Suppression::Minimal, ..t }));
        let stereo = &m.advanced[2].items[1];
        assert_eq!(apply(stereo.id, t), Some(Tuning { stereo_reference: true, ..t }));
        let delay_100 = m.advanced[3].items.last().unwrap();
        assert_eq!(apply(delay_100.id, t), Some(Tuning { mic_delay_ms: 100, ..t }));
    }

    #[test]
    fn values_from_the_config_file_get_a_greyed_line() {
        let t = Tuning { suppression: Suppression::Off, filter_blocks: 33, mic_delay_ms: 0, ..Tuning::default() };
        let m = build(t);
        assert_eq!(m.simple.label, "Music removal: Custom");
        let custom = m.simple.items.last().unwrap();
        assert!(custom.checked && !custom.enabled && custom.label == "Custom (see Advanced)");
        assert_eq!(m.advanced[0].label, "Suppression: Off");
        assert!(m.advanced[0].items.iter().any(|i| i.checked && i.label.starts_with("Off")));
        let f = m.advanced[1].items.last().unwrap();
        assert_eq!(f.label, "132 ms of room (33 blocks), from the config file");
        assert!(f.checked && !f.enabled);
        let d = m.advanced[3].items.last().unwrap();
        assert_eq!(d.label, "0 ms, from the config file");
        assert!(m.reset.enabled);
        assert_eq!(apply(m.reset.id, t), Some(Tuning::default()));
    }

    #[test]
    fn unknown_ids_do_nothing() {
        let t = Tuning::default();
        for id in [0, 1000, ID_BASE + 3, ID_BASE + 14, ID_BASE + 25, ID_BASE + 32, ID_BASE + 44, ID_BASE + 99, 9999] {
            assert_eq!(apply(id, t), None, "id {id}");
        }
    }

    #[test]
    fn offered_values_are_ones_the_config_accepts() {
        use crate::config::{MAX_FILTER_BLOCKS, MIN_FILTER_BLOCKS};
        assert!(FILTER_BLOCKS.iter().all(|b| (MIN_FILTER_BLOCKS..=MAX_FILTER_BLOCKS).contains(b)));
        assert!(MIC_DELAY_MS.iter().all(|ms| *ms <= 100));
        assert!(FILTER_BLOCKS.contains(&Tuning::default().filter_blocks));
        assert!(MIC_DELAY_MS.contains(&Tuning::default().mic_delay_ms));
    }
}
