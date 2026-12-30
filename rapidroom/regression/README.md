# Pixel-exact regression check

`baseline.py` renders a corpus of CC0 raws (`corpus.json`: 20 files from [raw.pixls.us](https://raw.pixls.us), with URLs and SHA-256 hashes) × the adjustment sets in `adjustments/` through RapidRoom's headless CLI export. It then compares the renders pixel by pixel against a reference.

```bash
python3 rapidroom/regression/baseline.py fetch --raw-dir <dir>              # download and verify the raws (default ~/.cache/rapidroom-corpus or $RAPIDROOM_CORPUS)
python3 rapidroom/regression/baseline.py render --engine <RapidRAW binary> --out <renders> --raw-dir <dir>
python3 rapidroom/regression/baseline.py compare <reference renders> <renders>
```

- `fetch` takes each raw from our own copy, the [raw-pixls-1](https://github.com/RapidRoom/test-photos/releases/tag/raw-pixls-1) release of RapidRoom/test-photos, and from raw.pixls.us if that fails. The pinned hash decides in both cases. A raw added to `corpus.json` is fetched from its `url` until it is also in a release there (new files need a new release and the new name in `baseline.py`).
- It needs Python 3 and numpy. ImageMagick is only a fallback TIFF decoder.
- Each render uses fresh, empty XDG data, config and cache dirs, so local settings can't change the result.
- `tolerances.json` is exact (0) by default. Changing a tolerance, or updating the reference, is a rendering decision that needs a maintainer's explicit sign-off (see GOVERNANCE). Agents must never run `bless` or edit `tolerances.json` to make a compare pass.

The maintainers run this locally on a real GPU. Issue #6 tracks running it in CI on a software renderer, where the reference has to be recorded on the CI runner itself.

## Own test photos (RapidRoom/test-photos)

[RapidRoom/test-photos](https://github.com/RapidRoom/test-photos) holds 57 CC0 Sony raws taken by a RapidRoom maintainer (A7C II and RX100 VII), chosen for specific features: fringing and lateral CA, vignetting and distortion, high ISO, highlights, shadows, masks, text, and four three-frame HDR brackets. Its `manifest.json` gives each file's camera, lens, settings, category, why it was chosen, and bracket membership, in the same layout as `corpus.json`.

```bash
rapidroom/regression/fetch-test-photos.sh                       # all 57 (about 2.2 GB) into ~/.cache/rapidroom-test-photos/v2
rapidroom/regression/fetch-test-photos.sh 'japan-a7c2-hdr01-*'  # ids or globs; --list prints the ids
```

The helper checks every file against `test-photos-v2.sha256` in this directory, so a changed release asset fails instead of silently changing a test. Release v2 is the same photos as v1 with the time-zone fields removed from their EXIF; v1 was deleted, so the cache directory is versioned and the pinned hashes are v2's. The regression cases above don't use these photos yet; prefer them for new review crops and behavioural checks when a photo's subject exercises the feature.

## CI

`.github/workflows/regression.yml` runs a subset of the check on GitHub Actions (ubuntu-24.04, no GPU). It runs on pushes to `main`, on demand (`workflow_dispatch`), and on eligible pull requests that touch `src-tauri/**`, `rapidroom/regression/**`, or the workflow itself. Draft PRs run the job only on `sync/upstream-*` branches. It isn't a required check yet.

**Expected render changes.** If a PR intentionally changes pixels, add the `rendering-change` label, then re-run the check. Label edits leave existing runs in place. When the comparison finds differences, it reads the PR's current labels from GitHub. A labelled PR can pass with a notice and job summary that report how many renders differ and that the maintainer's render OK is pending. The check still generates before/after panels. Both upstream sync merge paths require a run that matches the committed reference, including after an approved reference refresh. Differences fail on unlabelled PRs, pushes to `main`, and manual comparisons. Determinism failures and comparison errors always fail.

- **Renderer:** Mesa lavapipe, the software Vulkan driver (`mesa-vulkan-drivers`). The headless export still starts GTK, so it runs under `xvfb-run`.
- **Subset:** 6 raws × all 3 adjustment sets = 18 renders: `sony-a7cr-18mp-lossless-s` (Sony lossless M/S), `sony-a7c2-15mp-compressed`, `canon-r50-24mp-craw`, `nikon-zfc-21mp-lossless`, `fuji-xt4-26mp-lossless` (X-Trans) and `google-pixel7pro-dng` (phone DNG). The raws are cached with `actions/cache`, keyed on `corpus.json`'s hash.
- **Reference:** lavapipe renders differently from a GPU, so the reference can't come from the maintainers' machines. It is recorded on the runner as `ci-reference.json`: per image, the dimensions and the SHA-256 of the decoded 16-bit pixels. `baseline.py check` compares only those.
- **Determinism:** every job renders the subset twice and requires identical hashes before it compares with the reference. If the two runs differ, the job fails and `baseline.py compare` reports which images vary, and by how much.
- **Measured** (first run, [run 37111145732](https://github.com/RapidRoom/rapidroom/actions/runs/37111145732), 4-vCPU runner, cold caches): 18/18 renders bit-identical between the two runs. Build 15 min 45 s, corpus download 20 s, each render pass about 18 min 20 s (30–35 s per neutral render, 40–110 s per busy one), so about 55 min for the whole job. Rendering twice is most of that; dropping the second pass would save about 18 min.
- **On a mismatch** the job uploads the `regression-diff` artifact with the comparison report, render manifest and logs. On PRs it also generates before/after panels against the checked base.
- **Recording:** run the workflow by hand with **record** ticked. It uploads the new `ci-reference.json` as the `ci-reference` artifact. Nothing is committed automatically: a maintainer reviews it and commits it (it's a reference update, see GOVERNANCE). While no `ci-reference.json` is committed, every run uploads a candidate and skips the compare with a warning.
- **Environment drift:** the hashes depend on Mesa, LLVM and the CPU features lavapipe uses. The reference records the Vulkan driver and package versions. If a runner image update changes them, `check` prints a note, and a maintainer re-records after checking that only the environment changed.

```bash
python3 rapidroom/regression/baseline.py hashes <renders> --out ci-reference.json --by "<who>"   # record hashes
python3 rapidroom/regression/baseline.py check ci-reference.json <renders>                       # or two render dirs
```

## Nightly full60 check (#473)

`regression-full60.yml` runs nightly at 11:37 UTC and on demand. It selects a main
commit, builds that commit once, and sends the same binary/runtime artifact to
four jobs. Each job renders five CC0 RAWs with all three canonical adjustment sets
(15 cases), twice. Every job has a timeout of at most 180 minutes. Manifests, logs
and provenance are retained for 14 days. A failed scheduled run opens or updates the
same tracking issue.

When the two passes differ, the shard report says where: `differences.json` has the
number of changed pixels, their bounding box and the largest difference per channel,
and `difference-<set>-<image>.npz` has their positions and both values (at most
200,000 pixels, evenly spaced). First-pass TIFFs are kept for this until the
comparison, unless the disk can't hold both passes.

The collector requires exactly 60 unique cases, all four shards, matching source,
engine and recipe provenance, and byte-exact pixel hashes/dimensions between both
passes. Check mode compares every case with `ci-reference-full60.json`. A missing
full reference is an error (`full reference missing`), never an automatic recording.
Any missing job, render failure, nondeterminism or reference difference fails the
workflow and writes an explicit step summary. The existing 18-case PR workflow and
`ci-reference.json` are unchanged.

After the maintainer approves a rendering change, the nightly check will fail
while the committed reference differs and will update the same tracking issue.
Re-record the full60 reference from a main commit that includes the approved change.

1. Dispatch `regression-full60.yml` twice with `record=true` and the same full
   `source_sha` from main. Both runs must succeed.
2. Download each `full60-result-<run-id>-<attempt>` artifact and compare its
   `ci-reference-full60.json` byte for byte with the other run's file.
3. If the files match, commit one copy unchanged. Include both run IDs and the
   source SHA in the commit message and PR body.

Re-recording the 18-case `ci-reference.json` does not update the full60 reference.
The full60 reference contains the source, recipe and all 60 pixel hashes and
dimensions. Host details, binary hashes and run IDs remain in the provenance
artifacts.

Local guards: `python3 -m unittest discover -s rapidroom/regression -p test_full60.py -v`.
They cover missing/extra/duplicate cases and shards, wrong sources or engines,
nondeterminism, recipe changes, old 18-case references, missing full references,
and byte-stable canonical recordings. They do not render or use a local GPU.
