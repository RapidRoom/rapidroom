//! Photos that are renamed, deleted and edited at random, in RapidRoom and in Lightroom, with imports
//! in between. After each import every edit must be beside its photo, or be counted (#1347).

use super::*;
use std::collections::BTreeMap;

const PLACES: i64 = 9;
/// Instead of a photo: counted as unclear, or without any photo.
const TOLD: i64 = 0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Edit(usize),
    Star(usize),
    OldEdit(usize),
    Copy(usize),
    List(usize),
    Touch(usize),
    /// In Lightroom, by one of two catalogs.
    Close(usize),
    Swap(usize, usize, usize),
    Free(usize, usize, usize),
    Delete(usize, usize),
    Remove(usize, usize),
    Add(usize, usize),
    /// In RapidRoom.
    SwapHere(usize, usize),
    FreeHere(usize, usize),
    Relink(usize),
    Import(usize, Mode),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Whole,
    Crash(usize),
    ReadOnly,
    NoTrash,
    Part(usize),
}

struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % below
    }

    fn op(&mut self) -> Op {
        let (a, b, c) = (self.next(8), self.next(8), self.next(4) / 3);
        match self.next(40) {
            0..=6 => Op::Edit(a),
            7..=8 => Op::Star(a),
            9 => Op::OldEdit(a),
            10..=11 => Op::Copy(a),
            12..=14 => Op::List(a),
            15 => Op::Touch(a),
            16..=18 => Op::Close(c),
            19..=20 => Op::Swap(a, b, c),
            21..=22 => Op::Free(a, b, c),
            23..=24 => Op::Delete(a, c),
            25 => Op::Remove(a, c),
            26 => Op::Add(b, c),
            27 => Op::SwapHere(a, b),
            28 => Op::FreeHere(a, b),
            29..=30 => Op::Relink(c),
            _ => Op::Import(
                c,
                match self.next(12) {
                    0..=1 => Mode::Crash(self.next(14)),
                    2 => Mode::ReadOnly,
                    3 => Mode::NoTrash,
                    4 => Mode::Part(1 + self.next(4)),
                    _ => Mode::Whole,
                },
            ),
        }
    }
}

struct World {
    library: Library,
    other: TestCatalog,
    /// The name of each living photo, and what each catalog thinks it is.
    names: BTreeMap<i64, i64>,
    known: [BTreeMap<i64, i64>; 2],
    imported: [HashSet<i64>; 2],
    /// Photo of each edit, and those that it was counted for.
    owner: Vec<HashSet<i64>>,
    last: Vec<i64>,
    /// Edits made between a rename outside and the import.
    between: HashSet<usize>,
    /// Photo of each album entry.
    entries: Vec<i64>,
    /// Renamed outside, and no import has seen it: older versions and new albums can't tell.
    /// Which catalogs had the photo by then.
    pending: HashMap<i64, [bool; 2]>,
    /// An import took other photos for these, as its catalog did not know of a rename.
    mixed_up: HashSet<i64>,
    /// Its file was changed, or looks like that of another one.
    unproven: HashSet<i64>,
    twins: HashSet<i64>,
    /// Renamed outside when an import broke off. Renamed once more, no import can follow it.
    broken_off: HashSet<i64>,
    /// Edits that were counted as unclear.
    log: Vec<String>,
}

fn serials(text: &str) -> Vec<usize> {
    let parts = text.split("serial-").skip(1);
    let number = |part: &str| {
        let end = part.find(|c: char| !c.is_ascii_digit());
        part[..end.unwrap_or(part.len())].parse().unwrap()
    };
    parts.map(number).collect()
}

