use super::*;
use chrono::TimeZone;
use image::{Luma, imageops::blur};

/// Photos taken at these seconds, of one scene or another one.
fn analyses(shots: &[(&str, i64, bool)]) -> Vec<Analysis> {
    let hasher = HasherConfig::new()
        .hash_alg(HashAlg::DoubleGradient)
        .hash_size(16, 16)
        .to_hasher();
    shots
        .iter()
        .map(|&(path, second, is_other_scene)| {
            let scene = GrayImage::from_fn(64, 64, |x, y| {
                let (x, y) = if is_other_scene { (y * y, x) } else { (x, y) };
                Luma([((x * 37 + y * 91) % 255) as u8])
            });
            let (source, _) = parse_virtual_path(path);
            Analysis {
                hash: hasher.hash_image(&blur(&scene, 1.0)),
                shot: make_group_key(&source),
                captured: Utc.timestamp_opt(1_800_000_000 + second, 0).single(),
                result: ImageAnalysisResult {
                    path: path.to_string(),
                    quality_score: 0.5,
                    sharpness: 50.0,
                    exposure: 1.0,
                    eyes_closed: false,
                    focus: 1000.0,
                },
            }
        })
        .collect()
}

fn groups(shots: &[(&str, i64, bool)]) -> Vec<Vec<String>> {
    let analyses = analyses(shots);
    similar_groups(&analyses, Sensitivity::Medium.similarity_distance())
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|&i| analyses[i].result.path.clone())
                .collect()
        })
        .collect()
}

#[test]
fn a_virtual_copy_does_not_split_its_burst() {
    let burst = [
        ("/p/1.ARW", 0, false),
        ("/p/2.ARW", 1, false),
        ("/p/2.ARW?vc=abc", 1, false),
        ("/p/3.ARW", 2, false),
    ];
    assert_eq!(groups(&burst), [burst.map(|(path, ..)| path.to_string())]);
}

#[test]
fn files_of_one_shot_are_no_similar_photos() {
    assert!(groups(&[("/p/1.ARW", 0, false), ("/p/1.ARW?vc=abc", 0, false)]).is_empty());
    assert!(groups(&[("/p/1.ARW", 0, false), ("/p/1.JPG", 0, false)]).is_empty());
    // Another folder: another photo, also under the same name.
    assert_eq!(
        groups(&[("/p/1.JPG", 0, false), ("/q/1.JPG", 0, false)]).len(),
        1
    );
}

#[test]
fn another_scene_ends_the_group() {
    assert_eq!(
        groups(&[
            ("/p/1.ARW", 0, false),
            ("/p/2.ARW", 1, false),
            ("/p/3.ARW", 2, true),
            ("/p/3.ARW?vc=abc", 2, true),
        ]),
        [["/p/1.ARW", "/p/2.ARW"]]
    );
}
