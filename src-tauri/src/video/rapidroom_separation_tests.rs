use super::*;

#[test]
fn a_clip_without_sound_is_not_waited_for() {
    let clip = |media: &str| {
        serde_json::json!({
            "type": "audio",
            "media": media,
            "start": 0,
            "duration": 1000,
            "separation": {"model": "voice", "levels": [{"value": 1.0}, {"value": 0.0}]}
        })
    };
    let project: VideoProject = serde_json::from_value(serde_json::json!({
        "settings": {"width": 640, "height": 360, "fps": {"num": 30, "den": 1}},
        "media": [
            {"id": "talk", "kind": "video", "path": "/v/talk.mp4"},
            {"id": "silent", "kind": "video", "path": "/v/silent.mp4"}
        ],
        "audioTracks": [{"items": [clip("talk")]}, {"items": [clip("silent")]}]
    }))
    .unwrap();
    let sources = separated_sources(&project, SeparationModel::Voice, |path| {
        path != Path::new("/v/silent.mp4")
    });
    assert_eq!(sources, ["/v/talk.mp4"]);
    assert!(separated_sources(&project, SeparationModel::Instruments, |_| true).is_empty());
}
