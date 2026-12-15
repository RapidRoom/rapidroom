# Lightroom exposure units for raw sidecars (#159)

Raw Lightroom sidecars now import global Exposure as EV / 1.25, because RapidRoom's exposure slider moves 1.25 EV per unit.

**Set.** The October Lightroom calibration set: 3 raws (a private Sony A7R V night street, plus the CC0 raw.pixls.us `sony-a7c2-33mp-compressed` and `sony-a7cr-61mp-compressed` from `rapidroom/regression/corpus.json`). Each has Lightroom one-slider XMPs at Exposure −2, −1, +1, +2 and Lightroom's sRGB JPEG exports.

**Procedure.** Each XMP went through RapidRoom's own importer and was rendered with the headless CLI on main `6b226340`: before = 1:1, after = this PR.

**Metric.** October's `lightroom/fit_calibration.py`: each engine's CIELAB change from its own base render compared with Lightroom's change. error = ‖T − D‖ / ‖T‖; gain = T·D / T·T, where 1 is Lightroom's strength.

**Aggregation.** "Pooled" is the figure `fit_calibration.py` reports (`Cost.mean`): sqrt(Σ‖T − D‖² / Σ‖T‖²) over the 12 photo/value pairs, so pairs where Lightroom changes the photo more weigh more. "Row mean" is the plain mean of the 12 per-pair errors. The curve columns are the same metric on the fitted tone curve instead of pixels.

|                   | Pixel error, pooled | Pixel error, row mean | Curve error, pooled | Curve error, row mean | Gain range  |
| ----------------- | ------------------: | --------------------: | ------------------: | --------------------: | ----------- |
| Before (EV 1:1)   |               0.338 |                 0.361 |               0.311 |                 0.315 | 1.10 – 1.33 |
| After (EV / 1.25) |               0.245 |                 0.253 |               0.197 |                 0.187 | 0.94 – 1.11 |

Every one of the 12 photo/value pairs improves. `scores.json` has each pair's error, gain and the size of Lightroom's change (`lightroom_change` = ‖T‖), so both aggregations can be recomputed from it; its `summary` holds the values above. A free sweep put the best scale at 0.80 on every photo.

`exposure-before-after.jpg` shows the CC0 photos only. Columns: Lightroom | before | after.
