use super::samples::{Feed, Sound, outcome, screens};
use super::*;
use crate::config::Tuning;

fn start_enabled(flow: &Flow) -> bool {
    flow.view().buttons.iter().any(|b| b.action == Action::Primary && b.enabled)
}

fn status(flow: &Flow) -> Status {
    flow.view().status.expect("a status line")
}

/// A flow with the music take made, waiting for the voice step.
fn at_voice_step(feed: &mut Feed) -> Flow {
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, MUSIC_SECONDS);
    assert_eq!(flow.stage(), Stage::VoiceCheck);
    flow
}

/// A flow at the result for someone on the default settings.
fn at_result(feed: &mut Feed, current: Tuning) -> Flow {
    let mut flow = at_voice_step(feed);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);
    assert!(matches!(flow.take_effect(), Some(Effect::Analyse { .. })));
    flow.analysed(Ok(outcome(current)), Some("report.txt".into()));
    assert_eq!(flow.stage(), Stage::Result);
    flow
}

#[test]
fn start_does_nothing_until_music_is_playing() {
    let mut feed = Feed::new();
    let mut flow = Flow::new();
    assert_eq!(status(&flow).tone, Tone::Idle);
    feed.play(&mut flow, Sound::Quiet, 3.0);
    assert!(!start_enabled(&flow));
    assert_eq!(status(&flow).text, "Waiting for music...");
    flow.press(Action::Primary);
    assert_eq!(flow.stage(), Stage::MusicCheck);

    feed.play(&mut flow, Sound::Music, 1.5);
    assert!(start_enabled(&flow));
    assert_eq!(status(&flow).tone, Tone::Good);
    flow.press(Action::Primary);
    assert_eq!(flow.stage(), Stage::MusicTake);
}

#[test]
fn waiting_a_long_time_for_music_adds_a_hint() {
    let mut feed = Feed::new();
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Quiet, 9.0);
    assert_eq!(status(&flow).tone, Tone::Warn);
    assert!(status(&flow).text.contains("Speaker in the tray menu"));
}

#[test]
fn a_take_counts_down_and_fills_the_strip_from_the_left() {
    let mut feed = Feed::new();
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    assert_eq!(flow.view().countdown.as_deref(), Some("0:40"));
    assert!(flow.view().buttons.is_empty());
    feed.play(&mut flow, Sound::Music, 10.0);
    let view = flow.view();
    assert_eq!(view.countdown.as_deref(), Some("0:30"));
    assert_eq!(status(&flow).tone, Tone::Live);
    let Strip::Recording { bars } = view.strip else { panic!("not recording") };
    assert_eq!(bars.len(), BARS / 4);
    assert!(bars.iter().all(|h| *h > 0.1 && *h <= 1.0));
    // A song's level moves, and the strip shows it.
    let (low, high) = bars.iter().fold((1.0f32, 0.0f32), |(lo, hi), h| (lo.min(*h), hi.max(*h)));
    assert!(high - low > 0.15, "bars from {low} to {high}");
}

