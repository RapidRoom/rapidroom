
use super::*;

#[test]
fn every_nind_quality_uses_a_context_halo_and_overlap() {
    let mut previous_halo = 0;
    for quality in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let params = select_tile_params(quality);
        assert_eq!(params.cs, 504);
        assert!(params.overlap > 0 && params.overlap < params.ucs);
        assert!(params.pad >= 12 && params.pad >= previous_halo);
        assert_eq!(params.ucs + 2 * params.pad, params.cs);
        previous_halo = params.pad;
    }
}
