use super::*;
use crate::decode::rapidroom_image_loader::RawBytes;
use crate::metadata::exif_processing::read_exif_data_in;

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

/// A JPEG with a camera and capture time in its EXIF block, followed by 32 MB
/// that the scanner has no reason to read.
fn large_jpeg() -> Vec<u8> {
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
    out.resize(out.len() + (32 << 20), 0);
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
    let bytes = large_jpeg();
    std::fs::write(&path, &bytes).unwrap();
    let whole = read_exif_data_in("photo.jpg", &bytes[..]);
    assert!(whole.contains_key("Make") && whole.contains_key("DateTime"));

    let before = bytes_read();
    let exif = photo_exif(&path, true, None);
    let read = bytes_read() - before;

    assert_eq!(exif, whole);
    assert!(read < 1 << 20, "read {read} of {} bytes", bytes.len());
    assert_eq!(entries(dir.path()), ["photo.jpg"]);
}

#[test]
fn empty_cut_short_and_missing_files_read_the_same_either_way() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = large_jpeg();
    for name in ["photo.jpg", "photo.arw"] {
        let path = dir.path().join(name);
        assert!(photo_exif(&path, true, None).is_empty());
        for len in [0, 3, 40, 4096] {
            std::fs::write(&path, &bytes[..len]).unwrap();
            assert_eq!(
                photo_exif(&path, true, None),
                read_exif_data_in(name, &bytes[..len]),
                "{name} cut to {len}"
            );
        }
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn growing_prefixes_are_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.cr3");
    let bytes: Vec<u8> = (0..8 << 20).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &bytes).unwrap();
    let file = FileRanges::open(&path).unwrap();

    let before = bytes_read();
    for len in [1 << 20, 4 << 20, 2 << 20, bytes.len()] {
        assert!(*file.range(0, len as u64).unwrap() == bytes[..len]);
    }
    assert!(bytes_read() - before < bytes.len() as u64 + 4096);
}

#[test]
fn a_failed_read_is_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.arw");
    std::fs::write(&path, vec![0; 1 << 20]).unwrap();
    let file = FileRanges::open(&path).unwrap();
    std::fs::write(&path, b"cut").unwrap();
    assert!(file.range(512 << 10, 16).is_none());

    let before = bytes_read();
    assert!(file.range(0, 3).is_none());
    assert!(bytes_read() - before < 1024);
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
    let read = |name: &str, bytes: &dyn Fn() -> HashMap<String, String>| {
        catch_unwind(AssertUnwindSafe(bytes)).unwrap_or_else(|_| {
            println!("panicked: {name}");
            Default::default()
        })
    };
    let mut different = Vec::new();
    for line in std::fs::read_to_string(list).unwrap().lines() {
        let path = Path::new(line);
        let name = line.to_string();
        let bytes = std::fs::read(path).unwrap();
        let whole = read(&name, &|| read_exif_data_in(&name, &bytes[..]));
        let before = bytes_read();
        let ranged = read(&name, &|| photo_exif(path, true, None));
        let used = bytes_read() - before;
        println!(
            "exif\t{}\t{}\t{used}\t{}\t{}",
            path.extension().unwrap_or_default().to_string_lossy(),
            bytes.len(),
            whole.len(),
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
            let whole = read(&name, &|| read_exif_data_in(&copy_name, &bytes[..len]));
            let ranged = read(&name, &|| photo_exif(&copy, true, None));
            if whole != ranged {
                different.push(format!("{name} cut to {len}"));
            }
        }
    }
    assert!(different.is_empty(), "differs: {different:#?}");
}
