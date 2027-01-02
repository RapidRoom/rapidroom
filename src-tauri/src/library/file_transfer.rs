//! Collision-safe photo transfers. A photo is published only after its sidecars
//! have been staged; existing destination files are never replaced.
use serde::Serialize;
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Mutex,
};

// Planning, sharing an existing sidecar, publication and rollback must be one
// critical section across all native copy/import commands in this process.
static TRANSFER_LOCK: Mutex<()> = Mutex::new(());
// The second copies of an import run beside the first ones and must not hold them up. They publish
// in a folder of their own, also without replacing anything.
static SECOND_COPY_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferSummary {
    pub completed: usize,
    pub renamed: usize,
    pub identical_skipped: usize,
    pub failed: usize,
    pub errors: Vec<String>,
    pub created: Vec<String>,
    /// Set when a card import gave up before the end of the batch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped: Option<crate::library::rapidroom_import_batch::ImportStop>,
    /// Set when the import also made second copies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_copy: Option<crate::library::rapidroom_second_copy::SecondCopyReport>,
}

impl TransferSummary {
    pub fn record(&mut self, result: Result<TransferOutcome, String>) {
        match result {
            Ok(TransferOutcome::Identical) => self.identical_skipped += 1,
            Ok(TransferOutcome::Copied { renamed, .. }) => {
                self.completed += 1;
                self.renamed += usize::from(renamed);
            }
            Err(error) => {
                self.failed += 1;
                self.errors.push(error);
            }
        }
    }
}

pub enum TransferOutcome {
    Identical,
    Copied {
        renamed: bool,
        files: Vec<CopiedFile>,
    },
}

/// A copy that did not go through the photo bundle publisher, such as a video project.
pub(crate) fn copied_plain(source: &Path, destination: &Path) -> TransferOutcome {
    TransferOutcome::Copied {
        renamed: source.file_name() != destination.file_name(),
        files: vec![CopiedFile {
            source: source.to_path_buf(),
            destination: destination.to_path_buf(),
            suffix: OsString::new(),
            stem_sidecar: false,
            clip_companion: false,
            hash: None,
        }],
    }
}

impl TransferOutcome {
    pub fn copy_of(&self, source: &Path) -> Option<&Path> {
        let TransferOutcome::Copied { files, .. } = self else {
            return None;
        };
        files
            .iter()
            .find(|file| file.source == source)
            .map(CopiedFile::destination)
    }
}

#[derive(Clone)]
pub struct CopiedFile {
    source: PathBuf,
    destination: PathBuf,
    suffix: OsString,
    stem_sidecar: bool,
    clip_companion: bool,
    /// Full blake3 of the verified copy; `None` for a shared stem sidecar that was already there.
    hash: Option<blake3::Hash>,
}

impl CopiedFile {
    pub(crate) fn source(&self) -> &Path {
        &self.source
    }

    pub fn destination(&self) -> &Path {
        &self.destination
    }

    pub fn hash(&self) -> Option<blake3::Hash> {
        self.hash
    }

    /// False for a shared stem sidecar that was already there.
    pub(crate) fn is_new(&self) -> bool {
        self.hash.is_some() || !self.stem_sidecar
    }
}

pub(crate) const SIDECAR_EXTENSIONS: &[&str] =
    &["xmp", "acr", "dop", "pp3", "rrdata", "rrhistory", "rrexif"];

/// The files and links in a folder, `None` for what can't be read.
fn entries_in(parent: &Path) -> impl Iterator<Item = Option<PathBuf>> {
    let entries = fs::read_dir(parent).ok();
    let unreadable = entries.is_none().then_some(None);
    let paths = entries.into_iter().flatten().filter_map(|entry| {
        let Ok(entry) = entry else {
            return Some(None);
        };
        match entry.file_type() {
            Ok(kind) if !kind.is_file() && !kind.is_symlink() => None,
            Ok(_) => Some(Some(entry.path())),
            Err(_) => Some(None),
        }
    });
    unreadable.into_iter().chain(paths)
}

// Keep shared metadata for every remaining same-stem (or name-matched) non-sidecar
// file, including formats unknown to this build. Inaccessible directory entries also
// mean "retain".
fn has_remaining_owner_among(
    mut entries: impl Iterator<Item = Option<PathBuf>>,
    target_stem: &str,
    excluded: &dyn Fn(&Path) -> bool,
) -> bool {
    if target_stem.is_empty() {
        return true;
    }
    entries.any(|path| {
        let Some(path) = path else {
            return true;
        };
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if excluded(&path) || SIDECAR_EXTENSIONS.contains(&extension.as_str()) {
            return false;
        }
        let name_matches = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_lowercase() == target_stem);
        let stem_matches = path
            .file_stem()
            .is_some_and(|s| s.to_string_lossy().to_lowercase() == target_stem);
        name_matches || stem_matches
    })
}

/// A supported non-raw photo with this exact stem: the JPEG of a RAW+JPEG pair
/// when the raw is the other half. It has its own `IMG.JPG.xmp`, so it doesn't
/// own the raw's `IMG.xmp`. Unknown formats and case variants are not matched.
fn is_pair_photo_of_raw(path: &Path, exact_stem: &std::ffi::OsStr) -> bool {
    path.file_stem() == Some(exact_stem)
        && path.file_name() != Some(exact_stem)
        && crate::decode::formats::is_supported_image_file(path)
        && !crate::decode::formats::is_raw_file(path)
}

fn is_xmp_path(path: &Path) -> bool {
    crate::metadata::xmp::is_xmp_sidecar_path(path)
}

/// `raw_owns_xmp`: the source is a raw, and this is about its `IMG.xmp`. `leaving` are the files
/// that are removed together with the source.
fn has_remaining_sibling(source: &Path, leaving: &[CopiedFile], raw_owns_xmp: bool) -> bool {
    let Some(parent) = source.parent() else {
        return true;
    };
    let exact_stem = source.file_stem().unwrap_or_default();
    let stem = exact_stem.to_string_lossy().to_lowercase();
    has_remaining_owner_among(entries_in(parent), &stem, &|path| {
        leaving.iter().any(|file| file.source == path)
            || (raw_owns_xmp && is_pair_photo_of_raw(path, exact_stem))
    })
}

/// Returns true if any non-sidecar file remaining in `sidecar_path`'s folder outside
/// `affected_files` owns `<S>.xmp` — i.e., its file name or file stem matches `S`
/// (case-insensitively). Fails safe (returns `true`) on missing metadata or I/O errors.
pub(crate) fn has_remaining_sidecar_owner(
    sidecar_path: &Path,
    affected_files: &std::collections::HashSet<PathBuf>,
) -> bool {
    let entries = sidecar_path.parent().map(entries_in);
    entries.is_none_or(|entries| {
        has_remaining_sidecar_owner_among(sidecar_path, affected_files, entries)
    })
}

