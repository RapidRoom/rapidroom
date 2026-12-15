# RX100 VII (11-knot Sony table), main vs this PR

One private RX100 VII frame (DSC-RX100M7, 9 mm = 24 mm equivalent, f/4.5, 5472x3648); the photograph is not published because it shows people. `rx100m7-radial.png` plots where the same features land, from SIFT matches (about 3.5-4k) between renders and the camera's embedded 1616 px JPEG preview.

- main: hosted Agent build `a66b6c1e` (render code identical to main `a56db1dc`); this PR: run 47205588739 at `49682a68`. Headless CLI export, 16-bit TIFF, Auto lens (`lensCorrectionMode:"auto"`, `cameraLensCorrectionVersion:1`) with vignetting and CA switched off, so only distortion differs; local GPU under the GPU lock.
- Radius is a fraction of the half diagonal. "Camera radius / RapidRoom radius" is the residual against the camera's own JPEG.

| radius band | main vs camera | this PR vs camera |
| ----------- | -------------: | ----------------: |
| 0.00-0.20   |          0.935 |             0.998 |
| 0.20-0.40   |          0.934 |             1.002 |
| 0.40-0.60   |          0.932 |             1.006 |
| 0.60-0.75   |          0.928 |             1.008 |
| 0.75-0.90   |          0.927 |             1.008 |

On main the Sony table is rejected (11 knots, not 16), so Auto uses Lensfun's fixed-lens entry: the shape matches the camera, but the photo is framed about 7 % tighter. With this PR the table is used and the photo is within 0.8 % of the camera's scale (at most 0.7 % of the half diagonal, about 23 px at 5472 px wide).

This PR therefore also changes 11-knot **compacts** (RX100 VII, ZV-1), not only APS-C crop files. Vignetting and CA are not affected by this PR.
