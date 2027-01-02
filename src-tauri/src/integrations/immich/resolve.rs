use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::client::{Asset, ImmichClient, Stack};
use super::rapidroom_capture_date;
use super::registry::{self, AssetDetails, RemoteImage};

#[derive(Debug, Clone)]
pub struct Resolved {
    pub path: PathBuf,
    pub image: RemoteImage,
    pub file_modified_at: Option<String>,
    pub capture_exif: Option<HashMap<String, String>>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Filter {
    pub album_id: Option<String>,
    pub not_in_album: bool,
    pub taken_from: Option<String>,
    pub taken_until: Option<String>,
    pub asset_id: Option<String>,
}

impl Filter {
    fn to_query(&self) -> Value {
        let mut query = json!({});
        if let Some(album) = &self.album_id {
            query["albumIds"] = json!([album]);
        }
        if self.not_in_album {
            query["isNotInAlbum"] = json!(true);
        }
        // Immich compares these with the UTC time, which is up to 14 hours behind the photo's own
        // clock and up to 12 ahead of it. `shows_day_of` then goes by that clock (#1305).
        if let Some(from) = day_start(self.taken_from.as_deref(), -14) {
            query["takenAfter"] = json!(from);
        }
        if let Some(until) = day_start(self.taken_until.as_deref(), 24 + 12) {
            query["takenBefore"] = json!(until);
        }
        query
    }

    fn shows_day_of(&self, asset: &Asset) -> bool {
        let taken = asset.local_date_time.as_ref();
        let Some(day) = taken
            .or(asset.file_created_at.as_ref())
            .and_then(|t| t.get(..10))
        else {
            return true;
        };
        let (from, until) = (self.taken_from.as_deref(), self.taken_until.as_deref());
        from.is_none_or(|from| day >= from.trim()) && until.is_none_or(|until| day <= until.trim())
    }
}

fn day_start(day: Option<&str>, hours: i64) -> Option<String> {
    let date = chrono::NaiveDate::parse_from_str(day?.trim(), "%Y-%m-%d").ok()?;
    let time = date
        .and_hms_opt(0, 0, 0)?
        .checked_add_signed(chrono::Duration::hours(hours))?;
    Some(time.format("%Y-%m-%dT%H:%M:%S.000Z").to_string())
}

fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        "image".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn cache_path(asset: &Asset, cache_dir: &Path) -> PathBuf {
    cache_dir
        .join(&asset.id)
        .join(safe_file_name(&asset.original_file_name))
}

struct StackIndex {
    stacks: Vec<Stack>,
    by_asset: HashMap<String, usize>,
}

impl StackIndex {
    fn new(stacks: Vec<Stack>) -> Self {
        let by_asset = stacks
            .iter()
            .enumerate()
            .flat_map(|(i, s)| s.assets.iter().map(move |a| (a.id.clone(), i)))
            .collect();
        Self { stacks, by_asset }
    }

    fn primary_of(&self, asset: &Asset) -> Option<&str> {
        let stack = &self.stacks[*self.by_asset.get(&asset.id)?];
        (stack.primary_asset_id != asset.id).then_some(stack.primary_asset_id.as_str())
    }

    fn companions<'a>(&'a self, asset: &'a Asset) -> impl Iterator<Item = &'a Asset> {
        self.by_asset
            .get(&asset.id)
            .map(|&i| self.stacks[i].assets.as_slice())
            .unwrap_or_default()
            .iter()
            .filter(move |a| a.id != asset.id && !a.is_trashed)
    }

    fn source<'a>(&'a self, listed: &'a Asset, cache_dir: &Path) -> &'a Asset {
        if is_raw(listed) {
            return listed;
        }
        if let Some(raw) = self
            .companions(listed)
            .filter(|a| is_raw(a))
            .max_by_key(|raw| cache_path(raw, cache_dir).exists())
        {
            return raw;
        }
        let taken = instant(&listed.file_created_at);
        let uploaded = instant(&listed.created_at);
        self.companions(listed)
            .filter(|a| {
                taken.is_some()
                    && instant(&a.file_created_at) == taken
                    && instant(&a.created_at) < uploaded
            })
            .min_by_key(|a| instant(&a.created_at))
            .unwrap_or(listed)
    }
}

fn instant(time: &Option<String>) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(time.as_deref()?).ok()
}

fn is_listed(asset: &Asset) -> bool {
    match asset.kind.as_str() {
        "IMAGE" => true,
        "VIDEO" => asset.visibility.as_deref() != Some("hidden"),
        _ => false,
    }
}

