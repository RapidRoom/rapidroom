use super::*;
use crate::library::linux_mounts::parse_mountinfo;

/// The system disk, a card in a reader, and a USB disk with two partitions.
const MOUNTS: &str = "\
25 1 259:2 / / rw - ext4 /dev/nvme0n1p2 rw
80 25 8:1 / /run/media/me/SONY rw - exfat /dev/sda1 rw
81 25 8:17 / /run/media/me/ARCHIVE rw - ext4 /dev/sdb1 rw
82 25 8:18 / /run/media/me/SPARE rw - ext4 /dev/sdb2 rw
83 25 0:50 / /home/me/nas rw - cifs //nas/me rw
";

fn volume(name: &str, mount_point: &str, drive: &str, removable: bool) -> Volume {
    Volume {
        object: format!("/block/{name}"),
        device: PathBuf::from(format!("/dev/{name}")),
        mount_points: vec![PathBuf::from(mount_point)],
        drive: drive.to_string(),
        removable,
        ejectable: removable,
        system: false,
    }
}

fn volumes() -> Vec<Volume> {
    vec![
        volume("nvme0n1p2", "/", "/drive/internal", false),
        volume("sda1", "/run/media/me/SONY", "/drive/card", true),
        volume("sdb1", "/run/media/me/ARCHIVE", "/drive/usb", true),
        volume("sdb2", "/run/media/me/SPARE", "/drive/usb", true),
    ]
}

fn mounts() -> Vec<MountEntry> {
    parse_mountinfo(MOUNTS)
}

fn paths(paths: &[&str]) -> Vec<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

fn source(sources: &[&str]) -> Option<Source> {
    removable_source(&volumes(), &mounts(), &paths(sources))
}

#[test]
fn only_a_single_removable_drive_is_a_source() {
    let card = source(&[
        "/run/media/me/SONY/DCIM/100MSDCF/A.ARW",
        "/run/media/me/SONY/DCIM/101MSDCF/B.ARW",
    ])
    .unwrap();
    assert_eq!(card.drive, "/drive/card");
    assert_eq!(card.name(), "SONY");
    // Internal disk, network share, or files from two drives: nothing to eject.
    assert_eq!(source(&["/home/me/Pictures/A.ARW"]), None);
    assert_eq!(source(&["/home/me/nas/A.ARW"]), None);
    assert_eq!(
        source(&["/run/media/me/SONY/A.ARW", "/home/me/A.ARW"]),
        None
    );
    assert_eq!(
        source(&["/run/media/me/ARCHIVE/A.ARW", "/run/media/me/SPARE/B.ARW"]),
        None
    );
}

fn imported(completed: usize, failed: usize) -> TransferSummary {
    TransferSummary {
        completed,
        failed,
        ..TransferSummary::default()
    }
}

#[test]
fn the_card_stays_unless_every_photo_arrived_and_nothing_else_needs_it() {
    let card = source(&["/run/media/me/SONY/DCIM/A.ARW"]).unwrap();
    let ask = |written: &str, summary: TransferSummary, now: Option<&Source>, running: usize| {
        check(
            &card,
            now,
            &volumes(),
            &mounts(),
            &paths(&[written]),
            &summary,
            2,
            running,
            &[],
        )
    };
    let library = "/home/me/Pictures";
    assert_eq!(ask(library, imported(2, 0), Some(&card), 1), Ok(()));
    assert_eq!(
        ask("/home/me/nas/in", imported(2, 0), Some(&card), 1),
        Ok(())
    );
    // One failed, or one was never reached.
    assert_eq!(
        ask(library, imported(1, 1), Some(&card), 1),
        Err(Kept::NotAllImported)
    );
    assert_eq!(
        ask(library, imported(1, 0), Some(&card), 1),
        Err(Kept::NotAllImported)
    );
    // In the library, but not on the second drive.
    let mut one_of_two = imported(2, 0);
    one_of_two.second_copy = Some(crate::library::rapidroom_second_copy::SecondCopyReport {
        missing: vec!["/run/media/me/SONY/DCIM/A.ARW".into()],
        ..Default::default()
    });
    assert_eq!(
        ask(library, one_of_two, Some(&card), 1),
        Err(Kept::OnOneDrive)
    );
    assert_eq!(
        ask(library, imported(2, 0), Some(&card), 2),
        Err(Kept::OtherImport)
    );
    assert_eq!(ask(library, imported(2, 0), None, 1), Err(Kept::Changed));
    assert_eq!(
        ask("/run/media/me/SONY/backup", imported(2, 0), Some(&card), 1),
        Err(Kept::WroteToIt)
    );
}

#[test]
fn a_drive_the_import_wrote_to_stays_whichever_partition_it_was() {
    let stick = source(&["/run/media/me/ARCHIVE/A.ARW"]).unwrap();
    let written = paths(&["/run/media/me/SPARE/in"]);
    assert_eq!(
        check(
            &stick,
            Some(&stick),
            &volumes(),
            &mounts(),
            &written,
            &imported(1, 0),
            1,
            1,
            &[]
        ),
        Err(Kept::WroteToIt)
    );
}

#[test]
fn running_imports_are_counted_down_when_they_end() {
    let before = RunningImport::count();
    let import = RunningImport::start();
    assert_eq!(RunningImport::count(), before + 1);
    drop(import);
    assert_eq!(RunningImport::count(), before);
}

#[test]
fn a_copy_or_export_that_still_uses_the_drive_keeps_it() {
    let card = source(&["/run/media/me/SONY/DCIM/A.ARW"]).unwrap();
    let ask = |in_use: &[&str]| {
        check(
            &card,
            Some(&card),
            &volumes(),
            &mounts(),
            &paths(&["/home/me/Pictures"]),
            &imported(1, 0),
            1,
            1,
            &paths(in_use),
        )
    };
    // Work elsewhere does not hold the card back.
    assert_eq!(ask(&["/home/me/Pictures/a.jpg", "/home/me/out"]), Ok(()));
    assert_eq!(
        ask(&["/home/me/out", "/run/media/me/SONY/DCIM/A.ARW"]),
        Err(Kept::InUse)
    );
    assert_eq!(ask(&["/run/media/me/SONY/out"]), Err(Kept::InUse));
    // What an export next to the originals gives for its folder would count as on the card,
    assert_eq!(ask(&["originalFolderDummy"]), Err(Kept::InUse));
    // so it is not noted.
    let export = CardUse::hold(["/home/me/Pictures/a.arw", "originalFolderDummy"]);
    assert!(!CardUse::paths().contains(&PathBuf::from("originalFolderDummy")));
    drop(export);
}

#[test]
fn a_copy_or_export_is_known_while_it_runs() {
    let held = |path: &str| CardUse::paths().contains(&PathBuf::from(path));
    let export = CardUse::hold(["/card/held-by-this-test/a.arw?vc=1234"]);
    assert!(held("/card/held-by-this-test/a.arw"));
    drop(export);
    assert!(!held("/card/held-by-this-test/a.arw"));
}

#[test]
fn a_second_mounted_partition_keeps_the_drive_on() {
    let stick = source(&["/run/media/me/ARCHIVE/A.ARW"]).unwrap();
    assert!(drive_still_mounted(&volumes(), &stick));
    let card = source(&["/run/media/me/SONY/DCIM/A.ARW"]).unwrap();
    assert!(!drive_still_mounted(&volumes(), &card));
}
