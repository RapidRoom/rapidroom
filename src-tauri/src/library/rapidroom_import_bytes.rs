//! How much of an import is copied, for its speed and the time left (issue #1091).

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

const TOLD_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct BytesCopied {
    pub current: u64,
    pub total: u64,
}

pub(crate) struct ImportBytes {
    /// Bytes from each file to the last one.
    left_from: Vec<u64>,
    file: usize,
    before_file: u64,
    copied: u64,
    told: Option<Instant>,
}

impl ImportBytes {
    pub(crate) fn of(source_paths: &[String]) -> Self {
        Self::of_sizes(
            source_paths
                .iter()
                .map(|path| fs::metadata(path).map_or(0, |meta| meta.len())),
        )
    }

    fn of_sizes(sizes: impl DoubleEndedIterator<Item = u64>) -> Self {
        let mut left_from: Vec<u64> = sizes
            .rev()
            .scan(0, |sum, size| {
                *sum += size;
                Some(*sum)
            })
            .collect();
        left_from.reverse();
        Self {
            left_from,
            file: 0,
            before_file: 0,
            copied: 0,
            told: None,
        }
    }

    /// The files before this one are done. One that was already there was not copied: it leaves the
    /// total and doesn't count as speed.
    pub(crate) fn start(&mut self, file: usize) {
        self.file = file;
        self.before_file = self.copied;
    }

    /// `count` more bytes; the new state when it is time to tell.
    pub(crate) fn copied(&mut self, count: u64, now: Instant) -> Option<BytesCopied> {
        self.copied += count;
        if self
            .told
            .is_some_and(|told| now.duration_since(told) < TOLD_EVERY)
        {
            return None;
        }
        self.told = Some(now);
        let left = self.left_from.get(self.file).copied().unwrap_or(0);
        Some(BytesCopied {
            current: self.copied,
            total: (self.before_file + left).max(self.copied),
        })
    }
}

/// `copy_bytes` that reports each part it has written.
pub(crate) fn copy_counted(from: &Path, to: &Path, count: &mut dyn FnMut(u64)) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let meta = source.metadata()?;
    // Within one drive the system may share the bytes instead of copying them.
    if same_drive(&meta, to) {
        crate::library::file_transfer::copy_bytes(from, to)?;
        count(meta.len());
        return Ok(());
    }
    let mut target = fs::File::create(to)?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        target.write_all(&buffer[..read])?;
        count(read as u64);
    }
    target.set_permissions(meta.permissions())?;
    crate::library::file_transfer::keep_date(from, to);
    Ok(())
}

#[cfg(unix)]
fn same_drive(source: &fs::Metadata, to: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(to).is_ok_and(|to| to.dev() == source.dev())
}

/// `fs::copy` also takes more than the bytes along here.
#[cfg(not(unix))]
fn same_drive(_source: &fs::Metadata, _to: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_was_there_already_leaves_the_total() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut bytes = ImportBytes::of_sizes([100, 5000, 300].into_iter());
        bytes.start(0);
        let told = bytes.copied(40, at(0)).unwrap();
        assert_eq!((told.current, told.total), (40, 5400));
        assert_eq!(bytes.copied(60, at(100)), None, "not for every part");
        bytes.start(1);
        bytes.start(2);
        let told = bytes.copied(300, at(400)).unwrap();
        assert_eq!((told.current, told.total), (400, 400));
    }

    /// `/dev/shm` is another file system than the folder for temporary files here and on the runners.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_from_another_drive_is_whole_and_counted() {
        use std::os::unix::fs::PermissionsExt;
        let card = tempfile::tempdir_in("/dev/shm").unwrap();
        let library = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
        let source = card.path().join("C0001.MP4");
        fs::write(&source, &data).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
        for target in [library.path().join("other"), card.path().join("same")] {
            fs::write(&target, b"").unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
            let mut counts = Vec::new();
            copy_counted(&source, &target, &mut |count| counts.push(count)).unwrap();
            assert_eq!(fs::read(&target).unwrap(), data);
            assert_eq!(counts.iter().sum::<u64>(), data.len() as u64);
            let mode = fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o644);
        }
    }
}
