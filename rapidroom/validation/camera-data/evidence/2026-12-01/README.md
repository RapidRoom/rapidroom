# Sony 11-knot (APS-C crop) camera distortion, PR #539

`sony-a7c2-15mp-auto-v1-before-after.jpg`: corpus file `sony-a7c2-15mp-compressed.ARW` (ILCE-7CM2 APS-C crop, FE 24-70mm F4 ZA OSS at 24 mm), exported with the headless CLI (`export … --format tiff --tiff-bit-depth 16`) in fresh XDG dirs, with adjustments `{"lensCorrectionMode":"auto","cameraLensCorrectionVersion":1,"lensDistortionEnabled":true,"lensTcaEnabled":true,"lensVignetteEnabled":true}`.

- before: agent-build binary of `3c1258d2` (run 46785040308)
- after: agent-build binary of `a6f455cd` (run 46784995213)
- local GPU, under the GPU lock, 2026-12-01

Control `sony-a7c2-33mp-compressed.ARW` (full frame, 16 knots), same settings: 2 of 33 million pixels differ, by at most 42/65535. Rerunning the before binary is bit-identical, so the difference comes from the change, not run-to-run noise: the shader now reads the knot span from a uniform instead of the literal 15.0. APS-C file: mean absolute difference 4.4 % of full scale, because the 11-knot correction is now applied.