#[test]
fn the_whole_flow_hands_over_two_full_takes_and_applies_only_when_asked() {
    let mut feed = Feed::new();
    let mut flow = at_voice_step(&mut feed);
    assert!(flow.take_effect().is_none());
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    assert_eq!(flow.view().countdown.as_deref(), Some("0:20"));
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);

    assert_eq!(flow.stage(), Stage::Working);
    assert!(!flow.wants_audio());
    let Some(Effect::Analyse { music, voice }) = flow.take_effect() else { panic!("no analysis asked for") };
    assert_eq!(music.mic.len(), (MUSIC_SECONDS * SAMPLE_RATE as f64) as usize);
    assert_eq!(music.reference.len(), music.mic.len() * REF_CHANNELS);
    assert_eq!(voice.mic.len(), (VOICE_SECONDS * SAMPLE_RATE as f64) as usize);

    flow.progress(12, 30);
    assert_eq!(flow.view().strip, Strip::Progress { done: 12, total: 30 });
    assert_eq!(status(&flow).text, "12 of 30 settings tried");

    let result = outcome(Tuning::default());
    let best = result.best.measured.tuning;
    flow.analysed(Ok(result), Some("report.txt".into()));
    let view = flow.view();
    assert_eq!(view.title, "Found a better setting");
    let labels: Vec<&str> = view.buttons.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Use this setting", "Calibrate again"]);
    let Strip::Compare { rows, .. } = &view.strip else { panic!("no comparison") };
    assert_eq!(rows.len(), 2);
    assert!(rows[1].strong && rows[1].db > rows[0].db);
    assert!(flow.take_effect().is_none(), "nothing is applied before the press");

    flow.press(Action::Primary);
    assert_eq!(flow.take_effect(), Some(Effect::Apply(best)));
    let view = flow.view();
    assert_eq!(view.title, "Setting applied");
    assert_eq!(view.buttons[0].kind, ButtonKind::Done);
    assert!(!view.buttons[0].enabled);
    flow.press(Action::Primary);
    assert!(flow.take_effect().is_none(), "a second press applies nothing");
}

#[test]
fn music_that_stops_throws_the_take_away_and_says_why() {
    let mut feed = Feed::new();
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 12.0);
    feed.play(&mut flow, Sound::Quiet, 3.2);
    assert_eq!(flow.stage(), Stage::MusicCheck);
    assert_eq!(flow.view().title, "The music stopped");
    assert!(!start_enabled(&flow));

    // The next take starts from nothing.
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    assert_eq!(flow.view().countdown.as_deref(), Some("0:40"));
    assert_eq!(flow.view().title, "Recording the music");
}

#[test]
fn a_short_gap_between_two_songs_is_not_the_music_stopping() {
    let mut feed = Feed::new();
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 10.0);
    feed.play(&mut flow, Sound::Quiet, 2.0);
    feed.play(&mut flow, Sound::Music, 10.0);
    assert_eq!(flow.stage(), Stage::MusicTake);
}

#[test]
fn the_voice_step_waits_for_silent_speakers() {
    let mut feed = Feed::new();
    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Music, 2.0);
    assert!(!start_enabled(&flow));
    assert_eq!(status(&flow).tone, Tone::Warn);
    flow.press(Action::Primary);
    assert_eq!(flow.stage(), Stage::VoiceCheck);

    feed.play(&mut flow, Sound::Quiet, 1.2);
    assert!(start_enabled(&flow));
    assert_eq!(status(&flow).tone, Tone::Good);
}

#[test]
fn music_during_the_voice_take_throws_it_away_but_a_blip_does_not() {
    let mut feed = Feed::new();
    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, 4.0);
    feed.play(&mut flow, Sound::Music, 0.3);
    feed.play(&mut flow, Sound::Talking, 4.0);
    assert_eq!(flow.stage(), Stage::VoiceTake);

    feed.play(&mut flow, Sound::Music, 1.5);
    assert_eq!(flow.stage(), Stage::VoiceCheck);
    assert_eq!(flow.view().title, "Something was playing");
}

#[test]
fn a_voice_take_without_talking_is_asked_for_again_and_the_music_take_is_kept() {
    let mut feed = Feed::new();
    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Quiet, 5.0);
    assert_eq!(status(&flow).text, "Can't hear you. Keep talking.");
    feed.play(&mut flow, Sound::Quiet, VOICE_SECONDS - 5.0);
    assert_eq!(flow.stage(), Stage::VoiceCheck);
    assert_eq!(flow.view().title, "Didn't hear you");
    assert!(flow.take_effect().is_none());

    feed.play(&mut flow, Sound::Quiet, 1.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);
    assert!(matches!(flow.take_effect(), Some(Effect::Analyse { .. })));
}

#[test]
fn talking_before_pressing_start_does_not_spoil_the_take() {
    let mut feed = Feed::new();
    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Talking, 3.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);
    assert_eq!(flow.stage(), Stage::Working);
}

