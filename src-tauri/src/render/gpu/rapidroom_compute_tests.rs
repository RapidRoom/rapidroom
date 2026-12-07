
use super::*;

#[test]
fn compute_pool_retains_large_slots_across_recent_encodes_and_drops_stale_ones() {
    let preview_4k_f16 = 3840u64 * 2160 * 8; // ~63 MiB (under threshold)
    let preview_4k_f32 = 3840u64 * 2160 * 16; // ~127 MiB (4K Rgba32Float scratch)
    let export_33mp_f16 = 7008u64 * 4672 * 8; // ~250 MiB

    // Normal slots stay pooled for POOL_KEEP_ENCODES (8) encodes.
    assert!(should_retain_pool_slot(preview_4k_f16, 10, 10));
    assert!(should_retain_pool_slot(preview_4k_f16, 10, 17));
    assert!(!should_retain_pool_slot(preview_4k_f16, 10, 18));

    // 4K Rgba32Float scratch slots stay pooled across active slider drags (last 1-2 encodes)
    // and are dropped once unused for 2 encodes.
    assert!(
        should_retain_pool_slot(preview_4k_f32, 10, 10),
        "4K Rgba32Float slot must stay pooled right after use for slider-drag reuse"
    );
    assert!(
        should_retain_pool_slot(preview_4k_f32, 10, 11),
        "4K Rgba32Float slot must survive one intervening encode"
    );
    assert!(
        !should_retain_pool_slot(preview_4k_f32, 10, 12),
        "stale 4K Rgba32Float slot must be dropped after 2 encodes without use"
    );

    // Full-resolution export slots follow the same short recency window instead of lingering for 8 encodes.
    assert!(should_retain_pool_slot(export_33mp_f16, 10, 10));
    assert!(should_retain_pool_slot(export_33mp_f16, 10, 11));
    assert!(!should_retain_pool_slot(export_33mp_f16, 10, 12));
}