/// `has_remaining_sidecar_owner` for a caller that already has the files and links of the folder.
pub(crate) fn has_remaining_sidecar_owner_among(
    sidecar_path: &Path,
    affected_files: &std::collections::HashSet<PathBuf>,
    entries: impl Iterator<Item = Option<PathBuf>>,
) -> bool {
    let Some(parent) = sidecar_path.parent() else {
        return true;
    };
    let exact_stem = sidecar_path.file_stem().unwrap_or_default();
    let stem = exact_stem.to_string_lossy().to_lowercase();
    // `IMG.xmp` belongs to the raw of a RAW+JPEG pair: the JPEG has its own
    // `IMG.JPG.xmp`. So once that raw is affected, a remaining photo of the same
    // exact stem no longer keeps the file. Any other remaining file does: another
    // raw, a name that differs in case, a format this build doesn't know.
    let raw_owns = !exact_stem.is_empty()
        && !crate::decode::formats::is_supported_image_file(&stem)
        && affected_files.iter().any(|file| {
            file.parent() == Some(parent)
                && file.file_stem() == Some(exact_stem)
                && file.file_name() != Some(exact_stem)
                && crate::decode::formats::is_raw_file(file)
        });
    has_remaining_owner_among(entries, &stem, &|path| {
        path == sidecar_path
            || affected_files.contains(path)
            || (raw_owns && is_pair_photo_of_raw(path, exact_stem))
    })
}

pub fn remove_import_sources(
    files: &[CopiedFile],
    mut remove: impl FnMut(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let _guard = TRANSFER_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // Recheck the complete bundle before removing any member. Skipped bundles
    // never reach this function; the image is always the last member removed.
    for file in files {
        crate::library::file_ops::ensure_card_writable(&file.source)?;
        if !identical(&file.source, &file.destination).map_err(|e| e.to_string())? {
            return Err(format!(
                "Source changed after copying; retained: {}",
                file.source.display()
            ));
        }
    }
    // The raw owns `IMG.xmp`: a JPEG left on the card doesn't keep it. The other
    // stem sidecars are shared by everything with the stem.
    let image = files.last();
    let retain_stem_sidecars =
        image.is_none_or(|image| has_remaining_sibling(&image.source, files, false));
    let image_is_raw =
        image.is_some_and(|image| crate::decode::formats::is_raw_file(&image.source));
    let retain_raw_xmp =
        image.is_none_or(|image| has_remaining_sibling(&image.source, files, image_is_raw));
    for file in files {
        let retain = if image_is_raw && is_xmp_path(&file.source) {
            retain_raw_xmp
        } else {
            retain_stem_sidecars
        };
        if file.stem_sidecar && retain {
            continue;
        }
        remove(&file.source)?;
    }
    Ok(())
}

// The suffix is retained separately so a renamed photo keeps all its metadata,
// including virtual copies. Stem-sidecars (e.g. A7C01234.xmp) follow its stem.
struct Member {
    source: PathBuf,
    suffix: OsString,
    stem_sidecar: bool,
    /// `C0001M01.XML` of `C0001.MP4`: named after the stem, but never shared with another file.
    clip_companion: bool,
}

/// The names in a folder, read once for all its photos. In the order of their names without case, so
/// that a photo's own files are found without looking at each of the others.
pub(crate) struct FolderFiles(Vec<(String, PathBuf)>);

fn name_key(name: &OsStr) -> String {
    name.to_string_lossy().to_ascii_lowercase()
}

impl FolderFiles {
    pub(crate) fn read(folder: &Path) -> Result<Self, String> {
        let mut files = Vec::new();
        for entry in fs::read_dir(folder).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            files.push((name_key(&entry.file_name()), entry.path()));
        }
        files.sort_unstable();
        Ok(Self(files))
    }

    fn starting_with(&self, start: &str) -> impl Iterator<Item = &PathBuf> {
        let first = self.0.partition_point(|(name, _)| name.as_str() < start);
        self.0[first..]
            .iter()
            .take_while(move |(name, _)| name.starts_with(start))
            .map(|(_, path)| path)
    }

    /// Every file whose name starts like the photo's, and GoPro's `GL010001.LRV` of `GX010001.MP4`.
    fn near(&self, source: &Path) -> Vec<&PathBuf> {
        let stem = name_key(source.file_stem().unwrap_or_default());
        let mut near: Vec<_> = self.starting_with(&stem).collect();
        if let Some(number) = stem.strip_prefix("gx").or(stem.strip_prefix("gh")) {
            near.extend(self.starting_with(&format!("gl{number}.")));
        }
        near
    }
}

fn members(source: &Path) -> Result<Vec<Member>, String> {
    let folder = source.parent().ok_or("Source has no parent")?;
    members_among(source, &FolderFiles::read(folder)?)
}

fn members_among(source: &Path, files: &FolderFiles) -> Result<Vec<Member>, String> {
    let name = source.file_name().ok_or("Source has no filename")?;
    let mut result = Vec::new();
    let prefix = format!("{}.", name.to_string_lossy());
    let mut raw_pair_member = false;
    for path in files.near(source).into_iter().cloned() {
        if path == source || !path.is_file() {
            continue;
        }
        if path.file_stem() == source.file_stem()
            && path.file_name() != source.file_stem()
            && crate::decode::formats::is_raw_file(&path)
        {
            raw_pair_member = true;
        }
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let lower = extension.to_ascii_lowercase();
        let image_sidecar = path.file_stem() == Some(name)
            && ["rrdata", "rrhistory", "rrexif", "xmp", "dop", "pp3"].contains(&lower.as_str());
        let stem_sidecar = !image_sidecar
            && path.file_stem() == source.file_stem()
            && ["xmp", "acr", "dop"].contains(&lower.as_str());
        if image_sidecar || stem_sidecar {
            let suffix = format!(".{extension}").into();
            result.push(Member {
                source: path,
                suffix,
                stem_sidecar,
                clip_companion: false,
            });
            continue;
        }
        let filename = path.file_name().unwrap_or_default().to_os_string();
        let filename = filename.to_string_lossy();
        if crate::library::file_ops::is_video_companion_of(source, &filename) {
            let own_stem =
                crate::library::file_ops::video_companion_stem(&filename).filter(|stem| {
                    source
                        .file_stem()
                        .is_some_and(|s| s.eq_ignore_ascii_case(stem))
                });
            // GoPro's `GL010001.LRV` of `GX010001.MP4` is not named after the clip.
            let suffix = own_stem.map_or(".GL.LRV", |stem| &filename[stem.len()..]);
            result.push(Member {
                suffix: suffix.into(),
                source: path,
                stem_sidecar: false,
                clip_companion: true,
            });
            continue;
        }
        // Exact virtual copy ids only: `IMG.CR2.jpg.rrdata` belongs to IMG.CR2.jpg.
        if let Some(id) = filename.strip_prefix(&prefix).and_then(|s| {
            s.strip_suffix(".rrdata")
                .or_else(|| s.strip_suffix(".rrhistory"))
        }) && crate::library::sidecars::is_virtual_copy_id(id)
        {
            let suffix = format!(".{id}.{extension}").into();
            result.push(Member {
                source: path,
                suffix,
                stem_sidecar: false,
                clip_companion: false,
            });
        }
    }
    // `IMG.xmp` belongs to the raw of a RAW+JPEG pair; the JPEG has its own
    // `IMG.JPG.xmp`, so copying or importing only the JPEG leaves it behind.
    if raw_pair_member
        && source.file_stem() != Some(name)
        && !crate::decode::formats::is_raw_file(source)
    {
        result.retain(|member| !(member.stem_sidecar && is_xmp_path(&member.source)));
    }
    result.sort_by(|a, b| a.source.cmp(&b.source));
    result.dedup_by(|a, b| a.source == b.source);
    // `C0001M01.XML` and `c0001M01.XML` would get one name: the one spelled like the clip goes along.
    let stem = source.file_stem().unwrap_or_default().as_encoded_bytes();
    result.sort_by_key(|member| {
        let name = member.source.file_name().unwrap_or_default();
        !name.as_encoded_bytes().starts_with(stem)
    });
    let mut companions = std::collections::HashSet::new();
    result.retain(|member| !member.clip_companion || companions.insert(name_key(&member.suffix)));
    // Publish the image last. An interrupted staging operation exposes no image.
    result.push(Member {
        source: source.into(),
        suffix: OsString::new(),
        stem_sidecar: false,
        clip_companion: false,
    });
    Ok(result)
}

