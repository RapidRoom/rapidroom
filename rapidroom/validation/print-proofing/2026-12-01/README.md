# Print phase 1 evidence, PR #547

Binaries: hosted Agent builds (`native-ui-test` feature) of the branch head `94781271` (run 46819267990) and its parent main `0f8acd21` (run 46819271634). Profiles: `compatibleWithAdobeRGB1998.icc` from OpenICC 1.3.1 (RGB, display class; sha256 `7b749ae5…`) and `ISOcoated_v2_bas.ICC` (FOGRA39, CMYK printer class; sha256 `7cdd1a64…`) from basICColor printing2009 1.2.0, both from the signed Fedora 44 packages.

## Export (headless CLI, A7C II trip photo A7C02269.ARW, 7008 × 4672)

- **Off is unchanged:** without `--icc-profile`, main and head write byte-identical files: TIFF 16-bit (sha256 `0204a444…`) and JPEG q92 (`255c20b4…`). Same result on a second photo (A7C06469.ARW).
- **On:** `--icc-profile compatibleWithAdobeRGB1998.icc --icc-intent relative` writes the profile's exact 580 bytes into both the TIFF and the JPEG.
- **Independent round trip:** ImageMagick converts the 16-bit TIFF from its embedded profile back to RapidRoom's sRGB profile (relative, BPC). Against the unconverted export: mean absolute error 0.10 % of full scale, RMS 0.25 %, peak 0.89 %. The raw values differ by 2.4 % mean, as they should for a different encoding.
- **CMYK refused:** `--icc-profile ISOcoated_v2_bas.ICC` exits with "Export needs an RGB output or display profile; CMYK export is not supported" and writes no file.

`export-icc-a7c2-torii.jpg` (downscaled): 1. the unchanged export; 2. the converted file's raw values, as an ICC-unaware viewer shows them; 3. the converted file shown through its embedded profile.

## Soft proof (native app, Weston headless GL, corpus file sony-a7c2-15mp-uncompressed.ARW)

`rapidroom/validation/native-ui/smoke.py --print-proof-profile ISOcoated_v2_bas.ICC --print-export-profile compatibleWithAdobeRGB1998.icc`:

- passed: default off, visible error for a missing profile, choosing a profile does not turn the proof on, the FOGRA39 proof visibly changes the preview, turning it off restores the exact preview pixels, no sidecar written, Undo still empty.
- `native-soft-proof-fogra39.jpg`: before (left), and the proof on (right; printer button active).
- Not reached: the harness's GUI-export part. Main's smoke harness has selector drift unrelated to this PR (the "editor opens" info-line title, the Undo tooltip, the Settings wait). The proof steps ran with a local copy where only the first two waits were loosened; that copy is not committed. The export encoder the GUI uses is the one checked by the CLI run above.

Not tested: a physical print, a calibrated monitor, Windows and macOS.
