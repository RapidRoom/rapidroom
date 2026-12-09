use super::ensure_video_export_writable;
use crate::library::file_ops::CARD_READ_ONLY_ERROR;
use crate::library::file_ops::card_mode_test_support::{CardMode, folders, path_str};

#[test]
fn video_export_refuses_card_output_and_keep_folder() {
    let f = folders();
    let _mode = CardMode::on(&f.card);
    let card_out = f.dcim.join("exports").join("out.mp4");
    let lib_out = f.library.join("out.mp4");
    let card_keep = path_str(&f.dcim);
    let lib_keep = path_str(&f.library);

    assert_eq!(
        ensure_video_export_writable(&card_out, None).unwrap_err(),
        CARD_READ_ONLY_ERROR
    );
    assert_eq!(
        ensure_video_export_writable(&lib_out, Some(&card_keep)).unwrap_err(),
        CARD_READ_ONLY_ERROR
    );
    assert!(ensure_video_export_writable(&lib_out, Some(&lib_keep)).is_ok());
    assert!(ensure_video_export_writable(&lib_out, None).is_ok());
}
