use super::*;
use crate::catalog::index::rapidroom_tests::catalog_guard;
use crate::decode::rapidroom_image_loader::{FAILING_READS, Reader};
use crate::metadata::exif_processing::{read_exif_data_in, read_rrexif_sidecar};
use crate::metadata::sidecar::{ImageMetadata, get_primary_sidecar_path, load_sidecar};

/// Reads of `path` fail past `from` until this is dropped.
struct Dropped(PathBuf);

impl Dropped {
    fn at(path: &Path, readers: &[Reader], from: u64) -> Self {
        let mut failing = FAILING_READS.lock().unwrap_or_else(PoisonError::into_inner);
        failing.extend(
            readers
                .iter()
                .map(|&reader| (path.to_path_buf(), reader, from)),
        );
        Self(path.to_path_buf())
    }
}

impl Drop for Dropped {
    fn drop(&mut self) {
        FAILING_READS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(path, _, _)| *path != self.0);
    }
}

/// Bytes this thread has asked the kernel for, as `read` and `pread` count them.
fn bytes_read() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

/// A JPEG with a camera and capture time in its EXIF block, followed by
/// `padding` bytes that the scanner has no reason to read.
fn jpeg(padding: usize) -> Vec<u8> {
    let tiff = b"II*\0\x08\0\0\0\x02\0\
        \x0f\x01\x02\0\x05\0\0\0\x26\0\0\0\
        \x32\x01\x02\0\x14\0\0\0\x2b\0\0\0\
        \0\0\0\0SONY\x002026:01:02 03:04:05\0";
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(16, 16)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let image = image.into_inner();
    let mut out = image[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((2 + 6 + tiff.len()) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(tiff);
    out.extend_from_slice(&image[2..]);
    out.resize(out.len() + padding, 0);
    out
}

fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn a_network_scan_reads_headers_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    let bytes = jpeg(32 << 20);
    std::fs::write(&path, &bytes).unwrap();
    let whole = read_exif_data_in("photo.jpg", &bytes[..]);
    assert!(whole.contains_key("Make") && whole.contains_key("DateTime"));

    let before = bytes_read();
    let exif = photo_exif(&path, true, None);
    let read = bytes_read() - before;

    assert_eq!(exif, Some(whole));
    assert!(read < 1 << 20, "read {read} of {} bytes", bytes.len());
    assert_eq!(entries(dir.path()), ["photo.jpg"]);
}

#[test]
fn empty_and_cut_short_files_have_no_exif_and_a_missing_one_is_unread() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = jpeg(1 << 20);
    for name in ["photo.jpg", "photo.arw"] {
        let path = dir.path().join(name);
        assert_eq!(photo_exif(&path, true, None), None);
        assert_eq!(photo_exif(&path, false, None), None);
        for len in [0, 3, 40, 4096] {
            std::fs::write(&path, &bytes[..len]).unwrap();
            let whole = read_exif_data_in(name, &bytes[..len]);
            assert_eq!(
                photo_exif(&path, true, None),
                Some(whole.clone()),
                "{name} cut to {len}"
            );
            assert_eq!(photo_exif(&path, false, None), Some(whole), "{name} {len}");
        }
        std::fs::remove_file(&path).unwrap();
    }
}

