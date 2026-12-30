# Upstream sync 7baf89213: render check

Full-size 16-bit TIFF exports, 2026-12-29, on Intel Arc (Mesa, Vulkan). Both programs are hosted `agent-build.yml` release builds.

| role                 | commit      | run         |
| -------------------- | ----------- | ----------- |
| before: the 2.9 base | `cdca79401` | 52660737071 |
| after: this sync     | `3687854ec` | 52659911859 |

Later commits on this branch change tests, the assistant's list of settings and the width of three buttons, not rendering.

Photos: the 20 CC0 raws of the regression corpus and six of our own (CC0, `RapidRoom/test-photos` v2).

## Lens correction, new edits

Upstream no longer enlarges the picture more than the corrected corners need. With automatic lens correction on a photo without older edits, 10 of 26 photos show more of the picture, and 16 are bit-identical. None of the 10 has an empty border.

| photo                             | more picture (area) |
| --------------------------------- | ------------------- |
| `fuji-xt4-26mp-lossless`          | 6.2 %               |
| `canon-r50-24mp-craw`             | 5.4 %               |
| `sony-a7c2-*` (5 files, one lens) | 3.3 %               |
| `japan-a7c2-lines-01`             | 2.8 %               |
| `fuji-xh2-40mp-compressed`        | 2.4 %               |
| `oregon-a7c2-text-01`             | 0.2 %               |

**Correction, 2026-12-30:** the A7C II rows do not happen in normal use. This recipe had no `cameraLensCorrectionVersion`, which the app always writes. With it, automatic correction uses the camera's own table for Sony raws, the new framing does not apply, and an A7C II raw is bit-identical to 2.8.0. The Canon R50 and Fujifilm X-T4 values were measured again with the app's own settings and hold (5.4 % and 6.2 %).

![Canon R50, before and after](lens-framing-canon-r50.jpg)

![Sony A7C II with the incomplete recipe, before and after](lens-framing-lines-01.jpg)

## Everything else

| case                                                                   | photos | result                                                                                       |
| ---------------------------------------------------------------------- | ------ | -------------------------------------------------------------------------------------------- |
| edit saved before this version, automatic lens correction on           | 20     | 20 bit-identical                                                                             |
| regression set `neutral` (no edits)                                    | 20     | 17 bit-identical; Canon R50, Fujifilm X-H2 and X-T4 change, lens correction is their default |
| regression set `busy-tone-color-detail`                                | 20     | 20 bit-identical                                                                             |
| regression set `busy-agx-lut-effects`                                  | 20     | 20 bit-identical                                                                             |
| manual distortion 30; lens correction with distortion -20 and rotation | 1      | bit-identical                                                                                |
| saved depth mask from an older edit, with and without `maskScale`      | 1      | bit-identical                                                                                |
| saved erase patch at full photo size                                   | 1      | bit-identical                                                                                |
| saved erase patch at 1/2 and 1/4 of the photo size                     | 1      | only the patch changes: its content moves by 0.5 to 1.5 pixels, upstream lines it up now     |

The depth mask and the patches of full and half size ran on software Vulkan (lavapipe), where the same build gives the same bits twice. A depth mask without a saved map is computed again by both versions; the new map is finer and not identical.

Not measured: the sharper zoomed-out view in the editor, new depth masks, presets with an amount below 100 %, Object mode.
