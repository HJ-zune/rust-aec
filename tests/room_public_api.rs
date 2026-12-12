// The room model as another crate sees it: what the tuning sweep will call.

use rust_aec::bench::room::{MusicKind, RoomIr, SceneSpec, analyze, scene_levels, scene_voice_activity};
use rust_aec::bench::{SAMPLE_RATE, SegmentKind};

#[test]
fn a_sweep_can_build_scenes_without_knowing_the_details() {
    let timeline = [(SegmentKind::Silence, 0.5), (SegmentKind::MusicOnly, 2.0), (SegmentKind::DoubleTalk, 3.0), (SegmentKind::VoiceOnly, 1.0)];
    let specs = [
        SceneSpec::synthetic(),
        SceneSpec::synthetic().with_drift_ppm(50.0),
        SceneSpec::synthetic_talker_moves(2.0),
        SceneSpec::synthetic().with_music(MusicKind::Sweep, 0.0).with_voice_to_echo_db(0.0),
    ];
    for spec in specs {
        let scene = spec.with_timeline(&timeline).build();
        assert!(scene.len() >= 6 * SAMPLE_RATE && scene.len() <= 13 * SAMPLE_RATE / 2);
        assert_eq!(scene.reference.len(), 2 * scene.mic.len());
        assert!((0..scene.len()).all(|i| scene.mic[i] == scene.echo[i] + scene.voice[i] + scene.noise[i]));
        assert_eq!(scene.segments.len(), 4);
        let levels = scene_levels(&scene);
        assert!((levels.voice_dbfs.unwrap() + 35.0).abs() < 0.5 && (levels.noise_dbfs + 57.0).abs() < 0.5);
        assert_eq!(scene_voice_activity(&scene).len(), scene.len());
    }
    // The private scene is there or it is not; either way nothing breaks.
    match SceneSpec::private() {
        Some(spec) => assert!(!spec.with_timeline(&timeline).build().is_empty()),
        None => println!("no private room on this machine: synthetic only"),
    }
}

#[test]
fn calibrate_can_read_a_room_from_its_impulse_response() {
    let room = RoomIr::synthetic().with_direct_at(960);
    let facts = analyze(&room.combined());
    println!("direct sound at {:.2} ms; echo loses 10/20/30 dB in {:.0?} ms", facts.direct_ms, facts.decay_ms);
    assert!((facts.direct_ms - 20.0).abs() < 0.05);
    let [t10, t20, t30] = facts.decay_ms.map(|t| t.unwrap());
    assert!(t10 < t20 && t20 < t30);
    assert!((t10 - 65.0).abs() < 7.0 && (t20 - 160.0).abs() < 16.0 && (t30 - 263.0).abs() < 27.0);
}