/// The row's `exif_state` and whether it has a fingerprint.
fn row(dir: &Path) -> (i64, bool) {
    crate::catalog::index::drain();
    let (root, rel) = roots::locate_dir(dir).unwrap();
    crate::catalog::index::get()
        .unwrap()
        .read(|conn| {
            conn.query_row(
                "SELECT f.exif_state, f.fp IS NOT NULL FROM files f
                 JOIN dirs d ON d.dir_id = f.dir_id WHERE d.root_id = ?1 AND d.rel_path = ?2",
                [&root.id, &rel],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap()
}

#[test]
fn a_photo_that_could_not_be_read_is_filled_in_by_the_next_scan() {
    let _guard = catalog_guard();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    std::fs::write(&path, jpeg(300 << 10)).unwrap();
    crate::library::listing::index_paths(&[path.to_string_lossy().into_owned()]);
    let mut root = (*roots::locate_dir(dir.path()).unwrap().0).clone();
    root.network = true;
    root.rotational = false;
    let scan = || {
        let mut progress = Progress::new(String::new(), "photos", 1, true);
        fill_dir(dir.path(), &root, true, false, &mut progress);
        row(dir.path())
    };
    assert_eq!(row(dir.path()), (0, false));

    // The share drops.
    let dropped = Dropped::at(&path, &[Reader::Header, Reader::Fingerprint], 0);
    assert_eq!(scan(), (0, false));
    drop(dropped);
    // The EXIF read fails, the fingerprint would not.
    let dropped = Dropped::at(&path, &[Reader::Header], 0);
    assert_eq!(scan(), (0, false));
    drop(dropped);
    // Only the fingerprint's later reads fail: no weak fingerprint is kept.
    let dropped = Dropped::at(&path, &[Reader::Fingerprint], 64 << 10);
    assert_eq!(scan(), (1, false));
    drop(dropped);

    assert_eq!(scan(), (1, true));
}

#[test]
fn a_failed_read_saves_no_exif_snapshot() {
    let _guard = catalog_guard();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.jpg");
    std::fs::write(&path, jpeg(0)).unwrap();
    let paths = [path.to_string_lossy().into_owned()];
    let updates = HashMap::from([("Artist".to_string(), "Someone".to_string())]);
    let sidecar = get_primary_sidecar_path(&path);

    let dropped = Dropped::at(&path, &[Reader::Header], 0);
    assert!(crate::library::listing::write_exif_fields(&paths, &updates).is_err());
    assert!(!sidecar.exists());
    drop(dropped);

    crate::library::listing::write_exif_fields(&paths, &updates).unwrap();
    let exif = load_sidecar(&sidecar).exif.unwrap();
    assert!(exif.contains_key("Make") && exif.contains_key("Artist"));

    // A snapshot older than the file is read again, not marked as read when that fails.
    let old = ImageMetadata {
        exif: Some(HashMap::from([("Make".to_string(), "OLD".to_string())])),
        exif_stamp: Some((0, 0)),
        ..Default::default()
    };
    std::fs::write(&sidecar, serde_json::to_vec(&old).unwrap()).unwrap();
    let dropped = Dropped::at(&path, &[Reader::Header], 0);
    assert_eq!(read_rrexif_sidecar(&path).unwrap()["Make"], "OLD");
    drop(dropped);
    assert_ne!(read_rrexif_sidecar(&path).unwrap()["Make"], "OLD");
}

#[test]
fn growing_prefixes_fetch_each_byte_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.cr3");
    let bytes: Vec<u8> = (0..8 << 20).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let file = FileRanges::open(&path).unwrap();

    // What `read_from_prefix` asks for, then a small range inside what it has.
    for len in [256 << 10, 1 << 20, 4 << 20, bytes.len()] {
        assert!(*file.range(0, len as u64).unwrap() == bytes[..len]);
    }
    let at = 5 << 20;
    assert!(*file.range(at as u64, 100).unwrap() == bytes[at..at + 100]);

    assert_eq!(
        file.reads(),
        [
            (0, 256 << 10),
            (256 << 10, 768 << 10),
            (1 << 20, 3 << 20),
            (4 << 20, 4 << 20),
        ]
    );
}

#[test]
fn a_failed_read_is_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.arw");
    std::fs::write(&path, vec![0; 1 << 20]).unwrap();
    let file = FileRanges::open(&path).unwrap();
    std::fs::write(&path, b"cut").unwrap();
    assert!(file.range(512 << 10, 16).is_none());

    // The file is whole again, so asking would succeed.
    std::fs::write(&path, vec![0; 1 << 20]).unwrap();
    assert!(file.range(0, 3).is_none());
    assert_eq!(file.reads().len(), 1);
}

/// Compares the chunked reader with a whole-file read on real camera files:
/// `RAPIDROOM_EXIF_FILES` names a text file with one path per line.
/// `RAPIDROOM_EXIF_CUTS=1` also compares copies cut short. Only reads the files.
#[test]
#[ignore = "needs real camera files"]
fn real_files_give_the_same_exif_from_chunks() {
    let list = std::env::var("RAPIDROOM_EXIF_FILES").expect("RAPIDROOM_EXIF_FILES");
    let cuts = std::env::var_os("RAPIDROOM_EXIF_CUTS").is_some();
    let scratch = tempfile::tempdir().unwrap();
    let read = |name: &str, bytes: &dyn Fn() -> Option<HashMap<String, String>>| {
        catch_unwind(AssertUnwindSafe(bytes)).unwrap_or_else(|_| {
            println!("panicked: {name}");
            Some(Default::default())
        })
    };
    let mut different = Vec::new();
    for line in std::fs::read_to_string(list).unwrap().lines() {
        let path = Path::new(line);
        let name = line.to_string();
        let bytes = std::fs::read(path).unwrap();
        let whole = read(&name, &|| Some(read_exif_data_in(&name, &bytes[..])));
        let before = bytes_read();
        let ranged = read(&name, &|| photo_exif(path, true, None));
        let used = bytes_read() - before;
        println!(
            "exif\t{}\t{}\t{used}\t{}\t{}",
            path.extension().unwrap_or_default().to_string_lossy(),
            bytes.len(),
            whole.as_ref().map_or(0, HashMap::len),
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        if whole != ranged {
            different.push(name.clone());
        }
        if !cuts {
            continue;
        }
        let copy = scratch
            .path()
            .join("cut")
            .with_extension(path.extension().unwrap_or_default());
        let copy_name = copy.to_string_lossy().into_owned();
        for len in [0, 16, 4096, 70_000, 300_000, bytes.len() / 2] {
            let len = len.min(bytes.len());
            std::fs::write(&copy, &bytes[..len]).unwrap();
            let whole = read(&name, &|| {
                Some(read_exif_data_in(&copy_name, &bytes[..len]))
            });
            let ranged = read(&name, &|| photo_exif(&copy, true, None));
            if whole != ranged {
                different.push(format!("{name} cut to {len}"));
            }
        }
    }
    assert!(different.is_empty(), "differs: {different:#?}");
}
