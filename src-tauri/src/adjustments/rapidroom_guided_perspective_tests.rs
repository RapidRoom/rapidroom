use super::*;

const WIDTH: f64 = 1500.0;
const HEIGHT: f64 = 1000.0;
const FOCAL: f64 = 1200.0;

/// Where a camera sees a point of a wall 10 m away. Pitch above 0 looks up.
fn seen(x: f64, y: f64, [yaw, pitch, roll]: [f64; 3]) -> GuidePoint {
    let turn = |a: f64, b: f64, degrees: f64| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        (cos * a - sin * b, sin * a + cos * b)
    };
    let (x, z) = turn(x, 10.0, yaw);
    let (z, y) = turn(z, y, pitch);
    let (x, y) = turn(x, y, roll);
    GuidePoint {
        x: FOCAL * x / z / WIDTH + 0.5,
        y: FOCAL * y / z / HEIGHT + 0.5,
    }
}

fn degrees_off(h: &[[f64; 3]; 3], line: &GuideLine) -> f64 {
    let (p1, p2) = line_centered(line, WIDTH, HEIGHT);
    let (x1, y1) = project_h(h, p1.0, p1.1).unwrap();
    let (x2, y2) = project_h(h, p2.0, p2.1).unwrap();
    match line.orientation {
        GuideOrientation::Vertical => (x2 - x1) / (y2 - y1),
        GuideOrientation::Horizontal => (y2 - y1) / (x2 - x1),
    }
    .atan()
    .to_degrees()
}

#[test]
fn guides_are_straight_however_the_camera_was_held() {
    use GuideOrientation::{Horizontal, Vertical};
    let edges = [
        (Vertical, (-3.0, -2.0), (-3.0, 2.0)),
        (Vertical, (3.0, -2.0), (3.0, 2.0)),
        (Horizontal, (-3.0, -2.0), (3.0, -2.0)),
        (Horizontal, (-3.0, 2.0), (3.0, 2.0)),
    ];
    for camera in (0..27).map(|i| [i / 9, i / 3 % 3, i % 3]) {
        let camera = [
            f64::from(camera[0] - 1) * 15.0,
            f64::from(camera[1] - 1) * 12.0,
            f64::from(camera[2] - 1) * 4.0,
        ];
        let lines = edges.map(|(orientation, a, b)| GuideLine {
            id: String::new(),
            orientation,
            p1: seen(a.0, a.1, camera),
            p2: seen(b.0, b.1, camera),
        });
        for guides in [
            &lines[..2],
            &lines[2..],
            &lines[1..3],
            &lines[..3],
            &lines[1..],
            &lines[..],
        ] {
            let result = compute_guided_homography(guides, WIDTH, HEIGHT).unwrap();
            for line in guides {
                let off = degrees_off(&result.forward_h, line);
                assert!(off.abs() < 0.01, "{camera:?} {guides:?}: {off} degrees off");
            }
        }
    }
}