impl World {
    fn new(random: &mut Random) -> Self {
        let library = Library::beside_others();
        let other = TestCatalog::create(&library.path("other.lrcat"));
        other.root(1, &format!("{}/", library.dir.path().display()), None);
        other.folder(1, 1, "");
        let count = 3 + random.next(4) as i64;
        for id in 1..=5 {
            std::fs::remove_file(library.photo(id)).unwrap();
        }
        library.sql(&format!(
            "PRAGMA synchronous = OFF; DELETE FROM Adobe_images WHERE id_local <> {LAST};
             DELETE FROM AgLibraryFile WHERE id_local <> {LAST}"
        ));
        other
            .connection
            .execute_batch("PRAGMA synchronous = OFF")
            .unwrap();
        let mut names = BTreeMap::new();
        let mut unproven = HashSet::new();
        for id in 1..=count {
            // Some photos of a burst look the same.
            let look = if random.next(8) == 0 { 1 } else { id };
            if look != id {
                unproven.extend([1, id]);
            }
            library.write(id, 10 + look as u64, 10 + look as usize);
            library.catalog.image(id, 1, &id.to_string(), "tif");
            other.image(id, 1, &id.to_string(), "tif");
            names.insert(id, id);
        }
        other.image(LAST, 1, &LAST.to_string(), "tif");
        ALBUMS.set(Some(Vec::new()));
        Self {
            library,
            other,
            known: [names.clone(), names.clone()],
            names,
            imported: Default::default(),
            owner: Vec::new(),
            last: Vec::new(),
            between: HashSet::new(),
            entries: Vec::new(),
            pending: HashMap::new(),
            mixed_up: HashSet::new(),
            twins: unproven.clone(),
            broken_off: HashSet::new(),
            unproven,
            log: Vec::new(),
        }
    }

    fn catalog(&self, which: usize) -> &TestCatalog {
        [&self.library.catalog, &self.other][which]
    }

    fn pick(&self, n: usize) -> Option<(i64, i64)> {
        let count = self.names.len();
        let (id, name) = self.names.iter().nth(n % count.max(1))?;
        Some((*id, *name))
    }

    /// An older version is not used any more after the first import by this one.
    fn is_unseen(&self) -> bool {
        self.pending.is_empty() && self.imported.iter().all(HashSet::is_empty)
    }

    fn free(&self, n: usize) -> Option<i64> {
        let is_taken = |name: &i64| self.names.values().any(|taken| taken == name);
        let free: Vec<i64> = (1..=PLACES).filter(|name| !is_taken(name)).collect();
        free.get(n % free.len().max(1)).copied()
    }

    fn serial(&mut self, id: i64) -> String {
        if !self.pending.is_empty() {
            self.between.insert(self.owner.len());
        }
        self.owner.push(HashSet::from([id]));
        self.last.push(id);
        format!("serial-{}", self.owner.len() - 1)
    }

