//! Lateral-CA fits kept between sessions (#812). Measuring one costs a
//! full-size develop of the raw, so a photo is measured once, not once per start.
//!
//! One line per fit, appended to a file next to the EXIF cache, so that
//! clearing the metadata cache clears it too. The key covers the raw's path,
//! size and time and the version of the measurement. A line holds the fit's
//! exact bits: a render from a stored fit equals one from a fresh measurement.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use super::auto_ca::AutoCa;

/// Raise this when the measurement, or the develop it reads, gives other fits.
const VERSION: u32 = 1;
/// About 100 bytes each. Above this the older half goes.
const KEEP: usize = 20_000;

pub type Stamp = (u64, Option<SystemTime>);
type Fit = Option<AutoCa>;

struct Store {
    file: PathBuf,
    fits: Option<HashMap<String, Fit>>,
}

static STORE: Mutex<Option<Store>> = Mutex::new(None);

pub fn initialize_cache_dir(cache_dir: &Path) {
    *store() = Some(Store::new(cache_dir.join("exif").join("lateral-ca.txt")));
}

fn store() -> MutexGuard<'static, Option<Store>> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The file is gone or stale: read it again at the next use.
pub fn forget() {
    if let Some(store) = store().as_mut() {
        store.fits = None;
    }
}

/// The stored result for `path` as it is now. `Some(None)` is a photo that was
/// measured and gave no reliable fit.
pub fn load(path: &Path, stamp: Stamp) -> Option<Fit> {
    let key = key(path, stamp)?;
    store().as_mut()?.fits().get(&key).copied()
}

pub fn save(path: &Path, stamp: Stamp, fit: Fit) {
    if let Some(key) = key(path, stamp)
        && let Some(store) = store().as_mut()
        && let Err(error) = store.add(key, fit)
    {
        log::warn!("Could not keep a lateral CA measurement: {error}");
    }
}

fn key(path: &Path, (len, modified): Stamp) -> Option<String> {
    let modified = modified?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&VERSION.to_le_bytes());
    hasher.update(&len.to_le_bytes());
    hasher.update(&modified.to_le_bytes());
    hasher.update(path.to_string_lossy().as_bytes());
    Some(hasher.finalize().to_hex()[..32].to_string())
}

fn to_line(key: &str, fit: Fit) -> String {
    let Some(AutoCa { red, blue, reach }) = fit else {
        return format!("{key} -\n");
    };
    let bits: String = red
        .iter()
        .chain(&blue)
        .chain([&reach])
        .map(|value| format!("{:08x}", value.to_bits()))
        .collect();
    format!("{key} {bits}\n")
}

/// `None` for a line cut off by a crash or a full disk.
fn from_line(line: &str) -> Option<(String, Fit)> {
    let (key, bits) = line.split_once(' ').filter(|(key, _)| key.len() == 32)?;
    if bits == "-" {
        return Some((key.to_string(), None));
    }
    if bits.len() != 56 {
        return None;
    }
    let mut values = [0.0; 7];
    for (i, value) in values.iter_mut().enumerate() {
        *value = f32::from_bits(u32::from_str_radix(bits.get(i * 8..i * 8 + 8)?, 16).ok()?);
    }
    let [r0, r1, r2, b0, b1, b2, reach] = values;
    let fit = AutoCa {
        red: [r0, r1, r2],
        blue: [b0, b1, b2],
        reach,
    };
    Some((key.to_string(), Some(fit)))
}

impl Store {
    fn new(file: PathBuf) -> Self {
        Self { file, fits: None }
    }

    fn fits(&mut self) -> &mut HashMap<String, Fit> {
        self.fits.get_or_insert_with(|| {
            let text = std::fs::read_to_string(&self.file).unwrap_or_default();
            let mut lines: Vec<&str> = text.lines().collect();
            if lines.len() > KEEP {
                lines.drain(..lines.len() - KEEP / 2);
                let newest = lines.join("\n") + "\n";
                let _ = crate::library::file_ops::write_file_atomic(&self.file, newest.as_bytes());
            }
            lines.into_iter().filter_map(from_line).collect()
        })
    }

    fn add(&mut self, key: String, fit: Fit) -> std::io::Result<()> {
        let line = to_line(&key, fit);
        self.fits().insert(key, fit);
        if let Some(folder) = self.file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file)?
            .write_all(line.as_bytes())
    }
}

/// A map of the `LIMIT` most recently used entries.
pub struct Recent<K, V> {
    entries: HashMap<K, (u64, V)>,
    clock: u64,
}

const LIMIT: usize = 64;

impl<K, V> Default for Recent<K, V> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }
}

impl<K: std::hash::Hash + Eq + Clone, V> Recent<K, V> {
    pub fn get<Q>(&mut self, key: &Q) -> Option<&V>
    where
        K: std::borrow::Borrow<Q>,
        Q: std::hash::Hash + Eq + ?Sized,
    {
        self.clock += 1;
        let (used, value) = self.entries.get_mut(key)?;
        *used = self.clock;
        Some(value)
    }

    pub fn insert(&mut self, key: K, value: V) {
        if self.entries.len() >= LIMIT
            && !self.entries.contains_key(&key)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.clock += 1;
        self.entries.insert(key, (self.clock, value));
    }

    pub fn remove<Q>(&mut self, key: &Q)
    where
        K: std::borrow::Borrow<Q>,
        Q: std::hash::Hash + Eq + ?Sized,
    {
        self.entries.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_survive_a_restart_bit_for_bit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("exif").join("lateral-ca.txt");
        // Values with no short decimal form, a negative zero and a subnormal.
        let fit = AutoCa {
            red: [1.0 / 3.0, -0.0, 1.0e-40],
            blue: [-7.0e-5, 0.1, f32::MIN_POSITIVE],
            reach: 0.812_345_6,
        };
        let photo = Path::new("/photos/a.ARW");
        let stamp = (5, Some(UNIX_EPOCH + std::time::Duration::from_nanos(77)));
        let [a, b] = [stamp, (6, stamp.1)].map(|stamp| key(photo, stamp).unwrap());
        let mut store = Store::new(file.clone());
        store.add(a.clone(), Some(fit)).unwrap();
        // A write cut short spoils its own line and the one glued to it, no more.
        let cut = &to_line(&b, Some(fit))[..50];
        std::fs::write(&file, std::fs::read_to_string(&file).unwrap() + cut).unwrap();
        store.add("glued".into(), None).unwrap();
        store.add(b.clone(), None).unwrap();

        let mut store = Store::new(file);
        let bits = |fit: AutoCa| to_line("", Some(fit));
        assert_eq!(bits(store.fits()[&a].unwrap()), bits(fit));
        assert_eq!(store.fits()[&b], None);
        assert_eq!(store.fits().len(), 2);
    }

    #[test]
    fn the_oldest_entry_makes_room() {
        let mut recent = Recent::default();
        for i in 0..LIMIT {
            recent.insert(i, i);
        }
        recent.get(&0);
        recent.insert(LIMIT, LIMIT);
        assert!(recent.get(&0).is_some(), "just used");
        assert!(recent.get(&1).is_none(), "the oldest");
        assert_eq!(recent.entries.len(), LIMIT);
    }
}
