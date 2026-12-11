use super::rename_project_file;
use crate::decode::formats::VIDEO_PROJECT_EXTENSION;
use crate::library::file_ops::CARD_READ_ONLY_ERROR;
use crate::library::file_ops::card_mode_test_support::{CardMode, folders, snapshot};

#[test]
fn renaming_project_refuses_card_paths_and_allows_library_paths() {
    let f = folders();
    let card_proj = f.dcim.join(format!("reel.{VIDEO_PROJECT_EXTENSION}"));
    std::fs::write(&card_proj, "{}").unwrap();
    let lib_proj = f.library.join(format!("reel.{VIDEO_PROJECT_EXTENSION}"));
    std::fs::write(&lib_proj, "{}").unwrap();
    let _mode = CardMode::on(&f.card);
    let before = snapshot(&f.card);

    assert_eq!(
        rename_project_file(&card_proj, "renamed").unwrap_err(),
        CARD_READ_ONLY_ERROR
    );
    assert_eq!(snapshot(&f.card), before);

    let renamed = rename_project_file(&lib_proj, "renamed").unwrap();
    assert!(!lib_proj.exists());
    assert!(renamed.exists());
}