    fn families(&self, name: i64) -> Vec<PathBuf> {
        let start = format!("{name}.tif.");
        let files = std::fs::read_dir(self.library.dir.path()).unwrap();
        let mut found: Vec<_> = files
            .map(|file| file.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(&start)
            })
            .collect();
        found.sort();
        found
    }

    fn rename_outside(&mut self, which: usize, names: &[(i64, i64)]) {
        // A program renames only files that it can find.
        let can = names
            .iter()
            .all(|(id, _)| self.known[which].get(id) == self.names.get(id));
        if !can || names.is_empty() {
            return;
        }
        let moves = names.iter().map(|(id, to)| {
            FileMove::new(self.library.photo(self.names[id]), self.library.photo(*to))
        });
        execute(&moves.collect::<Vec<_>>()).unwrap();
        for (id, to) in names {
            self.names.insert(*id, *to);
            self.know(which, *id, *to);
        }
        for (id, _) in names {
            if self.broken_off.contains(id) {
                let edits = self.owner.iter().enumerate();
                let edits = edits.filter(|(_, owner)| owner.contains(id));
                self.between.extend(edits.map(|(serial, _)| serial));
                let entries = self.entries.iter_mut();
                entries
                    .filter(|entry| *entry == id)
                    .for_each(|entry| *entry = 0);
            }
            let had = [0, 1].map(|n| self.imported[n].contains(id));
            let before = self.pending.get(id).copied().unwrap_or([true; 2]);
            let both = [0, 1].map(|n| before[n] && had[n]);
            self.pending.insert(*id, both);
        }
    }

    fn know(&mut self, which: usize, id: i64, name: i64) {
        self.known[which].insert(id, name);
        self.catalog(which)
            .connection
            .execute_batch(&format!(
                "UPDATE AgLibraryFile SET baseName = '{name}' WHERE id_local = {id}"
            ))
            .unwrap();
    }

    fn forget(&mut self, which: usize, id: i64) {
        self.known[which].remove(&id);
        self.catalog(which)
            .connection
            .execute_batch(&format!(
                "DELETE FROM Adobe_images WHERE rootFile = {id};
                 DELETE FROM AgLibraryFile WHERE id_local = {id}"
            ))
            .unwrap();
    }

    fn rename_here(&mut self, names: &[(i64, i64)]) {
        let mut moved = Vec::new();
        for (id, to) in names {
            let from = self.names[id];
            moved.push((self.library.photo(from), self.library.photo(*to)));
            for file in self.families(from) {
                let name = file.file_name().unwrap().to_string_lossy().into_owned();
                let rest = &name[from.to_string().len()..];
                moved.push((file.clone(), file.with_file_name(format!("{to}{rest}"))));
            }
        }
        let files: Vec<_> = moved.iter().map(|(a, b)| FileMove::new(a, b)).collect();
        execute(&files).unwrap();
        let path = |path: &PathBuf| path.to_string_lossy().into_owned();
        let renamed = moved.iter().map(|(a, b)| (path(a), path(b))).collect();
        change_albums(Some(&renamed), None).unwrap();
        moved_photos::note(&moved);
        for (id, to) in names {
            self.names.insert(*id, *to);
        }
    }

    fn run(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Edit(n) | Op::Star(n) | Op::Copy(n) => {
                let Some((id, name)) = self.pick(n) else {
                    return Ok(());
                };
                let text = self.serial(id);
                let path = self.library.sidecar(name);
                let path = match op {
                    Op::Copy(_) => {
                        let tag = format!("{:06x}", self.owner.len() + 0xabc000);
                        path.with_file_name(format!("{name}.tif.{tag}.rrdata"))
                    }
                    _ => path,
                };
                sidecar::update_sidecar_file(&path, |metadata| match op {
                    Op::Star(_) => {
                        apply_user_rating(metadata, 1 + (n % 5) as u8);
                        metadata.meta.caption = text;
                    }
                    _ => metadata.adjustments = json!({ "exposure": 1, "note": text }),
                })
                .unwrap();
                if self.pending.is_empty() {
                    self.entries.push(id);
                    let photo = self.library.photo(name).to_string_lossy().into_owned();
                    ALBUMS.with_borrow_mut(|albums| albums.as_mut().unwrap().push(photo));
                }
            }
            Op::OldEdit(n) => {
                if let Some((id, name)) = self.pick(n).filter(|_| self.is_unseen()) {
                    let text = self.serial(id);
                    let path = self.library.sidecar(name);
                    let stored = std::fs::read(&path).unwrap_or(br#"{"version": 2}"#.to_vec());
                    let mut stored: Value = serde_json::from_slice(&stored).unwrap();
                    stored["adjustments"] = json!({ "exposure": 1, "note": text });
                    std::fs::write(path, stored.to_string()).unwrap();
                }
            }
            Op::List(n) => {
                if let Some((_, name)) = self.pick(n) {
                    let photo = self.library.photo(name);
                    let exif = HashMap::from([("Make".into(), "SONY".into())]);
                    crate::metadata::rapidroom_sidecar::persist_missing_exif(&photo, exif);
                    crate::metadata::exif_processing::read_rrexif_sidecar(&photo);
                }
            }
            Op::Touch(n) => {
                if let Some((id, name)) = self.pick(n) {
                    self.unproven.insert(id);
                    if self.twins.contains(&id) {
                        self.mixed_up.extend(&self.twins);
                    }
                    let many = self.owner.len() + self.log.len();
                    self.library.write(name, 100 + many as u64, 60 + many);
                }
            }
            Op::Close(which) => {
                let mut photos: Vec<(i64, i64)> =
                    self.names.iter().map(|(a, b)| (*b, *a)).collect();
                photos.sort();
                let names = photos.iter().zip(1..).map(|((_, id), to)| (*id, to));
                let names: Vec<_> = names.filter(|(id, to)| self.names[id] != *to).collect();
                self.rename_outside(which, &names);
            }
            Op::Swap(a, b, which) => {
                if let (Some(a), Some(b)) = (self.pick(a), self.pick(b))
                    && a != b
                {
                    self.rename_outside(which, &[(a.0, b.1), (b.0, a.1)]);
                }
            }
            Op::Free(a, b, which) => {
                if let (Some(a), Some(to)) = (self.pick(a), self.free(b)) {
                    self.rename_outside(which, &[(a.0, to)]);
                }
            }
            Op::Delete(n, which) | Op::Remove(n, which) => {
                let Some((id, name)) = self.pick(n) else {
                    return Ok(());
                };
                if self.names.len() < 2 || self.known[which].get(&id) != Some(&name) {
                    return Ok(());
                }
                self.forget(which, id);
                if matches!(op, Op::Delete(..)) {
                    std::fs::remove_file(self.library.photo(name)).unwrap();
                    self.names.remove(&id);
                }
            }
            Op::Add(n, which) => {
                let Some(name) = self.free(n) else {
                    return Ok(());
                };
                let id = 10 + self.owner.len() as i64 + self.log.len() as i64 * 100;
                self.library
                    .write(name, 1000 + id as u64, 30 + id as usize % 50);
                let catalog = self.catalog(which);
                catalog.image(id, 1, &name.to_string(), "tif");
                // An import ends before the last photo.
                catalog
                    .connection
                    .execute_batch(&format!(
                        "DELETE FROM Adobe_images WHERE rootFile IN
                            (SELECT id_local FROM AgLibraryFile WHERE baseName = '{LAST}');
                         DELETE FROM AgLibraryFile WHERE baseName = '{LAST}'"
                    ))
                    .unwrap();
                let last = LAST + 100_000 + id;
                catalog.image(last, 1, "99", "tif");
                self.names.insert(id, name);
                self.known[which].insert(id, name);
            }
            Op::SwapHere(a, b) => {
                if let (Some(a), Some(b)) = (self.pick(a), self.pick(b))
                    && a != b
                    && self.pending.is_empty()
                {
                    self.rename_here(&[(a.0, b.1), (b.0, a.1)]);
                }
            }
            Op::FreeHere(a, b) => {
                if let (Some(a), Some(to)) = (self.pick(a), self.free(b))
                    && self.pending.is_empty()
                    && self.families(to).is_empty()
                {
                    self.rename_here(&[(a.0, to)]);
                }
            }
            Op::Relink(which) => {
                for (id, name) in self.names.clone() {
                    if self.known[which].contains_key(&id) {
                        self.know(which, id, name);
                    }
                }
                for id in self.known[which].clone().into_keys() {
                    if !self.names.contains_key(&id) {
                        self.forget(which, id);
                    }
                }
            }
            Op::Import(which, mode) => return self.import(which, mode),
        }
        Ok(())
    }

    fn all_serials(&self) -> HashSet<usize> {
        let folders = [self.library.dir.path().to_path_buf(), trash_folder()];
        let files = folders
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok());
        files
            .flatten()
            .filter_map(|file| std::fs::read_to_string(file.unwrap().path()).ok())
            .flat_map(|text| serials(&text))
            .collect()
    }

    fn import(&mut self, which: usize, mode: Mode) -> Result<(), String> {
        let before = self.all_serials();
        for (id, name) in &self.known[which] {
            let here = self.names.iter().find(|(_, now)| *now == name);
            let Some((here, _)) = here.filter(|(here, _)| *here != id) else {
                continue;
            };
            let is_proven = |id| {
                self.imported[which].contains(id)
                    && self.known[which].contains_key(id)
                    && !self.unproven.contains(id)
            };
            if !is_proven(id) || !is_proven(here) {
                self.mixed_up.extend([*id, *here]);
            }
            // An album entry with this name can be meant for both.
            for entry in &mut self.entries {
                if entry == id || entry == here {
                    *entry = 0;
                }
            }
        }
        // One that looks the same can only be told apart when the catalog has both.
        let is_unknown = |id: &i64| {
            !self.known[which].contains_key(id)
                && (self.names.contains_key(id) || !self.imported[which].contains(id))
        };
        if self
            .twins
            .iter()
            .any(|id| is_unknown(id) || self.mixed_up.contains(id))
        {
            self.mixed_up.extend(&self.twins);
        }
        let trash = trash_folder();
        let catalog = self.library.path(["test.lrcat", "other.lrcat"][which]);
        let masters = "SELECT count(*) FROM Adobe_images WHERE masterImage IS NULL";
        let connection = &self.catalog(which).connection;
        let photos: i64 = connection.query_row(masters, [], |row| row.get(0)).unwrap();
        let left = match mode {
            Mode::Part(left) => left,
            _ => 1,
        };
        #[cfg(unix)]
        let allow = |mode| {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(self.library.dir.path(), mode).unwrap();
        };
        #[cfg(not(unix))]
        let allow = |_| {};
        let hidden = trash.with_file_name("no-trash");
        match mode {
            Mode::ReadOnly => allow(0o555),
            Mode::NoTrash => std::fs::rename(&trash, &hidden).unwrap(),
            _ => {}
        }
        let albums = ALBUMS.take();
        let data = self.library.path("data");
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let (report, albums) = pool.install(|| {
            crate::catalog::TEST_DATA_DIR.set(Some(data));
            ALBUMS.set(albums);
            if let Mode::Crash(after) = mode {
                crash::AFTER.set(Some(after));
            }
            let done = AtomicUsize::new(0);
            let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_until(
                    SourceApp::Lightroom,
                    &catalog,
                    ApplyOptions::default(),
                    &|current, _| done.store(current, Ordering::Relaxed),
                    &|| done.load(Ordering::Relaxed) + left >= photos as usize,
                )
            }));
            crash::AFTER.set(None);
            let report = match report {
                Ok(report) => Some(report),
                Err(_) => {
                    recover();
                    None
                }
            };
            crate::catalog::TEST_DATA_DIR.set(None);
            (report, ALBUMS.take())
        });
        ALBUMS.set(albums);
        lrbridge::imported();
        match mode {
            Mode::ReadOnly => allow(0o755),
            Mode::NoTrash => std::fs::rename(&hidden, &trash).unwrap(),
            _ => {}
        }
        // The next write must not look like one of this moment.
        std::thread::sleep(Duration::from_millis(5));
        let lost: Vec<_> = before.difference(&self.all_serials()).copied().collect();
        if !lost.is_empty() {
            return Err(format!("LOST edits {lost:?}"));
        }
        let Some(report) = report else {
            self.broken_off.extend(self.pending.keys());
            self.log.push("crashed".into());
            return Ok(());
        };
        let report = report.map_err(|e| format!("ERROR {e}"))?;
        self.log.push(format!(
            "followed {} unclear {:?} failed {} names {:?}",
            report.followed,
            self.library.unclear(&report),
            report.failed,
            self.names
        ));
        let unclear: HashSet<i64> = self
            .library
            .unclear(&report)
            .iter()
            .filter_map(|name| name.parse::<i64>().ok())
            .collect();
        self.settle(&unclear);
        // Counted once, whatever it is about.
        let told = |id: &i64| {
            self.names
                .get(id)
                .is_some_and(|name| unclear.contains(name))
        };
        for photos in &mut self.owner {
            if photos.iter().any(told) {
                photos.insert(TOLD);
            }
        }
        for (id, name) in &self.names {
            for (_, serial) in self.edits_at(*name) {
                if self.owner[serial].contains(id) {
                    self.last[serial] = *id;
                }
            }
        }
        let knows = self.known[which]
            .iter()
            .all(|(id, name)| self.names.get(id) == Some(name));
        let is_whole = !matches!(mode, Mode::Part(_)) && report.failed == 0 && !report.is_waiting;
        if !is_whole {
            self.broken_off.extend(self.pending.keys());
        }
        if !knows || !is_whole {
            return Ok(());
        }
        if self.imported[which].is_empty() {
            // The first import can't know better, and what is without a photo is nobody's.
            self.settle(&(1..=PLACES).collect());
            self.entries.fill(0);
        } else {
            self.check(which)?;
        }
        let [seen, other] = [which, 1 - which].map(|n| &self.imported[n]);
        // The first import of a catalog can't see it, but the next one of the other catalog will.
        let names = &self.names;
        self.pending
            .retain(|id, had| names.contains_key(id) && !had[which] && had[1 - which]);
        // Nor can any import say where a photo was before it was in a catalog.
        for entry in &mut self.entries {
            if !seen.contains(entry) && !other.contains(entry) {
                *entry = 0;
            }
        }
        for (id, name) in &self.known[which] {
            if !seen.contains(id) && !other.contains(id) {
                let beside: Vec<_> = self.edits_at(*name).into_iter().map(|(_, n)| n).collect();
                for (serial, owner) in self.owner.iter_mut().enumerate() {
                    if owner.contains(id) && !beside.contains(&serial) {
                        owner.insert(TOLD);
                    }
                }
            }
        }
        self.imported[which].extend(self.known[which].keys());
        self.broken_off.clear();
        Ok(())
    }

    fn edits_at(&self, place: i64) -> Vec<(String, usize)> {
        let files = self.families(place).into_iter().flat_map(|file| {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            serials(&text)
                .into_iter()
                .map(move |serial| (name.clone(), serial))
        });
        files.collect()
    }

    /// From now on these are the edits of the photos they lie beside.
    fn settle(&mut self, places: &HashSet<i64>) {
        for place in places {
            let here = self.names.iter().find(|(_, name)| *name == place);
            let here = here.map_or(TOLD, |(id, _)| *id);
            for (_, serial) in self.edits_at(*place) {
                self.owner[serial].insert(here);
                self.last[serial] = here;
            }
        }
    }

    fn check(&mut self, which: usize) -> Result<(), String> {
        let is_known = |id: &i64| {
            self.known[which].contains_key(id)
                && self.imported[which].contains(id)
                && !self.mixed_up.contains(id)
        };
        let mut strangers = HashSet::new();
        for place in 1..=PLACES {
            let here = self.names.iter().find(|(_, name)| **name == place);
            let here = here.map(|(id, _)| *id);
            for (file, serial) in self.edits_at(place) {
                let owner = &self.owner[serial];
                if owner.contains(&TOLD) || here.is_some_and(|here| owner.contains(&here)) {
                    continue;
                }
                // Without a photo, it counts only whose it is now.
                let owner = match here {
                    None => &HashSet::from([self.last[serial]]),
                    Some(_) => owner,
                };
                let at = owner.iter().find_map(|owner| self.names.get(owner));
                let is_known_owner = owner.iter().any(is_known);
                let wrong = match here {
                    None if is_known_owner && at.is_some() => "ALONE",
                    None => continue,
                    Some(here) if is_known(&here) => "WRONG",
                    Some(_) if is_known_owner => "WRONG-NEW",
                    // Neither was in the catalog.
                    Some(_) => {
                        strangers.insert(place);
                        continue;
                    }
                };
                let when = match self.between.contains(&serial) {
                    true => "-BETWEEN",
                    false => "",
                };
                return Err(format!(
                    "{wrong}{when} {file}: edit {serial} of photo {owner:?} ({at:?}) at photo {here:?}"
                ));
            }
        }
        let albums = ALBUMS.with_borrow(|albums| albums.clone().unwrap());
        for (entry, path) in self.entries.iter().zip(albums) {
            let name = self.names.get(entry);
            let name = name.filter(|_| is_known(entry) && self.mixed_up.is_empty());
            let Some(name) = name else {
                continue;
            };
            if Path::new(&path) != self.library.photo(*name) {
                return Err(format!("ALBUM entry of photo {entry} ({name}) is {path:?}"));
            }
        }
        self.settle(&strangers);
        Ok(())
    }
}

