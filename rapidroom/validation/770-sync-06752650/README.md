# Upstream sync 06752650 (stacked on #780): render evidence

Local full60 on Intel Arc (LNL, Mesa, Vulkan) under the GPU lock, 2026-12-06. Every raw is a CC0 file from raw.pixls.us (`rapidroom/regression/corpus.json`).

Binaries are hosted `agent-build.yml` release builds:

| role              | commit                         | run         |
| ----------------- | ------------------------------ | ----------- |
| before: #780 head | `d66363427`                    | 47709641626 |
| after: this sync  | `7de77fcca`                    | 47709751548 |
| upstream before   | `CyberTimon/RapidRAW@7a8b5d0d` | 47603575525 |
| upstream after    | `CyberTimon/RapidRAW@06752650` | 47709645325 |

The later commits on this branch (MCP schema, assistant projection, adjustment schema, review fixes) do not change any of these 60 renders. None of the edits uses AI patches, fills, masks or AI denoise: the neutral set has no edit and both busy sets have no patches or masks.

## Results (#780 → sync)

- 0/60 byte-identical. Every change is invisible: dE00 mean at most 0.0013 and p99 at most 0.011 in every case.
- **neutral**: max 31–49 of 65535 codes, dE00 0.0000.
- **busy-agx-lut-effects**: max 56–210 codes, dE00 mean 0.0002–0.0008.
- **busy-tone-color-detail**: max 150–2151 codes, dE00 mean 0.0003–0.0013. The largest differences sit in isolated spots a few pixels wide (in the worst cases, under 0.04 % of pixels change by more than 64 codes), consistent with upstream moving hot-pixel removal to the GPU (`44bebcf7`).

## Attribution

- Upstream's own 7a8b5d0d → 06752650 change gives identical per-case max and mean deltas in 40 of 60 cases and the same ranges in the rest.
- This sync's busy renders are byte-identical to upstream 06752650 in 38 of 40 cases. The two others are `sony-a7cr-18mp-lossless-s`, which already differed from upstream before (see `770-sync/README.md`). The neutral set differs from upstream because RapidRoom's defaults differ, as before.
- Upstream 7a8b5d0d rendered today is byte-identical (60/60) to the renders from 2026-12-05, so the environment did not drift between the two days.
- The RapidRoom-vs-upstream gap is unchanged: #780 vs upstream 7a8b5d0d and this sync vs upstream 06752650 give the same per-case numbers (neutral 18/20 differ, dE00 mean 4.62–14.28, because each app applies its own defaults; busy sets differ only in `sony-a7cr-18mp-lossless-s`).
- Nothing in the diff comes from RapidRoom's conflict resolution.

## Crops

Each crop is a 192 px window around the largest difference, shown at 2× (nearest neighbour): #780 on the left, this sync in the middle, the difference (normalised to its maximum) on the right.

- `busy-tone-color-detail__canon-r50-24mp-craw__maxdiff.jpg`: worst case (max 2151 codes), one speck at the tip of a twig. No visible change.
- `busy-tone-color-detail__om-om1-20mp__maxdiff.jpg`: a single bright point in the undergrowth.

Five crops, `stats.json` and every compare JSON are on the maintainer's scratch SSD: `rapidroom-scratch/rendering-review/sync-1206-crops/`. Full render directories: `rendering-review/full60-{pr780-d6636342,sync-7de77fcc,up-7a8b5d0d-1206,up-06752650}`.