fn target(member: &Member, image: &Path) -> PathBuf {
    let mut name = if member.stem_sidecar || member.clip_companion {
        image.file_stem()
    } else {
        image.file_name()
    }
    .unwrap_or_default()
    .to_os_string();
    name.push(&member.suffix);
    image.with_file_name(name)
}

fn occupied(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub fn identical(source: &Path, destination: &Path) -> io::Result<bool> {
    Ok(identical_hash(source, destination)?.is_some())
}

pub(crate) fn hash_file(path: &Path) -> io::Result<blake3::Hash> {
    hash_file_until(path, &|| false)
}

/// `hash_file` that ends with an error soon after `stopped` says so.
pub(crate) fn hash_file_until(path: &Path, stopped: &dyn Fn() -> bool) -> io::Result<blake3::Hash> {
    let mut file = fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        if stopped() {
            return Err(io::Error::other("Stopped"));
        }
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hasher.finalize()),
            Ok(count) => {
                hasher.update(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// The shared full blake3 when both files hold the same bytes.
pub(crate) fn identical_hash(
    source: &Path,
    destination: &Path,
) -> io::Result<Option<blake3::Hash>> {
    identical_hash_until(source, destination, &|| false)
}

pub(crate) fn identical_hash_until(
    source: &Path,
    destination: &Path,
    stopped: &dyn Fn() -> bool,
) -> io::Result<Option<blake3::Hash>> {
    let dest = match fs::symlink_metadata(destination) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if fs::metadata(source)?.len() != dest.len() {
        return Ok(None);
    }
    let hash = hash_file_until(source, stopped)?;
    Ok((hash == hash_file_until(destination, stopped)?).then_some(hash))
}

/// What publishing `source` under `candidate` would do, by the same rules `transfer` uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BundleFit {
    /// Every member can be published (identical shared stem sidecars may already be there).
    Free,
    /// The whole bundle is already there, byte for byte.
    Identical,
    /// The clip is already there, but not all of its companions (`C0001M01.XML`).
    LacksCompanions,
    /// Some member name holds a different file.
    Taken,
}

/// Compares a source with a file in the destination: the shared full blake3 when they hold the same bytes.
type Same<'a> = dyn FnMut(&Path, &Path) -> io::Result<Option<blake3::Hash>> + 'a;

fn bundle_fit(bundle: &[Member], candidate: &Path, same: &mut Same) -> BundleFit {
    let mut lacks_companions = false;
    if occupied(candidate)
        && bundle.iter().all(|m| {
            let dest = target(m, candidate);
            if m.clip_companion && !occupied(&dest) {
                lacks_companions = true;
                return true;
            }
            matches!(same(&m.source, &dest), Ok(Some(_)))
        })
    {
        return if lacks_companions {
            BundleFit::LacksCompanions
        } else {
            BundleFit::Identical
        };
    }
    // Identical stem sidecars may be shared by a RAW/JPEG pair. A distinct
    // sidecar, including an orphan, reserves that basename.
    if bundle.iter().any(|m| {
        let dest = target(m, candidate);
        occupied(&dest) && !(m.stem_sidecar && matches!(same(&m.source, &dest), Ok(Some(_))))
    }) {
        return BundleFit::Taken;
    }
    BundleFit::Free
}

/// A photo with its sidecars, as `transfer` would publish it.
pub(crate) struct Bundle(Vec<Member>);

impl Bundle {
    pub(crate) fn among(source: &Path, files: &FolderFiles) -> Result<Self, String> {
        members_among(source, files).map(Self)
    }

    pub(crate) fn fit(&self, candidate: &Path) -> BundleFit {
        bundle_fit(&self.0, candidate, &mut identical_hash)
    }

    /// (member source, destination) for every member published under `candidate`, the photo last.
    pub(crate) fn targets(&self, candidate: &Path) -> Vec<(PathBuf, PathBuf)> {
        self.0
            .iter()
            .map(|m| (m.source.clone(), target(m, candidate)))
            .collect()
    }
}

/// `IMG.ARW` → `IMG-<n>.ARW`, the name `transfer` gives the n-th same-name photo.
pub(crate) fn numbered_name(destination: &Path, n: usize) -> PathBuf {
    numbered(destination, n, false)
}

/// Asks the kernel to forget a synced file's cached pages, so the verification that follows
/// reads the copy back from the disk or share instead of from RAM. Best effort: without it the
/// check still compares the bytes, just possibly from the cache.
pub(crate) fn drop_cached_pages(file: &fs::File) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: a valid open file descriptor; the call only drops clean cached pages.
        unsafe {
            libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = file;
}

pub(crate) fn copy_mismatch(source: &Path) -> io::Error {
    io::Error::other(format!(
        "Copy check failed: the copy of {} does not match the original (the card or disk may be failing, or the file changed while copying). Nothing was published and the original is kept",
        source.display()
    ))
}

pub(crate) fn copied_sidecar_without_stack(source: &Path) -> io::Result<Vec<u8>> {
    let bytes = fs::read(source)?;
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(mut metadata)) => {
            let is_forgotten = crate::metadata::rapidroom_edit_of::forget(&mut metadata);
            if metadata.remove("stack").is_some() || is_forgotten {
                serde_json::to_vec_pretty(&metadata).map_err(io::Error::other)
            } else {
                Ok(bytes)
            }
        }
        _ => Ok(bytes),
    }
}