/// What went wrong, if anything did.
fn play(seed: u64, ops: &[Op]) -> Option<(usize, String, Vec<String>)> {
    let mut world = World::new(&mut Random(seed));
    for (at, op) in ops.iter().enumerate() {
        world.log.push(format!("{op:?}"));
        if let Err(e) = world.run(*op) {
            ALBUMS.set(None);
            return Some((at, e, world.log.clone()));
        }
    }
    ALBUMS.set(None);
    None
}

fn kind(message: &str) -> String {
    message.split(' ').next().unwrap().to_string()
}

/// The fewest steps that still go wrong in the same way.
fn shorten(seed: u64, mut ops: Vec<Op>, wrong: &str) -> Vec<Op> {
    let mut at = 0;
    while at < ops.len() {
        let mut fewer = ops.clone();
        fewer.remove(at);
        match play(seed, &fewer) {
            Some((end, e, _)) if kind(&e) == wrong => {
                fewer.truncate(end + 1);
                ops = fewer;
            }
            _ => at += 1,
        }
    }
    ops
}

type Wrong = BTreeMap<String, (usize, Vec<(u64, Vec<Op>)>)>;

fn play_many(seeds: impl Iterator<Item = u64>) -> Wrong {
    let mut wrong = Wrong::new();
    for seed in seeds {
        let seed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut random = Random(seed);
        for _ in 0..50 {
            random.next(2);
        }
        let length = 12 + random.next(20);
        let ops: Vec<Op> = (0..length).map(|_| random.op()).collect();
        if let Some((at, e, _)) = play(seed, &ops) {
            let found = wrong.entry(kind(&e)).or_default();
            found.0 += 1;
            if found.1.len() < 2 {
                let ops = shorten(seed, ops[..=at].to_vec(), &kind(&e));
                found.1.push((seed, ops));
            }
        }
    }
    wrong
}

