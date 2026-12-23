# Upstream sync 7a8b5d0d: render evidence

Local full60 on Intel Arc (LNL, Mesa 26.2.7, Vulkan) under the GPU lock, 2026-12-05. Every raw is a CC0 file from raw.pixls.us (`rapidroom/regression/corpus.json`).

Binaries are hosted `agent-build.yml` release builds:

| role                   | commit                         | run         |
| ---------------------- | ------------------------------ | ----------- |
| before: RapidRoom main | `a8156b4d3`                    | 47599052580 |
| after: this sync       | `e64a2613c`                    | 47599685643 |
| upstream before        | `CyberTimon/RapidRAW@38903c11` | 47603579494 |
| upstream after         | `CyberTimon/RapidRAW@7a8b5d0d` | 47603575525 |

## Results (main → sync)

- 0/60 byte-identical.
- **neutral** (no NR): 19/20 differ only at rounding level, with a max of 34–172 16-bit codes, dE00 mean 0.000 and an unchanged shadow colour. `canon-r50-24mp-craw`, a dark high-ISO frame, changes visibly, with dE00 mean 2.45. Its lifted magenta shadow haze is gone: shadows are darker and the foliage is green again. This is upstream's black-level fix (`798e846a`).
- **busy-agx-lut-effects** (luma NR 10): dE00 mean 0.02–0.07 (R50 2.18).
- **busy-tone-color-detail** (luma NR 30, colour NR 40): dE00 mean 0.30–1.40 (R50 4.35). The new NR keeps grass and foliage texture where the old one smeared it into flat patches.

## Attribution

- The upstream-only change (38903c11 → 7a8b5d0d) gives the same per-case deltas as main → sync. For example, R50 busy-agx shows max 19233 and mean 982.3 in both, and a7c2-33mp busy-tone shows max 37527 and mean 871.7 in both.
- The sync renders of both busy sets are **byte-identical to upstream 7a8b5d0d** in 38 of 40 cases. The other two are `sony-a7cr-18mp-lossless-s`, which RapidRoom already rendered differently from upstream before this sync (upstream 38903c11 vs main a8156b4d: busy-agx dE00 mean 8.72, busy-tone 16.53), and the gap is the same after it (8.72, 16.87). Its main → sync change follows upstream's own 38903c11 → 7a8b5d0d change (busy-tone dE00 mean 1.40 vs 1.22). The neutral set already differed from upstream because RapidRoom's defaults differ. Upstream's own neutral R50 change goes the same way (dE00 mean 2.78).
- Nothing in the diff comes from RapidRoom's conflict resolution.

## Crops

The images are 384 px windows shown at 2× (nearest neighbour), with main on the left and the sync on the right.

- `neutral__canon-r50-24mp-craw__shadows.jpg`: magenta shadow tint removed.
- `busy-tone-color-detail__canon-r50-24mp-craw__shadows.jpg`: high-ISO shadows with NR. The old blotchy, gridded chroma noise becomes smooth.
- `busy-tone-color-detail__sony-a7c2-33mp-compressed__detail.jpg`: grass detail kept. A thin fence post at the top turns orange where main showed it tan, and upstream renders the same.
- `busy-agx-lut-effects__panasonic-s5m2-24mp__detail.jpg`: light luma NR, a subtle change.

All 120 crops (most-changed and darkest window for each case) and `stats.json` are on the maintainer's scratch SSD: `rapidroom-scratch/rendering-review/sync-1205-crops/`.