#[test]
fn a_muted_microphone_is_named_once_music_plays_and_ends_a_music_take() {
    let mut feed = Feed::new();
    let mut flow = Flow::new();
    // Silent with nothing playing: that may be a noise gate, so no alarm.
    feed.play(&mut flow, Sound::Muted, 2.0);
    assert_eq!(status(&flow).text, "Waiting for music...");
    feed.play(&mut flow, Sound::MusicMuted, 1.5);
    assert_eq!(status(&flow).text, "Music is playing, but your microphone hears nothing. Is it muted?");
    assert!(!start_enabled(&flow));
    flow.press(Action::Primary);
    assert_eq!(flow.stage(), Stage::MusicCheck);

    // Muted in the middle of the music take.
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 5.0);
    feed.play(&mut flow, Sound::MusicMuted, 1.6);
    assert_eq!(flow.stage(), Stage::MusicCheck);
    assert_eq!(flow.view().title, "The microphone went silent");
}

#[test]
fn a_gated_microphone_gets_through_the_voice_step() {
    let mut feed = Feed::new();
    let mut flow = at_voice_step(&mut feed);
    // Digital silence while waiting does not block Start.
    feed.play(&mut flow, Sound::Muted, 1.5);
    assert!(start_enabled(&flow));
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::TalkingGated, VOICE_SECONDS);
    assert_eq!(flow.stage(), Stage::Working);

    // A microphone that stays muted is "didn't hear you", not a crash.
    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Muted, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Muted, VOICE_SECONDS);
    assert_eq!(flow.stage(), Stage::VoiceCheck);
    assert_eq!(flow.view().title, "Didn't hear you");
}

#[test]
fn no_audio_from_the_engine_is_reported_and_ends_a_take() {
    let mut flow = Flow::new();
    assert_eq!(status(&flow).text, "Opening the microphone...");
    flow.tick(3.0);
    assert_eq!(status(&flow).tone, Tone::Warn);
    assert!(status(&flow).text.starts_with("No sound is arriving"));

    let mut feed = Feed::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 5.0);
    flow.tick(4.5);
    assert_eq!(flow.stage(), Stage::MusicCheck);
    assert_eq!(flow.view().title, "The sound cut out");

    // Lost audio in the middle of a take does the same.
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 5.0);
    flow.audio(&[0.1; FRAME_SIZE * REF_CHANNELS], &[0.1; FRAME_SIZE], true);
    assert_eq!(flow.stage(), Stage::MusicCheck);
}

#[test]
fn calibrate_again_and_try_again_start_from_the_top() {
    let mut feed = Feed::new();
    let mut flow = at_result(&mut feed, Tuning::default());
    flow.press(Action::Secondary);
    assert_eq!(flow.stage(), Stage::MusicCheck);
    assert_eq!(flow.view().title, "Play some music");
    assert!(flow.wants_audio());
    assert!(flow.take_effect().is_none());

    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);
    flow.analysed(Err("no voice was heard during the voice step".into()), None);
    let view = flow.view();
    assert_eq!(view.title, "Calibration didn't finish");
    assert!(view.body.starts_with("No voice was heard during the voice step. "));
    flow.press(Action::Primary);
    assert_eq!(flow.stage(), Stage::MusicCheck);
}

#[test]
fn the_best_setting_already_in_use_leaves_nothing_to_apply() {
    let mut feed = Feed::new();
    let best = outcome(Tuning::default()).best.measured.tuning;
    let mut flow = at_result(&mut feed, best);
    let view = flow.view();
    assert_eq!(view.title, "Already on the best setting");
    let labels: Vec<&str> = view.buttons.iter().map(|b| b.label.as_str()).collect();
    assert_eq!(labels, ["Calibrate again"]);
    flow.press(Action::Primary);
    assert!(flow.take_effect().is_none());
}