#[test]
fn whatever_happens_edits_are_with_their_photos_or_counted() {
    const WORKERS: u64 = 6;
    /// About twenty seconds. After a change of the import, try some ten thousand.
    const RUNS: u64 = 1_500;
    let _guard = crate::catalog::index::rapidroom_tests::catalog_guard();
    let start = std::time::Instant::now();
    let workers: Vec<_> = (0..WORKERS)
        .map(|worker| {
            let seeds = (1..=RUNS).filter(move |seed| seed % WORKERS == worker);
            std::thread::spawn(move || play_many(seeds))
        })
        .collect();
    let mut all = Wrong::new();
    for worker in workers {
        for (kind, (count, examples)) in worker.join().unwrap() {
            let found = all.entry(kind).or_default();
            found.0 += count;
            found.1.extend(examples);
        }
    }
    let took = start.elapsed();
    // Renamed outside, edited here and renamed outside again, with no whole import in between: then
    // the last import does not know the name that the edit has.
    let is_limit = |kind: &String| kind.ends_with("-BETWEEN");
    let mut text = String::new();
    for (_, (_, examples)) in all.iter().filter(|(kind, _)| !is_limit(kind)) {
        for (seed, ops) in examples.iter().take(6) {
            let (_, e, log) = play(*seed, ops).unwrap();
            text += &format!("\n{seed} {e}: {}", log.join(" | "));
        }
    }
    let counts: Vec<_> = all
        .iter()
        .map(|(kind, found)| (kind.clone(), found.0))
        .collect();
    println!("{RUNS} runs, {took:?}: {counts:?}{text}\n{counts:?}");
    all.retain(|kind, _| !is_limit(kind));
    assert!(all.is_empty(), "{counts:?}");
}