fn primary_rrdata(member: &Member, image: &Path) -> bool {
    member.source.file_stem() == image.file_name()
        && member
            .source
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("rrdata"))
}

fn numbered(destination: &Path, index: usize, in_place: bool) -> PathBuf {
    let mut name = destination.file_stem().unwrap_or_default().to_os_string();
    name.push(if in_place {
        format!("_copy_{index}")
    } else {
        format!("-{index}")
    });
    if let Some(extension) = destination.extension() {
        name.push(".");
        name.push(extension);
    }
    destination.with_file_name(name)
}

pub fn transfer(
    source: &Path,
    destination: &Path,
    in_place: bool,
) -> Result<TransferOutcome, String> {
    transfer_with(source, destination, in_place, copy_bytes)
}

/// Copies a file with its date.
pub(crate) fn copy_bytes(from: &Path, to: &Path) -> io::Result<()> {
    fs::copy(from, to)?;
    keep_date(from, to);
    Ok(())
}

/// Gives a copy the date of the original; `fs::copy` leaves it at the time of the copying. A drive
/// that takes no other date still has a good copy.
pub(crate) fn keep_date(from: &Path, to: &Path) {
    let kept = fs::metadata(from)
        .and_then(|meta| meta.modified())
        .and_then(|date| fs::set_times(to, fs::FileTimes::new().set_modified(date)));
    if let Err(error) = kept {
        log::warn!("{} has the date of the copying: {error}", to.display());
    }
}

pub(crate) fn transfer_with(
    source: &Path,
    destination: &Path,
    in_place: bool,
    copy: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<TransferOutcome, String> {
    transfer_with_publish_hook(source, destination, in_place, copy, |_| {})
}

/// Removes a temporary copy whose folder was renamed or moved away while it was written:
/// `NamedTempFile` knows only the old path. The open folder still leads to it, and it is removed
/// only if it is the very file that was created here.
#[cfg(unix)]
struct StagedFile {
    folder: fs::File,
    name: std::ffi::CString,
    created: (u64, u64),
}

#[cfg(unix)]
impl StagedFile {
    fn watch(temp: &tempfile::NamedTempFile) -> io::Result<Self> {
        use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
        let path = temp.path();
        let meta = temp.as_file().metadata()?;
        Ok(Self {
            folder: fs::File::open(path.parent().unwrap_or(Path::new(".")))?,
            name: std::ffi::CString::new(path.file_name().unwrap_or_default().as_bytes())?,
            created: (meta.dev(), meta.ino()),
        })
    }
}

#[cfg(unix)]
impl Drop for StagedFile {
    fn drop(&mut self) {
        use std::os::{fd::AsRawFd, fd::FromRawFd, unix::fs::MetadataExt};
        let (folder, name) = (self.folder.as_raw_fd(), self.name.as_ptr());
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        // SAFETY: `folder` is open and `name` is NUL-terminated for both calls; the new
        // descriptor belongs to `left` alone.
        unsafe {
            let left = libc::openat(folder, name, flags);
            if left < 0 {
                return;
            }
            let left = fs::File::from_raw_fd(left);
            if left
                .metadata()
                .is_ok_and(|meta| (meta.dev(), meta.ino()) == self.created)
            {
                libc::unlinkat(folder, name, 0);
            }
        }
    }
}

fn transfer_with_publish_hook(
    source: &Path,
    destination: &Path,
    in_place: bool,
    copy: impl FnMut(&Path, &Path) -> io::Result<()>,
    published_hook: impl FnMut(&Path),
) -> Result<TransferOutcome, String> {
    let _guard = TRANSFER_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    publish(
        members(source)?,
        source,
        destination,
        in_place,
        copy,
        &mut identical_hash,
        published_hook,
    )
}

/// What belongs to a photo that gets a second copy: what its first copy took along, or what is beside
/// it on the card.
fn second_bundle(source: &Path, first: &[CopiedFile]) -> Result<Vec<Member>, String> {
    if first.is_empty() {
        return members(source);
    }
    let member = |file: &CopiedFile| Member {
        source: file.source.clone(),
        suffix: file.suffix.clone(),
        stem_sidecar: file.stem_sidecar,
        clip_companion: file.clip_companion,
    };
    Ok(first.iter().map(member).collect())
}

/// What is at `image` of the photo and all that belongs to it, read byte for byte.
pub(crate) fn second_copy_fit(
    source: &Path,
    first: &[CopiedFile],
    image: &Path,
    same: &mut Same,
) -> Result<BundleFit, String> {
    let bundle = second_bundle(source, first)?;
    Ok(bundle_fit(&bundle, image, same))
}

/// Each file of a verified first copy with its second one, when that photo is at `image`.
pub(crate) fn both_copies<'a>(first: &'a [CopiedFile], image: &Path) -> Vec<(&'a Path, PathBuf)> {
    let bundle = second_bundle(Path::new(""), first).unwrap_or_default();
    let second = bundle.iter().map(|member| target(member, image));
    first
        .iter()
        .map(CopiedFile::destination)
        .zip(second)
        .collect()
}

/// The second copy of a photo. `first` are the files of its verified first copy, which say what
/// belongs to it even when the card is gone; without them the card is asked. `same` compares a
/// source with what was written.
pub(crate) fn transfer_second(
    source: &Path,
    first: &[CopiedFile],
    destination: &Path,
    copy: impl FnMut(&Path, &Path) -> io::Result<()>,
    same: &mut Same,
) -> Result<TransferOutcome, String> {
    let _guard = SECOND_COPY_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let bundle = second_bundle(source, first)?;
    publish(bundle, source, destination, false, copy, same, |_| {})
}

