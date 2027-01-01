use super::*;
use crate::merge::frame_order_tests::{assert_same_in_any_order, photos};

fn session(paths: &[String], merge: Merge) -> HdrSession {
    let (width, height) = (96, 64);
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
    );
    assert_same_in_any_order(|context| {
        radiance
            .render_radiance(1.0, &masks, &context.loader(false), context)
            .unwrap()
    });
    let fusion = session(&paths, Merge::Fusion);
    assert_same_in_any_order(|context| {
        fusion
            .render_fusion(&context.loader(false), context)
            .unwrap()
    });
}
