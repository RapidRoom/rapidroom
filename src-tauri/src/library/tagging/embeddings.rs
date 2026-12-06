//! CLIP image embeddings kept per folder, for text search and "Find similar".
//! Idea from Lap (julyx10/lap@c306fc9c): store one CLIP image embedding per photo and rank
//! by cosine similarity. RapidRoom keeps them in the app cache, one small file per folder.

use half::f16;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const EMBEDDING_DIM: usize = 512;
const MAGIC: &[u8; 8] = b"RRCLIP01";
const STORE_DIR: &str = "clip-embeddings";

/// Identifies one version of a file without reading it: its size and modification time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub size: u64,
    pub modified_ns: u64,
}

impl Fingerprint {
    /// The modification time in whole seconds, as the library listing reports it.
    pub fn modified_secs(&self) -> u64 {
        self.modified_ns / 1_000_000_000
    }

    pub fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let modified_ns = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos() as u64;
        Some(Self {
            size: meta.len(),
            modified_ns,
        })
    }
}

struct Entry {
    fingerprint: Fingerprint,
    embedding: Vec<f16>,
}

/// The embeddings of the photos in one folder, keyed by file name.
#[derive(Default)]
pub struct FolderEmbeddings {
    entries: HashMap<String, Entry>,
}

pub fn normalize(vector: &mut [f32]) {
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        vector.iter_mut().for_each(|v| *v /= norm);
    }
}

impl FolderEmbeddings {
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True when `name` has an embedding made from this exact version of the file.
    pub fn is_current(&self, name: &str, fingerprint: Fingerprint) -> bool {
        self.entries
            .get(name)
            .is_some_and(|entry| entry.fingerprint == fingerprint)
    }

    fn vector(entry: &Entry) -> Vec<f32> {
        let mut vector: Vec<f32> = entry.embedding.iter().map(|v| v.to_f32()).collect();
        normalize(&mut vector);
        vector
    }

    /// The stored embedding, unit length, when it was made from this exact version of the file.
    pub fn get_current(&self, name: &str, fingerprint: Fingerprint) -> Option<Vec<f32>> {
        let entry = self
            .entries
            .get(name)
            .filter(|entry| entry.fingerprint == fingerprint)?;
        Some(Self::vector(entry))
    }

    /// The stored embedding, unit length, when its file has the modification time (whole
    /// seconds) the library listing shows now. Searches use this, so a big folder on a network
    /// share needs no per-file `stat`; the listing has no size, so only the time is compared.
    pub fn get_listed(&self, name: &str, modified_secs: u64) -> Option<Vec<f32>> {
        let entry = self
            .entries
            .get(name)
            .filter(|entry| entry.fingerprint.modified_secs() == modified_secs)?;
        Some(Self::vector(entry))
    }

    pub fn insert(&mut self, name: String, fingerprint: Fingerprint, embedding: &[f32]) {
        if embedding.len() != EMBEDDING_DIM || embedding.iter().any(|v| !v.is_finite()) {
            return;
        }
        let mut vector = embedding.to_vec();
        normalize(&mut vector);
        self.entries.insert(
            name,
            Entry {
                fingerprint,
                embedding: vector.into_iter().map(f16::from_f32).collect(),
            },
        );
    }

    /// Drops entries for files that are no longer in the folder.
    pub fn retain_names(&mut self, keep: impl Fn(&str) -> bool) -> bool {
        let before = self.entries.len();
        self.entries.retain(|name, _| keep(name));
        self.entries.len() != before
    }