fn publish(
    bundle: Vec<Member>,
    source: &Path,
    destination: &Path,
    in_place: bool,
    mut copy: impl FnMut(&Path, &Path) -> io::Result<()>,
    same: &mut Same,
    mut published_hook: impl FnMut(&Path),
) -> Result<TransferOutcome, String> {
    let mut candidate = destination.to_path_buf();
    let mut index = if in_place { 1 } else { 2 };
    if in_place {
        candidate = numbered(destination, index, true);
        index += 1;
    }
    // A concurrently-created destination is handled by the same no-clobber
    // retry as a collision found before staging. Never use exists()+fs::copy.
    loop {
        let fit = bundle_fit(&bundle, &candidate, same);
        let only_companions = fit == BundleFit::LacksCompanions && !in_place;
        match fit {
            BundleFit::Identical if !in_place => return Ok(TransferOutcome::Identical),
            BundleFit::Free => {}
            BundleFit::LacksCompanions if only_companions => {}
            BundleFit::Identical | BundleFit::LacksCompanions | BundleFit::Taken => {
                candidate = numbered(destination, index, in_place);
                index += 1;
                continue;
            }
        }
        let attempt = (|| -> io::Result<Option<TransferOutcome>> {
            // Declared first, so it is dropped after the temporary files have tried to remove themselves.
            #[cfg(unix)]
            let mut leftovers = Vec::new();
            let mut unfinished = Vec::new();
            let mut staged = Vec::new();
            let mut files = Vec::new();
            for member in &bundle {
                let dest = target(member, &candidate);
                if only_companions && occupied(&dest) {
                    continue;
                }
                if member.stem_sidecar && same(&member.source, &dest)?.is_some() {
                    files.push(CopiedFile {
                        source: member.source.clone(),
                        destination: dest,
                        suffix: member.suffix.clone(),
                        stem_sidecar: true,
                        clip_companion: false,
                        hash: None,
                    });
                    continue;
                }
                let (mut temp, note) = crate::library::rapidroom_unfinished_copies::new_copy_in(
                    dest.parent()
                        .ok_or_else(|| io::Error::other("Destination has no parent"))?,
                )?;
                unfinished.push(note);
                #[cfg(unix)]
                leftovers.extend(StagedFile::watch(&temp));
                let strip_stack = in_place && primary_rrdata(member, source);
                if strip_stack {
                    fs::write(temp.path(), copied_sidecar_without_stack(&member.source)?)?;
                    // Its XMP keeps its date too, and the newer of the two wins.
                    keep_date(&member.source, temp.path());
                } else {
                    copy(&member.source, temp.path())?;
                }
                temp.as_file_mut().sync_all()?;
                drop_cached_pages(temp.as_file());
                let hash = if strip_stack {
                    let stripped = copied_sidecar_without_stack(&member.source)?;
                    let copied = fs::read(temp.path())?;
                    (stripped == copied).then(|| blake3::hash(&copied))
                } else {
                    same(&member.source, temp.path())?
                };
                let Some(hash) = hash else {
                    return Err(copy_mismatch(&member.source));
                };
                files.push(CopiedFile {
                    source: member.source.clone(),
                    destination: dest.clone(),
                    suffix: member.suffix.clone(),
                    stem_sidecar: member.stem_sidecar,
                    clip_companion: member.clip_companion,
                    hash: Some(hash),
                });
                staged.push((temp, dest));
            }
            let mut published = Vec::new();
            for (temp, dest) in staged {
                if let Err(error) = temp.persist_noclobber(&dest) {
                    for path in published.iter().rev() {
                        fs::remove_file(path)?;
                    }
                    if error.error.kind() == io::ErrorKind::AlreadyExists {
                        // Its own files collide (`A.xmp` and `A.XMP` on a drive that ignores capitals):
                        // another number would not help, and this would go on forever.
                        let name = dest.to_string_lossy().to_lowercase();
                        if published
                            .iter()
                            .any(|own: &PathBuf| own.to_string_lossy().to_lowercase() == name)
                        {
                            return Err(error.error);
                        }
                        return Ok(None);
                    }
                    return Err(error.error);
                }
                published.push(dest);
                published_hook(published.last().unwrap());
            }
            #[cfg(unix)]
            fs::File::open(candidate.parent().unwrap())?.sync_all()?;
            if only_companions {
                return Ok(Some(TransferOutcome::Identical));
            }
            Ok(Some(TransferOutcome::Copied {
                renamed: candidate != destination,
                files,
            }))
        })();
        match attempt {
            Ok(Some(outcome)) => return Ok(outcome),
            Ok(None) => {
                candidate = numbered(destination, index, in_place);
                index += 1;
            }
            Err(e) => return Err(format!("{}: {e}", source.display())),
        }
    }
}