fn is_raw(asset: &Asset) -> bool {
    crate::decode::formats::is_raw_file(&asset.original_file_name)
}

pub async fn listing(
    client: &ImmichClient,
    filter: &Filter,
    cache_dir: &Path,
) -> Result<Vec<Resolved>, String> {
    let mut query = filter.to_query();
    query["order"] = json!("desc");
    let found = match &filter.asset_id {
        Some(id) => vec![client.asset(id).await?],
        None => client.search(query).await?,
    };
    let assets: Vec<Asset> = found
        .into_iter()
        .filter(|asset| is_listed(asset) && !asset.is_trashed)
        .filter(|asset| filter.shows_day_of(asset))
        .collect();
    let stacks = StackIndex::new(client.stacks().await?);
    let named: Vec<&Asset> = stacks.stacks.iter().flat_map(|s| &s.assets).collect();
    let named = [assets.iter().collect(), named].concat();
    super::rapidroom_addresses::take_over(client, cache_dir, &named).await;
    let assets = if filter.not_in_album {
        without_sorted_stacks(assets, &stacks)
    } else {
        assets
    };

    let listed_ids: HashSet<&str> = assets.iter().map(|a| a.id.as_str()).collect();
    let mut seen = HashSet::new();
    let videos_supported = std::cell::LazyCell::new(|| crate::video::libav::get().is_some());
    let mut resolved = Vec::with_capacity(assets.len());
    for listed in &assets {
        if stacks
            .primary_of(listed)
            .is_some_and(|primary| listed_ids.contains(primary))
        {
            continue;
        }
        let source = stacks.source(listed, cache_dir);
        let path = cache_path(source, cache_dir);
        if !crate::decode::formats::is_supported_media_file(&path, || *videos_supported)
            || !seen.insert(path.clone())
        {
            continue;
        }
        registry::set_details(&source.id, AssetDetails::from(source.clone()));
        registry::set_picture(&listed.id, listed.thumbhash.as_deref());
        registry::set_stacked(&listed.id, stacks.companions(listed).next().is_some());
        resolved.push(Resolved {
            path,
            file_modified_at: source.file_modified_at.clone(),
            capture_exif: rapidroom_capture_date::exif(
                source.local_date_time.as_deref(),
                source.file_created_at.as_deref(),
            ),
            image: RemoteImage {
                asset_id: source.id.clone(),
                listed_asset_id: listed.id.clone(),
                album_id: filter.album_id.clone(),
            },
        });
    }
    Ok(resolved)
}

/// When the search for photos in no album leaves this one out, it is in an album. Not so for the
/// video of a Live Photo, which is never found, nor for an archived photo (#1416).
fn is_searched(asset: &Asset) -> bool {
    matches!(asset.visibility.as_deref(), None | Some("timeline"))
}

fn without_sorted_stacks(assets: Vec<Asset>, stacks: &StackIndex) -> Vec<Asset> {
    let unsorted: HashSet<&str> = assets.iter().map(|a| a.id.as_str()).collect();
    let sorted: HashSet<String> = assets
        .iter()
        .filter(|a| {
            stacks
                .companions(a)
                .any(|c| is_searched(c) && !unsorted.contains(c.id.as_str()))
        })
        .map(|a| a.id.clone())
        .collect();
    assets
        .into_iter()
        .filter(|a| !sorted.contains(&a.id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // #1305: 18:00 on 31 January in Hawaii is 1 February in UTC.
    #[test]
    fn a_month_lists_the_photos_of_its_own_days() {
        let month = |from: &str, until: &str| Filter {
            taken_from: Some(from.into()),
            taken_until: Some(until.into()),
            ..Default::default()
        };
        let (january, february) = (
            month("2026-01-01", "2026-01-31"),
            month("2026-02-01", "2026-02-28"),
        );
        let evening: Asset = serde_json::from_value(json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "type": "IMAGE",
            "originalFileName": "a.ARW",
            "fileCreatedAt": "2026-02-01T04:00:00.000Z",
            "localDateTime": "2026-01-31T18:00:00.000Z",
        }))
        .unwrap();
        let query = january.to_query();
        assert_eq!(query["takenAfter"], "2025-12-31T10:00:00.000Z");
        assert_eq!(query["takenBefore"], "2026-02-01T12:00:00.000Z");
        assert!(january.shows_day_of(&evening));
        assert!(!february.shows_day_of(&evening));
        assert!(Filter::default().shows_day_of(&evening));
    }
}
