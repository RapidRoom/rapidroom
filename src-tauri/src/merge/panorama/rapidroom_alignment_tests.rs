use super::*;

#[test]
fn empty_observations_do_not_panic_during_pair_pruning() {
    let mut cameras = vec![Camera {
        rotation: nalgebra::Matrix3::identity(),
        focal: 1000.0,
        width: 1000.0,
        height: 1000.0,
    }];
    let mut lens = Lens::default();
    let mut observations = Vec::new();
    optimize(
        &mut cameras,
        &mut lens,
        &mut observations,
        0,
        &BundleOptions {
            shared_focal: true,
            estimate_distortion: false,
            huber_threshold: 1.0,
        },
        1.0,
    );
    assert!(observations.is_empty());
}
