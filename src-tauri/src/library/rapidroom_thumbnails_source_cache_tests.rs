
use super::*;
use std::collections::HashMap;

fn source(side: u32) -> Arc<ThumbnailSource> {
    Arc::new(ThumbnailSource {
        hash: 1,
        image: Arc::new(DynamicImage::new_rgb8(side, side)),
        original_dims: (side, side),
        full_max_dim: side,
        processing_dim: side,
        raw_scale_factor: 1.0,
    })
}

#[test]
fn an_entry_larger_than_the_byte_bound_is_not_kept() {
    let mut cache = HashMap::new();
    remember_thumbnail_source(&mut cache, "small", &source(4), 8, 1000);
    // 20 x 20 x 3 bytes is above the bound on its own.
    let big = source(20);
    remember_thumbnail_source(&mut cache, "big", &big, 8, 1000);
    assert!(!cache.contains_key("big"));
    assert!(cache.len() <= 1);
}

#[test]
fn the_entry_bound_still_holds() {
    let mut cache = HashMap::new();
    for index in 0..9 {
        remember_thumbnail_source(&mut cache, &format!("p{index}"), &source(2), 8, 1 << 20);
    }
    assert_eq!(cache.len(), 8);
    assert!(cache.contains_key("p8"));
}
