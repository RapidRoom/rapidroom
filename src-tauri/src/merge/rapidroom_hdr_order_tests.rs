use super::*;
use crate::merge::frame_order_tests::{assert_same_in_any_order, photos};
use crate::merge::white_balance::tests::merged_dng;
use crate::{
    app::{memory_budget::MemoryBudget, settings::AppSettings},
    decode::white_balance::WhiteBalance,
};

const SIZE: (usize, usize) = (96, 64);

fn session(paths: &[String], merge: Merge, (width, height): (usize, usize)) -> HdrSession {
    let frames: Vec<Frame> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| Frame {
            path: path.clone(),
            exposure: 1.3f64.powi(index as i32),
            iso: 100.0,
            transform: Matrix3::identity(),
            flow: None,
            preview: Raster::new(width, height, 3),
            valid: vec![1.0; width * height],
        })
        .collect();
    HdrSession {
        retune: Retune::new(&frames, Vec::new()),
        frames,
        reference: 2,
        merge,
        rendition: Rendition::Display,
        look: None,
        matched: false,
        width,
        height,
        unaligned: 0,
        name_source: String::new(),
        merged_preview: Raster::new(width, height, 3),
    }
}

#[test]
fn an_hdr_merge_is_the_same_whichever_photo_is_ready_first() {
    let dir = tempfile::tempdir().unwrap();
    let paths = photos(dir.path());
    let masks: Vec<Option<Raster>> = vec![None; paths.len()];
    let radiance = session(
        &paths,
        Merge::Radiance {
            clip: 1.0,
            masks: masks.clone(),
            selections: masks.clone(),
        },
        SIZE,
    );
    assert_same_in_any_order(|context| {
        radiance
            .render_radiance(1.0, &masks, &context.loader(false), context)
            .unwrap()
    });
    let fusion = session(&paths, Merge::Fusion, SIZE);
    assert_same_in_any_order(|context| {
        fusion
            .render_fusion(&context.loader(false), context)
            .unwrap()
    });
}

#[test]
fn an_hdr_merge_hands_on_the_light_of_its_sources() {
    let dir = tempfile::tempdir().unwrap();
    let light = WhiteBalance {
        temperature: 3200.0,
        tint: 12.0,
    };
    let paths = [0, 1, 2].map(|index| {
        let path = dir.path().join(format!("{index}.dng"));
        std::fs::write(&path, merged_dng("SONY", Some(light))).unwrap();
        path.to_string_lossy().into_owned()
    });
    let context = MergeContext {
        app_handle: None,
        settings: &AppSettings::default(),
        memory_budget: &MemoryBudget::new(1 << 40),
        progress: &|_| {},
        cancelled: &|| false,
    };
    let mut merge = session(&paths, Merge::Fusion, (300, 200));
    let output = merge.render(&serde_json::json!({}), &context).unwrap();
    let found = output.white_balance.unwrap();
    assert!((found.temperature / light.temperature - 1.0).abs() < 1e-3);
    assert!((found.tint - light.tint).abs() < 0.1, "{found:?}");
}