    pub fn encode(&self, folder: &Path) -> Vec<u8> {
        let folder = folder.to_string_lossy();
        let mut out =
            Vec::with_capacity(32 + folder.len() + self.entries.len() * (EMBEDDING_DIM * 2 + 64));
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&(folder.len() as u32).to_le_bytes());
        out.extend_from_slice(folder.as_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        let mut names: Vec<&String> = self.entries.keys().collect();
        names.sort_unstable();
        for name in names {
            let entry = &self.entries[name];
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&entry.fingerprint.size.to_le_bytes());
            out.extend_from_slice(&entry.fingerprint.modified_ns.to_le_bytes());
            for value in &entry.embedding {
                out.extend_from_slice(&value.to_bits().to_le_bytes());
            }
        }
        out
    }

    /// `None` for a file from another folder (hash collision), another format or a torn write.
    pub fn decode(bytes: &[u8], folder: &Path) -> Option<Self> {
        let mut reader = Reader { bytes, pos: 0 };
        if reader.take(MAGIC.len())? != MAGIC {
            return None;
        }
        let folder_len = reader.u32()? as usize;
        if reader.take(folder_len)? != folder.to_string_lossy().as_bytes() {
            return None;
        }
        let count = reader.u32()? as usize;
        let mut entries = HashMap::with_capacity(count.min(1 << 20));
        for _ in 0..count {
            let name_len = reader.u32()? as usize;
            let name = String::from_utf8(reader.take(name_len)?.to_vec()).ok()?;
            let fingerprint = Fingerprint {
                size: reader.u64()?,
                modified_ns: reader.u64()?,
            };
            let raw = reader.take(EMBEDDING_DIM * 2)?;
            let embedding = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| f16::from_bits(u16::from_le_bytes(*pair)))
                .collect();
            entries.insert(
                name,
                Entry {
                    fingerprint,
                    embedding,
                },
            );
        }
        (reader.pos == bytes.len()).then_some(Self { entries })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

pub fn stores_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(STORE_DIR)
}

pub fn store_path(cache_dir: &Path, folder: &Path) -> PathBuf {
    let digest = Sha256::digest(folder.to_string_lossy().as_bytes());
    stores_dir(cache_dir).join(format!("{}.bin", hex::encode(&digest[..12])))
}

pub fn stored_folder(bytes: &[u8]) -> Option<PathBuf> {
    let mut reader = Reader { bytes, pos: 0 };
    if reader.take(MAGIC.len())? != MAGIC {
        return None;
    }
    let folder_len = reader.u32()? as usize;
    let folder = String::from_utf8(reader.take(folder_len)?.to_vec()).ok()?;
    Some(PathBuf::from(folder))
}

