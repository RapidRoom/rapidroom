//! The capture date of a photo that is not downloaded yet, from what Immich knows.

use chrono::{DateTime, FixedOffset, Timelike};
use std::collections::HashMap;

fn parse(time: Option<&str>) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(time?).ok()
}

/// The date in the EXIF form the date sort reads from a downloaded file, so that the photo
/// does not move after the download. `local` is Immich's `localDateTime` (the camera's
/// clock), `instant` its `fileCreatedAt` (the moment); their difference is the time zone.
pub fn exif(local: Option<&str>, instant: Option<&str>) -> Option<HashMap<String, String>> {
    let instant = parse(instant);
    let clock = parse(local).or(instant)?.naive_local();
    let mut exif = HashMap::from([(
        "DateTimeOriginal".to_string(),
        clock.format("%Y-%m-%d %H:%M:%S").to_string(),
    )]);
    let millis = clock.nanosecond() / 1_000_000;
    if millis > 0 {
        exif.insert("SubSecTimeOriginal".to_string(), format!("{millis:03}"));
    }
    // The two can differ by a part of a second more (#1416).
    let zone = instant.map_or(0, |t| {
        let seconds = (clock - t.naive_utc()).as_seconds_f64();
        (seconds / 60.0).round() as i64
    });
    // No zone at all sorts like UTC, and does not claim one the file may not have.
    if zone != 0 && zone.abs() <= 14 * 60 {
        let sign = if zone < 0 { '-' } else { '+' };
        let (hours, minutes) = (zone.abs() / 60, zone.abs() % 60);
        exif.insert(
            "OffsetTimeOriginal".to_string(),
            format!("{sign}{hours:02}:{minutes:02}"),
        );
    }
    Some(exif)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(local: Option<&str>, instant: Option<&str>) -> Vec<(String, String)> {
        let mut found: Vec<_> = exif(local, instant)
            .unwrap_or_default()
            .into_iter()
            .collect();
        found.sort();
        found
    }

    fn tags(tags: &[(&str, &str)]) -> Vec<(String, String)> {
        tags.iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn gives_the_camera_clock_and_the_zone_of_an_immich_asset() {
        assert_eq!(
            read(
                Some("2024-05-01T14:30:05.250Z"),
                Some("2024-05-01T12:30:05.250Z")
            ),
            tags(&[
                ("DateTimeOriginal", "2024-05-01 14:30:05"),
                ("OffsetTimeOriginal", "+02:00"),
                ("SubSecTimeOriginal", "250"),
            ])
        );
        assert_eq!(
            read(
                Some("2023-12-31T22:00:00.000Z"),
                Some("2024-01-01T01:30:00.000Z")
            ),
            tags(&[
                ("DateTimeOriginal", "2023-12-31 22:00:00"),
                ("OffsetTimeOriginal", "-03:30"),
            ])
        );
    }

    // #1416: -01:59 came out of this.
    #[test]
    fn a_part_of_a_second_does_not_change_the_zone() {
        for (local, zone) in [
            ("2024-05-01T10:30:05.250Z", Some("-02:00")),
            ("2024-05-01T14:30:04.750Z", Some("+02:00")),
            ("2024-05-01T12:30:04.750Z", None),
        ] {
            let exif = exif(Some(local), Some("2024-05-01T12:30:05.000Z")).unwrap();
            let found = exif.get("OffsetTimeOriginal").map(String::as_str);
            assert_eq!(found, zone, "{local}");
        }
    }

    #[test]
    fn claims_no_zone_without_one_and_no_date_without_one() {
        let plain = tags(&[("DateTimeOriginal", "2024-05-01 14:30:05")]);
        let time = Some("2024-05-01T14:30:05.000Z");
        assert_eq!(read(time, time), plain);
        assert_eq!(read(None, time), plain);
        assert_eq!(read(time, None), plain);
        assert_eq!(exif(None, Some("not a date")), None);
    }
}
