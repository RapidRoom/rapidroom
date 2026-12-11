use super::video_write_subtitles;
use crate::library::file_ops::CARD_READ_ONLY_ERROR;
use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str, snapshot};

#[test]
fn writing_subtitles_refuses_card_paths_and_allows_library_paths() {
    let f = folders();
    let card_srt = f.dcim.join("clip.srt");
    std::fs::write(&card_srt, "original").unwrap();
    let _mode = CardMode::on(&f.card);
    let before = snapshot(&f.card);

    let err = video_write_subtitles(path_str(&card_srt), "replaced".to_string()).unwrap_err();
    assert!(
        err.contains(CARD_READ_ONLY_ERROR),
        "unexpected error: {err}"
    );
    assert_eq!(snapshot(&f.card), before);

    let lib_srt = f.library.join("clip.srt");
    video_write_subtitles(
        path_str(&lib_srt),
        "1\n00:00:00,000 --> 00:00:01,000\nHi\n".to_string(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&lib_srt).unwrap(),
        "1\n00:00:00,000 --> 00:00:01,000\nHi\n"
    );
}