#[cfg(target_os = "android")]
pub fn transfer_bytes(bytes: &[u8], destination: &Path) -> Result<TransferOutcome, String> {
    let staging = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = staging.path().join("source");
    fs::write(&source, bytes).map_err(|e| e.to_string())?;
    transfer(&source, destination, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two companions of one clip that differ only in capitals. The copy gives up after 30 files here.
    #[test]
    fn companions_that_differ_only_in_capitals_do_not_copy_forever() {
        let root = tempfile::tempdir().unwrap();
        let (from, to) = (root.path().join("from"), root.path().join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        for name in ["A1.MTS", "A1M01.XML", "a1M01.XML"] {
            fs::write(from.join(name), name).unwrap();
        }
        let mut copies = 0;
        let outcome = transfer_with(&from.join("A1.MTS"), &to.join("A1.MTS"), false, |a, b| {
            copies += 1;
            if copies > 30 {
                return Err(io::Error::other("still copying"));
            }
            copy_bytes(a, b)
        });
        let error = outcome.err();
        assert!(error.is_none(), "{copies} copies: {error:?}");
        assert_eq!(copies, 2);
        assert_eq!(fs::read(to.join("A1.MTS")).unwrap(), b"A1.MTS");
        assert_eq!(fs::read(to.join("A1M01.XML")).unwrap(), b"A1M01.XML");
    }

    #[test]
    fn same_folder_copy_starts_outside_the_source_stack() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("IMG.ARW");
        let sidecar = root.path().join("IMG.ARW.rrdata");
        let original = serde_json::json!({
            "rating": 4,
            "adjustments": {"exposure": 0.5},
            "stack": {"id": "stack-1", "position": 0}
        });
        fs::write(&source, b"raw").unwrap();
        fs::write(&sidecar, serde_json::to_vec(&original).unwrap()).unwrap();

        transfer(&source, &source, true).unwrap();

        let copied: Value =
            serde_json::from_slice(&fs::read(root.path().join("IMG_copy_1.ARW.rrdata")).unwrap())
                .unwrap();
        assert!(copied.get("stack").is_none());
        assert_eq!(copied["rating"], original["rating"]);
        assert_eq!(copied["adjustments"], original["adjustments"]);
        let untouched: Value = serde_json::from_slice(&fs::read(sidecar).unwrap()).unwrap();
        assert_eq!(untouched, original);
    }

    #[test]
    fn same_folder_copy_keeps_which_of_xmp_and_rrdata_is_newer() {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name);
        fs::write(path("IMG.ARW"), b"raw").unwrap();
        fs::write(
            path("IMG.ARW.rrdata"),
            br#"{"rating":4,"stack":{"id":"s"}}"#,
        )
        .unwrap();
        fs::write(path("IMG.xmp"), b"<x/>").unwrap();
        let date = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        for (name, secs) in [
            ("IMG.ARW.rrdata", 1_100_000_000),
            ("IMG.xmp", 1_200_000_000),
        ] {
            fs::set_times(path(name), fs::FileTimes::new().set_modified(date(secs))).unwrap();
        }

        transfer(&path("IMG.ARW"), &path("IMG.ARW"), true).unwrap();

        let date_of = |name: &str| fs::metadata(path(name)).unwrap().modified().unwrap();
        assert_eq!(date_of("IMG_copy_1.ARW.rrdata"), date(1_100_000_000));
        assert_eq!(date_of("IMG_copy_1.xmp"), date(1_200_000_000));
    }

    #[test]
    fn another_images_sidecar_is_not_a_virtual_copy() {
        let root = tempfile::tempdir().unwrap();
        let (src, dest) = (root.path().join("src"), root.path().join("dest"));
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dest).unwrap();
        // RapidRoom and Lightroom-import virtual copies travel; IMG.CR2.jpg's edits don't.
        let lightroom = "IMG.CR2.0f8fad5b-d9cb-469f-a165-70867728950e.rrdata";
        for name in [
            "IMG.CR2",
            "IMG.CR2.a1b2c3.rrdata",
            lightroom,
            "IMG.CR2.jpg",
            "IMG.CR2.jpg.rrdata",
        ] {
            fs::write(src.join(name), name).unwrap();
        }
        transfer(&src.join("IMG.CR2"), &dest.join("IMG.CR2"), false).unwrap();
        let mut copied: Vec<_> = fs::read_dir(&dest)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        copied.sort();
        assert_eq!(copied, ["IMG.CR2", lightroom, "IMG.CR2.a1b2c3.rrdata"]);
    }

    // Two cards with recycled image numbers, edits and Lightroom sidecars. This
    // exercises disk contents, not an implementation-shaped mock of decisions.
    #[test]
    fn overlapping_cards_keep_images_and_paired_edits_and_skip_exact_reimports() {
        let root = tempfile::tempdir().unwrap();
        let (a, b, dest) = (
            root.path().join("card-a"),
            root.path().join("card-b"),
            root.path().join("import"),
        );
        for dir in [&a, &b, &dest] {
            fs::create_dir(dir).unwrap();
        }
        for (dir, bytes) in [(&a, b"first"), (&b, b"other")] {
            fs::write(dir.join("A7C01234.ARW"), bytes).unwrap();
            fs::write(dir.join("A7C01234.ARW.rrdata"), bytes).unwrap();
            fs::write(dir.join("A7C01234.ARW.a1b2c3.rrdata"), bytes).unwrap();
            fs::write(dir.join("A7C01234.ARW.rrhistory"), bytes).unwrap();
            fs::write(dir.join("A7C01234.ARW.a1b2c3.rrhistory"), bytes).unwrap();
            fs::write(dir.join("A7C01234.xmp"), bytes).unwrap();
        }
        let mut summary = TransferSummary::default();
        for card in [&a, &b, &a, &b] {
            summary.record(transfer(
                &card.join("A7C01234.ARW"),
                &dest.join("A7C01234.ARW"),
                false,
            ));
        }
        assert_eq!(
            (
                summary.completed,
                summary.renamed,
                summary.identical_skipped,
                summary.failed
            ),
            (2, 1, 2, 0)
        );
        for (stem, expected) in [("A7C01234", b"first"), ("A7C01234-2", b"other")] {
            for suffix in [
                ".ARW",
                ".ARW.rrdata",
                ".ARW.a1b2c3.rrdata",
                ".ARW.rrhistory",
                ".ARW.a1b2c3.rrhistory",
                ".xmp",
            ] {
                assert_eq!(
                    fs::read(dest.join(format!("{stem}{suffix}"))).unwrap(),
                    expected
                );
            }
        }
        // Same photo bytes with different edits must not discard those edits.
        fs::write(b.join("A7C01234.ARW.rrdata"), b"new edits").unwrap();
        summary.record(transfer(
            &b.join("A7C01234.ARW"),
            &dest.join("A7C01234.ARW"),
            false,
        ));
        assert_eq!(
            fs::read(dest.join("A7C01234-3.ARW.rrdata")).unwrap(),
            b"new edits"
        );
        assert_eq!(
            fs::read(dest.join("A7C01234-2.ARW.rrdata")).unwrap(),
            b"other"
        );
        assert_eq!((summary.completed, summary.renamed), (3, 2));
    }

    #[test]
    fn a_copy_that_reads_back_wrong_is_never_published_and_says_so() {
        // A failing card reader or disk: the copy has the right size but one wrong byte.
        let root = tempfile::tempdir().unwrap();
        let (card, dest) = (root.path().join("card"), root.path().join("dest"));
        fs::create_dir(&card).unwrap();
        fs::create_dir(&dest).unwrap();
        let photo = card.join("DSC00001.ARW");
        fs::write(&photo, [7u8; 4096]).unwrap();

        let result = transfer_with(&photo, &dest.join("DSC00001.ARW"), false, |from, to| {
            let mut bytes = fs::read(from)?;
            bytes[2048] ^= 1;
            fs::write(to, bytes)
        });

        let Err(error) = result else {
            panic!("a mismatched copy must fail")
        };
        assert!(error.contains("does not match the original"), "{error}");
        assert!(error.contains("original is kept"), "{error}");
        assert_eq!(
            fs::read_dir(&dest).unwrap().count(),
            0,
            "no copy or temp file left"
        );
        assert_eq!(fs::read(&photo).unwrap(), [7u8; 4096]);
    }

    #[test]
    fn staging_disk_full_preserves_source_and_destination_and_next_transfer_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("card");
        let dest = root.path().join("dest");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(source.join("photo.ARW"), b"new photo").unwrap();
        fs::write(source.join("photo.ARW.rrdata"), b"new edits").unwrap();
        fs::write(dest.join("photo.ARW"), b"old photo").unwrap();
        let mut summary = TransferSummary::default();
        let mut calls = 0;
        summary.record(transfer_with(
            &source.join("photo.ARW"),
            &dest.join("photo.ARW"),
            false,
            |from, to| {
                calls += 1;
                if calls == 2 {
                    fs::write(to, b"partial")?;
                    return Err(io::Error::from_raw_os_error(28));
                }
                fs::copy(from, to).map(|_| ())
            },
        ));
        assert_eq!(summary.failed, 1);
        assert_eq!(fs::read(dest.join("photo.ARW")).unwrap(), b"old photo");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        assert_eq!(fs::read(source.join("photo.ARW")).unwrap(), b"new photo");
        summary.record(transfer(
            &source.join("photo.ARW"),
            &dest.join("photo.ARW"),
            false,
        ));
        assert_eq!((summary.completed, summary.failed), (1, 1));
        assert_eq!(
            fs::read(dest.join("photo-2.ARW.rrdata")).unwrap(),
            b"new edits"
        );
    }

    #[test]
    fn concurrent_collision_rolls_back_only_own_sidecars_and_retries_without_overwriting() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("card");
        let dest = root.path().join("dest");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(source.join("photo.ARW"), b"ours").unwrap();
        fs::write(source.join("photo.ARW.rrdata"), b"our edits").unwrap();
        let mut injected = false;
        let outcome = transfer_with(
            &source.join("photo.ARW"),
            &dest.join("photo.ARW"),
            false,
            |from, to| {
                fs::copy(from, to)?;
                if !injected && from.extension().is_some_and(|e| e == "ARW") {
                    fs::write(dest.join("photo.ARW"), b"external writer")?;
                    injected = true;
                }
                Ok(())
            },
        )
        .unwrap();
        assert!(matches!(
            outcome,
            TransferOutcome::Copied { renamed: true, .. }
        ));
        assert_eq!(
            fs::read(dest.join("photo.ARW")).unwrap(),
            b"external writer"
        );
        assert!(!dest.join("photo.ARW.rrdata").exists());
        assert_eq!(fs::read(dest.join("photo-2.ARW")).unwrap(), b"ours");
        assert_eq!(
            fs::read(dest.join("photo-2.ARW.rrdata")).unwrap(),
            b"our edits"
        );
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
    }

    #[test]
    fn delete_after_import_keeps_metadata_for_unselected_or_later_failed_siblings() {
        let _mode = crate::library::file_ops::card_mode_test_support::CardMode::off();
        for fail_later_sibling in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let card = root.path().join("card");
            let dest = root.path().join("dest");
            fs::create_dir(&card).unwrap();
            fs::create_dir(&dest).unwrap();
            fs::write(card.join("photo.ARW"), b"raw image").unwrap();
            fs::write(card.join("photo.JPG"), b"unselected JPEG").unwrap();
            for suffix in ["XMP", "acr", "dop"] {
                fs::write(card.join(format!("photo.{suffix}")), b"shared edits").unwrap();
            }
            fs::write(card.join("photo.ARW.rrdata"), b"RAW edits").unwrap();
            let TransferOutcome::Copied { files, .. } =
                transfer(&card.join("photo.ARW"), &dest.join("photo.ARW"), false).unwrap()
            else {
                panic!("Expected copied RAW");
            };
            remove_import_sources(&files, |path| {
                fs::remove_file(path).map_err(|e| e.to_string())
            })
            .unwrap();
            assert!(!card.join("photo.ARW").exists());
            assert!(!card.join("photo.ARW.rrdata").exists());
            assert_eq!(
                fs::read(card.join("photo.JPG")).unwrap(),
                b"unselected JPEG"
            );
            // The raw owns `photo.XMP` and takes it; acr and dop stay shared.
            assert!(!card.join("photo.XMP").exists());
            for suffix in ["XMP", "acr", "dop"] {
                assert_eq!(
                    fs::read(dest.join(format!("photo.{suffix}"))).unwrap(),
                    b"shared edits"
                );
            }
            for suffix in ["acr", "dop"] {
                assert_eq!(
                    fs::read(card.join(format!("photo.{suffix}"))).unwrap(),
                    b"shared edits"
                );
            }
            if fail_later_sibling {
                let error = transfer_with(
                    &card.join("photo.JPG"),
                    &dest.join("photo.JPG"),
                    false,
                    |_, _| {
                        Err(io::Error::new(
                            io::ErrorKind::StorageFull,
                            "later JPEG import failed",
                        ))
                    },
                );
                assert!(error.is_err());
                assert_eq!(
                    fs::read(card.join("photo.JPG")).unwrap(),
                    b"unselected JPEG"
                );
                for suffix in ["acr", "dop"] {
                    assert_eq!(
                        fs::read(card.join(format!("photo.{suffix}"))).unwrap(),
                        b"shared edits"
                    );
                }
                assert!(!dest.join("photo.JPG").exists());
            }
            // Once the final sibling actually succeeds, its own metadata cleanup
            // can remove the retained sidecars. Both destination images keep them.
            let TransferOutcome::Copied { files, .. } =
                transfer(&card.join("photo.JPG"), &dest.join("photo.JPG"), false).unwrap()
            else {
                panic!("Expected copied JPEG");
            };
            remove_import_sources(&files, |path| {
                fs::remove_file(path).map_err(|e| e.to_string())
            })
            .unwrap();
            assert_eq!(fs::read_dir(&card).unwrap().count(), 0);
            assert_eq!(
                fs::read(dest.join("photo.JPG")).unwrap(),
                b"unselected JPEG"
            );
            for suffix in ["XMP", "acr", "dop"] {
                assert_eq!(
                    fs::read(dest.join(format!("photo.{suffix}"))).unwrap(),
                    b"shared edits"
                );
            }
        }
    }

    #[test]
    fn concurrent_bundle_cannot_share_a_sidecar_before_its_owner_finishes_rollback() {
        use std::{sync::mpsc, thread, time::Duration};
        let root = tempfile::tempdir().unwrap();
        let card = root.path().join("card");
        let dest = root.path().join("dest");
        fs::create_dir(&card).unwrap();
        fs::create_dir(&dest).unwrap();
        fs::write(card.join("photo.ARW"), b"RAW image").unwrap();
        fs::write(card.join("photo.JPG"), b"JPEG image").unwrap();
        fs::write(card.join("photo.dop"), b"shared DOP edits").unwrap();
        let (published_tx, published_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let (b_started_tx, b_started_rx) = mpsc::channel();
        let (b_done_tx, b_done_rx) = mpsc::channel();
        thread::scope(|scope| {
            let card = &card;
            let dest = &dest;
            let a = scope.spawn(move || {
                let mut paused = false;
                transfer_with_publish_hook(
                    &card.join("photo.ARW"),
                    &dest.join("photo.ARW"),
                    false,
                    |from, to| fs::copy(from, to).map(|_| ()),
                    |path| {
                        if !paused && path == dest.join("photo.dop") {
                            paused = true;
                            published_tx.send(()).unwrap();
                            resume_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                        }
                    },
                )
            });
            published_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(
                fs::read(dest.join("photo.dop")).unwrap(),
                b"shared DOP edits"
            );
            let b = scope.spawn(move || {
                b_started_tx.send(()).unwrap();
                let result = transfer(&card.join("photo.JPG"), &dest.join("photo.JPG"), false);
                b_done_tx.send(()).unwrap();
                result
            });
            b_started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let premature_b = b_done_rx.recv_timeout(Duration::from_millis(200)).is_ok();
            // Force A's photo publication to fail after its DOP was published.
            fs::write(dest.join("photo.ARW"), b"external collision").unwrap();
            resume_tx.send(()).unwrap();
            let a = a.join().unwrap().unwrap();
            let b = b.join().unwrap().unwrap();
            assert!(
                !premature_b,
                "B shared metadata before A's publication/rollback finished"
            );
            assert!(matches!(a, TransferOutcome::Copied { renamed: true, .. }));
            assert!(matches!(b, TransferOutcome::Copied { renamed: false, .. }));
        });
        assert_eq!(
            fs::read(dest.join("photo.ARW")).unwrap(),
            b"external collision"
        );
        assert_eq!(fs::read(dest.join("photo-2.ARW")).unwrap(), b"RAW image");
        assert_eq!(
            fs::read(dest.join("photo-2.dop")).unwrap(),
            b"shared DOP edits"
        );
        assert_eq!(fs::read(dest.join("photo.JPG")).unwrap(), b"JPEG image");
        assert_eq!(
            fs::read(dest.join("photo.dop")).unwrap(),
            b"shared DOP edits"
        );
    }

    /// In a RAW+JPEG pair the raw owns `IMG.xmp`; the JPEG uses `IMG.JPG.xmp`.
    mod pair_xmp {
        use super::*;

        const PAIR: [&str; 7] = [
            "IMG.ARW",
            "IMG.JPG",
            "IMG.xmp",
            "IMG.JPG.xmp",
            "IMG.ARW.xmp",
            "IMG.dop",
            "IMG.JPG.rrdata",
        ];

        fn card(names: &[&str]) -> (tempfile::TempDir, PathBuf, PathBuf) {
            let root = tempfile::tempdir().unwrap();
            let card = root.path().join("card");
            let dest = root.path().join("dest");
            fs::create_dir(&card).unwrap();
            fs::create_dir(&dest).unwrap();
            for name in names {
                fs::write(card.join(name), format!("body-{name}")).unwrap();
            }
            (root, card, dest)
        }

        fn names(dir: &Path) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }

        fn copy(card: &Path, dest: &Path, name: &str) -> Vec<CopiedFile> {
            let TransferOutcome::Copied { files, .. } =
                transfer(&card.join(name), &dest.join(name), false).unwrap()
            else {
                panic!("expected a copy of {name}");
            };
            files
        }

        fn import_and_remove(card: &Path, dest: &Path, name: &str) {
            let files = copy(card, dest, name);
            remove_import_sources(&files, |path| {
                fs::remove_file(path).map_err(|e| e.to_string())
            })
            .unwrap();
        }

        #[test]
        fn copying_only_the_jpeg_leaves_the_raws_img_xmp_behind() {
            let (_root, card, dest) = card(&PAIR);
            copy(&card, &dest, "IMG.JPG");
            assert_eq!(
                names(&dest),
                ["IMG.JPG", "IMG.JPG.rrdata", "IMG.JPG.xmp", "IMG.dop"]
            );
            assert_eq!(names(&card).len(), PAIR.len());
        }

        #[test]
        fn copying_the_raw_takes_img_xmp_and_not_the_jpegs_file() {
            let (_root, card, dest) = card(&PAIR);
            copy(&card, &dest, "IMG.ARW");
            assert_eq!(
                names(&dest),
                ["IMG.ARW", "IMG.ARW.xmp", "IMG.dop", "IMG.xmp"]
            );
            assert_eq!(fs::read(dest.join("IMG.xmp")).unwrap(), b"body-IMG.xmp");
        }

        #[test]
        fn copying_both_in_turn_gives_every_file_once() {
            let (_root, card, dest) = card(&PAIR);
            copy(&card, &dest, "IMG.ARW");
            copy(&card, &dest, "IMG.JPG");
            assert_eq!(names(&dest).len(), PAIR.len());
        }

        #[test]
        fn upper_case_xmp_and_other_raw_formats_follow_the_same_rule() {
            let (_root, card, dest) = card(&["IMG.dng", "IMG.png", "IMG.XMP", "IMG.png.XMP"]);
            copy(&card, &dest, "IMG.png");
            assert_eq!(names(&dest), ["IMG.png", "IMG.png.XMP"]);
        }

        #[test]
        fn a_lone_jpeg_or_one_beside_a_case_differing_raw_still_brings_img_xmp() {
            let (_root, card, dest) = card(&["A.JPG", "A.xmp", "b.JPG", "B.ARW", "b.xmp"]);
            copy(&card, &dest, "A.JPG");
            copy(&card, &dest, "b.JPG");
            assert_eq!(names(&dest), ["A.JPG", "A.xmp", "b.JPG", "b.xmp"]);
        }

        #[test]
        fn a_lone_raw_and_darktable_names_copy_as_before() {
            let (_root, card, dest) =
                card(&["A.ARW", "A.xmp", "B.ARW", "B.ARW.xmp", "B.JPG", "B.JPG.xmp"]);
            copy(&card, &dest, "A.ARW");
            copy(&card, &dest, "B.JPG");
            assert_eq!(names(&dest), ["A.ARW", "A.xmp", "B.JPG", "B.JPG.xmp"]);
        }

        #[test]
        fn importing_only_the_raw_removes_img_xmp_from_the_card() {
            let (_root, card, dest) = card(&PAIR);
            import_and_remove(&card, &dest, "IMG.ARW");
            assert_eq!(
                names(&card),
                ["IMG.JPG", "IMG.JPG.rrdata", "IMG.JPG.xmp", "IMG.dop"]
            );
            assert_eq!(
                names(&dest),
                ["IMG.ARW", "IMG.ARW.xmp", "IMG.dop", "IMG.xmp"]
            );
        }

        #[test]
        fn importing_only_the_jpeg_never_removes_img_xmp() {
            let (_root, card, dest) = card(&PAIR);
            import_and_remove(&card, &dest, "IMG.JPG");
            assert_eq!(
                names(&card),
                ["IMG.ARW", "IMG.ARW.xmp", "IMG.dop", "IMG.xmp"]
            );
            assert_eq!(
                names(&dest),
                ["IMG.JPG", "IMG.JPG.rrdata", "IMG.JPG.xmp", "IMG.dop"]
            );
        }

        #[test]
        fn importing_both_with_removal_empties_the_card_and_keeps_everything() {
            let (_root, card, dest) = card(&PAIR);
            import_and_remove(&card, &dest, "IMG.ARW");
            import_and_remove(&card, &dest, "IMG.JPG");
            assert!(names(&card).is_empty());
            assert_eq!(names(&dest).len(), PAIR.len());
        }

        #[test]
        fn img_xmp_stays_on_the_card_while_anything_else_may_own_it() {
            for other in ["IMG.DNG", "img.jpg", "IMG.zzz"] {
                let (_root, card, dest) = card(&["IMG.ARW", other, "IMG.xmp"]);
                import_and_remove(&card, &dest, "IMG.ARW");
                let mut expected = [other, "IMG.xmp"];
                expected.sort();
                assert_eq!(names(&card), expected, "with {other} left");
                assert!(dest.join("IMG.xmp").exists());
            }
        }

        #[test]
        fn a_lone_raw_import_removes_its_xmp_as_before() {
            let (_root, card, dest) = card(&["IMG.ARW", "IMG.xmp"]);
            import_and_remove(&card, &dest, "IMG.ARW");
            assert!(names(&card).is_empty());
            assert_eq!(names(&dest), ["IMG.ARW", "IMG.xmp"]);
        }
    }
}