#[test]
fn the_report_link_opens_the_report_and_a_warning_takes_its_place() {
    let mut feed = Feed::new();
    let mut flow = at_result(&mut feed, Tuning::default());
    let link = flow.view().link.expect("a link to the report");
    assert_eq!(link.path, "report.txt");
    flow.press(Action::OpenReport);
    assert_eq!(flow.take_effect(), Some(Effect::OpenReport("report.txt".into())));

    let mut flow = at_voice_step(&mut feed);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);
    let mut result = outcome(Tuning::default());
    result.warnings.push("The microphone clipped. Lower its gain and calibrate again.".into());
    flow.analysed(Ok(result), Some("report.txt".into()));
    let view = flow.view();
    assert!(view.link.is_none());
    assert_eq!(view.status.map(|s| s.tone), Some(Tone::Warn));
}

#[test]
fn the_screens_name_the_seconds_that_are_really_recorded() {
    let all = screens();
    let body = |wanted: &str| all.iter().find(|(name, _)| *name == wanted).map(|(_, v)| v.body.clone()).unwrap();
    let (music, voice) = (format!("{MUSIC_SECONDS:.0} seconds"), format!("{VOICE_SECONDS:.0} seconds"));
    assert!(body("01-music-waiting").contains(&music) && body("01-music-waiting").contains(&voice));
    assert!(body("05-voice-ready").contains(&voice));
    assert!(body("11-music-stopped").contains(&music));
}

#[test]
fn steady_noise_is_not_talking_however_loud() {
    assert_eq!(talk_seconds(&[]), 0.0);
    assert_eq!(talk_seconds(&[-57.0; 200]), 0.0);
    assert_eq!(talk_seconds(&[-30.0; 200]), 0.0);
    assert_eq!(talk_seconds(&[-120.0; 200]), 0.0);
    let mut blocks = vec![-55.0f32; 200];
    for b in blocks.iter_mut().take(80) {
        *b = -30.0;
    }
    assert!((talk_seconds(&blocks) - 8.0).abs() < 1e-9);
}

#[test]
fn every_screen_is_short_and_never_offers_a_way_to_give_up() {
    let all = screens();
    assert!(all.len() >= 15);
    let mut names: Vec<&str> = all.iter().map(|(name, _)| *name).collect();
    names.dedup();
    assert_eq!(names.len(), all.len(), "screen names repeat");

    for (name, view) in &all {
        assert!(!view.title.is_empty() && view.title.chars().count() <= 28, "{name}: title {:?}", view.title);
        assert!(view.body.chars().count() <= 150, "{name}: body is {} characters", view.body.chars().count());
        if let Some(status) = &view.status {
            assert!(status.text.chars().count() <= 110, "{name}: status {:?}", status.text);
        }
        assert!(view.buttons.len() <= 2, "{name}: more than two buttons");
        for button in &view.buttons {
            let label = button.label.to_lowercase();
            assert!(!["close", "cancel", "ok", "no", "exit"].contains(&label.as_str()), "{name}: button {label:?}");
        }
        // One primary action at most, and it comes first.
        let primaries = view.buttons.iter().filter(|b| b.kind == ButtonKind::Primary).count();
        assert!(primaries <= 1, "{name}");
        if primaries == 1 {
            assert_eq!(view.buttons[0].kind, ButtonKind::Primary, "{name}");
        }
    }

    let by_name = |wanted: &str| all.iter().find(|(name, _)| *name == wanted).map(|(_, v)| v.clone()).unwrap();
    assert_eq!(by_name("01-music-waiting").title, "Play some music");
    assert_eq!(by_name("03-music-recording").countdown.as_deref(), Some("0:23"));
    assert_eq!(by_name("06-voice-recording").countdown.as_deref(), Some("0:12"));
    assert_eq!(by_name("11-music-stopped").title, "The music stopped");
    assert_eq!(by_name("13-voice-didnt-hear-you").title, "Didn't hear you");
    assert!(by_name("14-microphone-muted").status.unwrap().text.ends_with("Is it muted?"));
}
