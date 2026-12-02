# Lightroom exposure units for raw sidecars (#159)

Raw Lightroom sidecars now import global Exposure as EV / 1.25, because RapidRoom's exposure slider moves 1.25 EV per unit.

**Set.** The October Lightroom calibration set: 3 raws (a private Sony A7R V night street, plus the CC0 raw.pixls.us `sony-a7c2-33mp-compressed` and `sony-a7cr-61mp-compressed` from `rapidroom/regression/corpus.json`). Each has Lightroom one-slider XMPs at Exposure −2, −1, +1, +2 and Lightroom's sRGB JPEG exports.

**Procedure.** Each XMP went through RapidRoom's own importer and was rendered with the headless CLI on main `6b226340`: before = 1:1, after = this PR.

**Metric.** October's `lightroom/fit_calibration.py`: each engine's CIELAB change from its own base render compared with Lightroom's change. error = ‖T − D‖ / ‖T‖; gain = T·D / T·T, where 1 is Lightroom's strength.

| | Pooled error | Curve error | Gain range |
|---|---:|---:|---|
| Before (EV 1:1) | 0.338 | 0.311 | 1.10 – 1.33 |
| After (EV / 1.25) | 0.245 | 0.197 | 0.94 – 1.11 |

Every one of the 12 photo/value pairs improves. Per row: `scores.json`. A free sweep put the best scale at 0.80 on every photo.

`exposure-before-after.jpg` shows the CC0 photos only. Columns: Lightroom | before | after.