pub fn clear(cache_dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(stores_dir(cache_dir)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// An empty store when the folder has none yet or its file can't be read.
pub fn load(cache_dir: &Path, folder: &Path) -> FolderEmbeddings {
    fs::read(store_path(cache_dir, folder))
        .ok()
        .and_then(|bytes| FolderEmbeddings::decode(&bytes, folder))
        .unwrap_or_default()
}

/// Writes through a temporary file, so a reader never sees half a store.
pub fn save(cache_dir: &Path, folder: &Path, store: &FolderEmbeddings) -> io::Result<()> {
    let path = store_path(cache_dir, folder);
    let dir = path.parent().unwrap_or(cache_dir);
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    io::Write::write_all(&mut temp, &store.encode(folder))?;
    temp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

/// Candidates by cosine similarity to `query` (all unit length), best first, at most `limit`.
pub fn rank<K>(
    query: &[f32],
    candidates: impl IntoIterator<Item = (K, Vec<f32>)>,
    limit: usize,
) -> Vec<(K, f32)> {
    let mut scored: Vec<(K, f32)> = candidates
        .into_iter()
        .filter(|(_, vector)| vector.len() == query.len())
        .map(|(key, vector)| {
            let score = vector.iter().zip(query).map(|(a, b)| a * b).sum::<f32>();
            (key, score)
        })
        .filter(|(_, score)| score.is_finite())
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(limit);
    scored
}

/// Keeps the results that score within `relative_margin` (a fraction of the best score, e.g.
/// `0.12` for 12%) of the best positive match. Whenever the best match clears `floor`, the
/// cut-off never drops below `floor`, preventing borderline queries from pulling in the noise
/// tail.
pub fn keep_within_relative_margin<K>(
    mut ranked: Vec<(K, f32)>,
    relative_margin: f32,
    floor: f32,
) -> Vec<(K, f32)> {
    if let Some(best) = ranked.first().map(|(_, score)| *score) {
        let relative_cut = if best > 0.0 {
            best * (1.0 - relative_margin)
        } else {
            best
        };
        let cutoff = if best >= floor {
            relative_cut.max(floor)
        } else {
            relative_cut
        };
        ranked.retain(|(_, score)| *score >= cutoff);
    }
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(seed: u32) -> Vec<f32> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        let mut v: Vec<f32> = (0..EMBEDDING_DIM)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state as f32 / u32::MAX as f32) - 0.5
            })
            .collect();
        normalize(&mut v);
        v
    }

    fn fp(size: u64) -> Fingerprint {
        Fingerprint {
            size,
            modified_ns: 1_700_000_000_000_000_000,
        }
    }

    #[test]
    fn store_round_trips_through_its_file_format() {
        let folder = Path::new("/photos/2026/trip");
        let mut store = FolderEmbeddings::default();
        store.insert("a.ARW".into(), fp(10), &unit(1));
        store.insert("b.jpg".into(), fp(20), &unit(2));
        let decoded = FolderEmbeddings::decode(&store.encode(folder), folder).unwrap();
        assert_eq!(decoded.len(), 2);
        assert!(decoded.is_current("a.ARW", fp(10)));
        assert!(!decoded.is_current("a.ARW", fp(11)));
        let restored = decoded.get_current("b.jpg", fp(20)).unwrap();
        let cosine: f32 = restored.iter().zip(unit(2)).map(|(a, b)| a * b).sum();
        assert!(cosine > 0.9999, "f16 storage kept cosine {cosine}");
    }

    #[test]
    fn a_store_from_another_folder_or_a_torn_file_is_not_used() {
        let mut store = FolderEmbeddings::default();
        store.insert("a.jpg".into(), fp(1), &unit(1));
        let bytes = store.encode(Path::new("/a"));
        assert!(FolderEmbeddings::decode(&bytes, Path::new("/b")).is_none());
        assert!(FolderEmbeddings::decode(&bytes[..bytes.len() - 1], Path::new("/a")).is_none());
        assert!(FolderEmbeddings::decode(b"garbage", Path::new("/a")).is_none());
    }

    #[test]
    fn save_and_load_use_the_cache_dir_and_wrong_sized_vectors_are_ignored() {
        let cache = tempfile::tempdir().unwrap();
        let folder = Path::new("/photos/x");
        let mut store = FolderEmbeddings::default();
        store.insert("a.jpg".into(), fp(1), &unit(1));
        store.insert("short.jpg".into(), fp(1), &[1.0; 8]);
        store.insert("nan.jpg".into(), fp(1), &[f32::NAN; EMBEDDING_DIM]);
        save(cache.path(), folder, &store).unwrap();
        let loaded = load(cache.path(), folder);
        assert_eq!(loaded.len(), 1);
        assert!(load(cache.path(), Path::new("/photos/y")).is_empty());
    }

    #[test]
    fn clearing_stores_allows_the_next_folder_open_to_rebuild_them() {
        let cache = tempfile::tempdir().unwrap();
        let folder = Path::new("/photos/x");
        let mut store = FolderEmbeddings::default();
        store.insert("a.jpg".into(), fp(1), &unit(1));
        save(cache.path(), folder, &store).unwrap();
        assert_eq!(
            stored_folder(&fs::read(store_path(cache.path(), folder)).unwrap()).as_deref(),
            Some(folder)
        );

        clear(cache.path()).unwrap();
        assert!(!store_path(cache.path(), folder).exists());
        assert!(load(cache.path(), folder).is_empty());

        save(cache.path(), folder, &store).unwrap();
        assert_eq!(load(cache.path(), folder).len(), 1);
        clear(cache.path()).unwrap();
    }

    #[test]
    fn ranking_puts_the_nearest_vector_first_and_honours_the_limit() {
        let query = unit(7);
        let mut near = query.clone();
        near[0] += 0.3;
        normalize(&mut near);
        let candidates = vec![("far", unit(8)), ("near", near), ("same", query.clone())];
        let ranked = rank(&query, candidates, 2);
        assert_eq!(
            ranked.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            ["same", "near"]
        );
        assert!((ranked[0].1 - 1.0).abs() < 1e-5);
    }

    #[test]
    fn relative_margin_scales_with_best_and_respects_floor() {
        // Strong match (0.34): 12% margin cuts at 0.2992, keeping 0.305 and dropping 0.29.
        let strong = vec![("a", 0.34), ("b", 0.305), ("c", 0.29)];
        let kept = keep_within_relative_margin(strong, 0.12, 0.25);
        assert_eq!(kept.iter().map(|(k, _)| *k).collect::<Vec<_>>(), ["a", "b"]);

        // Borderline match (0.26 >= 0.25): 12% would be 0.2288, clamped up to the 0.25 floor.
        let borderline = vec![("a", 0.26), ("b", 0.252), ("c", 0.24)];
        let kept = keep_within_relative_margin(borderline, 0.12, 0.25);
        assert_eq!(kept.iter().map(|(k, _)| *k).collect::<Vec<_>>(), ["a", "b"]);

        // Weak match (0.23 < 0.25): floor does not hide the nearest fallback photos.
        let weak = vec![("a", 0.23), ("b", 0.21), ("c", 0.19)];
        let kept = keep_within_relative_margin(weak, 0.12, 0.25);
        assert_eq!(kept.iter().map(|(k, _)| *k).collect::<Vec<_>>(), ["a", "b"]);
    }

    /// `cargo test --lib measure_5k_photos -- --ignored --nocapture` prints the store size and
    /// the time to load and rank 5,000 photos.
    #[test]
    #[ignore]
    fn measure_5k_photos() {
        let cache = tempfile::tempdir().unwrap();
        let folder = Path::new("/home/user/Pictures/2026/2026-12-01 Trip");
        let mut store = FolderEmbeddings::default();
        for i in 0..5000 {
            store.insert(format!("DSC{i:05}.ARW"), fp(i), &unit(i as u32));
        }
        save(cache.path(), folder, &store).unwrap();
        let size = fs::metadata(store_path(cache.path(), folder))
            .unwrap()
            .len();
        let started = std::time::Instant::now();
        let loaded = load(cache.path(), folder);
        let load_time = started.elapsed();
        let started = std::time::Instant::now();
        let candidates: Vec<(String, Vec<f32>)> = (0..5000)
            .map(|i| {
                let name = format!("DSC{i:05}.ARW");
                let vector = loaded.get_current(&name, fp(i)).unwrap();
                (name, vector)
            })
            .collect();
        let ranked = rank(&unit(42), candidates, 200);
        let rank_time = started.elapsed();
        assert_eq!(ranked[0].0, "DSC00042.ARW");
        println!(
            "5000 photos: store {size} bytes ({:.0} bytes/photo), load {load_time:?}, decode+rank {rank_time:?}",
            size as f64 / 5000.0
        );
    }

    #[test]
    fn removed_files_are_pruned() {
        let mut store = FolderEmbeddings::default();
        store.insert("keep.jpg".into(), fp(1), &unit(1));
        store.insert("gone.jpg".into(), fp(1), &unit(2));
        assert!(store.retain_names(|name| name == "keep.jpg"));
        assert!(!store.retain_names(|name| name == "keep.jpg"));
        assert_eq!(store.len(), 1);
        assert!(!store.is_current("gone.jpg", fp(1)));
    }
}
