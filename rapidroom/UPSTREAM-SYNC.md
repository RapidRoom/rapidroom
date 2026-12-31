# Daily upstream sync

The policy decided on 2026-10-13 is **“Ask me first” for rendering changes**, subject to the standing approval and hold rules below. The daily sync workflow never records, commits or re-blesses a render reference.

`.github/workflows/upstream-sync.yml` runs at 09:23 UTC or on demand. The repository secret `UPSTREAM_SYNC_TOKEN` is configured. Do not dispatch the first sync until integration PR #179 has merged; the workflow also checks that prerequisite and stops without syncing until then.

1. An open sync PR labelled `needs-human` or `rendering-change` is preserved: later runs cannot overwrite its branch while a human reviews it.
2. Otherwise it merges upstream `main` into a fresh `upstream-sync` branch based on RapidRoom `main`. No new commits: stop. A lone `src-tauri/Cargo.lock` conflict is resolved mechanically: a pre-merge copy of the resolver starts from upstream's lock, then runs `cargo +<toolchain> update -w --manifest-path <absolute merged manifest>` from `RUNNER_TEMP`. The toolchain version is read and installed with `rustup toolchain install --profile minimal` before the merge, so neither merged toolchain files nor merged Cargo configuration can select executables. If the channel cannot be read, the empty value is passed only to the resolver, which refuses it; clean merges still proceed. `GH_TOKEN` is scoped only to steps that call `gh` or push and is absent from the merge/resolver step; checkout does not persist credentials. No generated frontend files are regenerated here; clean-merge staleness remains a gate concern. Any other conflict or a resolver failure aborts the merge and keeps today's behavior: update one `upstream-sync` / `agent:codex` issue, including the resolver's failure output, so an agent can resolve it in a separate PR. The push step runs `gh auth setup-git` after resolution, allowing clean and resolved pushes as well as the gate's base-advance push.
3. A clean or mechanically resolved candidate opens or updates a PR. The unchanged `gate.sh` checks the **exact head and base** against every required hosted workflow: application build (`pr-ci.yml`), production CSP, Frontend Lint & Format, cargo fmt, cargo clippy, Headless CLI exit codes, Vitest, and regression. Applicable MCP-client, MCP unit test and change-list checks are gated too. Every required job must succeed; skipped jobs are not success (apart from the change-list workflow's non-PR refresh job). Sync PRs are opened as normal (non-draft) PRs, and every PR workflow still runs on a `sync/upstream-*` head even if the PR is a draft, so a draft sync PR never has its checks skipped. Other draft PRs skip everything but the three required checks until they are marked ready.
4. A missing, failed, cancelled or timed-out required check blocks merging. Only a diff that provably excludes a recognized workflow path filter permits an absent regression/MCP/change-list run. Unknown filter syntax fails closed. A successful regression run must have successful determinism **and comparison with the committed reference** steps; merely uploading a newly recorded reference is insufficient. The candidate cannot change that reference.
5. **Any render comparison or determinism failure:** keep the PR open and label it `needs-human` + `rendering-change`. Create/update an issue assigned to the maintainer, linking the `regression-diff` artifact with before/after panels and reports (14-day retention). The regression job renders the checked base for the before images, verifies it against its committed reference, and produces panels for differing cases. If evidence generation fails, its logs explain what is missing; the PR remains blocked until evidence and human approval are obtained.
6. **All required checks pass and rendering is unchanged:** recheck head and main immediately before `gh pr merge --match-head-commit`. A changed head blocks merging. An advanced base is merged into the candidate with a lease-protected push, then **all checks are required again for the new head/base**. Repeated base advances or conflicts leave the PR open. No `--auto` merge is queued. After merging, the actual merge commit's first parent is compared with the verified base. A mismatch opens a `needs-human` issue and dispatches the complete hosted check set on main.

Other failures leave the PR open labelled `agent:codex`, with the checked head/base and reason. The gate polls at five-minute intervals and has a five-hour total deadline, including base refreshes. The conditional daily-sync and reviewed-sync merges are the automated paths described in AGENTS.md. See the standing approval and hold rules below for reviewed syncs that change renders.

## Sync agent and reviewer (2026-10-29)

The workflow merges only clean syncs whose renders are unchanged. Everything else goes to the sync agent, a Claude Code cloud routine (Sonnet) that acts as a maintainer account. Each run takes the next step for any open sync work and stops. The state lives in PRs, issues, labels and comments. Since 2026-10-29 the sync agent does not review its own resolution. A separate sync reviewer routine (Opus) posts the review comment. The merge workflow accepts only that comment.

- **Conflicts:** it resolves them on `sync/upstream-<date>` and opens a PR that closes the conflict issue. Both routines follow the prefer-upstream rule: when functionality is similar, take upstream's version. Both also follow the locale-overlay rule (`#477`): take `src/i18n/locales/<lang>.json` from upstream byte-for-byte and keep RapidRoom strings only in the overlay. See [Locale catalogs](#locale-catalogs).
- **Sign-off:** the sync agent pre-reviews the resolution with a subagent, then posts `Sync sign-off requested at <sha>` and adds `sync:review`. It never posts a comment that starts with `Sync review:` (self-approval is blocked). That sign-off comment does not match the merge workflow.
- **Review:** the reviewer compares the merge with both parents and posts `Sync review: FINAL ACCEPT at <sha>` or `Sync review: not accepted at <sha>`. The reviewer leaves the resolution itself to the sync agent.
- **Upstream render changes:** under the maintainer's standing approval (2026-10-23), the sync agent records a new `ci-reference.json` with `regression.yml` (`record=true`) and commits it. This applies only when upstream commits in the sync change rendering code, the resolution keeps upstream's render logic as is, and the diffs match that change. The standing approval includes upstream changes that undo RapidRoom’s Lightroom-matching tuning. Record that loss in the PR and in #512 and proceed under the standing approval.
- **Merge:** neither routine merges. The sync agent's tool permissions refuse the merge call. `.github/workflows/upstream-sync-merge.yml` starts on an issue comment by yojen7 whose body starts with `Sync review: FINAL ACCEPT at `. `rapidroom/upstream-sync/merge-reviewed.sh` merges a `sync/upstream-*` PR into `main` only when the latest comment by yojen7 (`SYNC_REVIEWER`, default `yojen7`) whose body starts with `Sync review:` matches `^Sync review: FINAL ACCEPT at ` and a 40-character hex sha. A later `Sync review:` comment that does not match, including `Sync review: not accepted at <sha>`, blocks the merge. That sha must cover the exact head, `main` must already be in the head, the head must still have `ci-reference.json`, and the PR must not be held (`needs-human` or `rendering-change`). "Covers" means every commit after the reviewed one is a clean automatic merge of `main` (its tree equals what `git merge-tree` produces, so a hand-edited merge fails), a change-record-only commit, or a reference re-record whose message carries the standing-approval sentence. Checks use the daily gate's rules from `gate.sh`: each required workflow needs its latest `pull_request` run for this PR, head and base, every required job must pass, and regression must pass its determinism and reference-comparison steps; a path filter excuses a workflow only when the diff provably avoids it. A cancelled required run blocks until it is re-run. Every run checks every open sync PR; it runs when a review comment is posted, when a required workflow finishes on a sync branch (the `workflow_run` trigger is filtered to `sync/upstream-**`, so other branches start no runs), hourly and on demand. It rechecks the head, `main` and the labels right before `gh pr merge --match-head-commit`, verifies the merge commit's first parent like the daily gate, and deletes the branch. An unexpected error labels the PR `needs-human` once. The maintainer approved this on 2026-10-28.
- **Never:** the sync agent never posts `Sync review:` comments, pushes to `main`, re-blesses a RapidRoom-caused render change, or merges with a check missing.

### Routine triggers (2026-11-29)

The four-hour schedules are the fallback. The sync agent runs at :45 and the reviewer runs at :30. The claude.ai routine webhooks also start runs immediately.

- Adding `sync:review` to a sync PR starts the reviewer. The sync agent adds it with the sign-off request. The reviewer removes it when it starts.
- Adding `sync:agent` starts the sync agent. The reviewer adds it after `not accepted`, and a maintainer can add it to nudge the agent. The sync agent removes it when it starts.
- Opening a `sync/upstream-*` PR starts the sync agent.

GitHub PR comments cannot start the routines, so labels carry the handoff signal.

### Render holds

The sync agent holds a PR when a render difference falls outside the standing approval or its cause is unclear. It adds `needs-human` and `rendering-change` and posts `Sync agent: holding for the maintainer`, notifying the maintainer.

If the only reason for the hold is RapidRoom render behaviour layered on top of upstream’s render logic, wait 48 hours from the hold comment for a maintainer reply. If no reply arrives, take upstream’s render logic, open a `needs-human` issue titled "Revisit RapidRoom render behaviour dropped in sync #N", remove the hold labels and continue through the normal sync checks. Crashes, blank frames, geometry flips and determinism failures stay held.

### Local catch-up and shared quota

Since December 2026 most syncs are made by the local orchestrator on a release branch, and `main` stays behind upstream until the release that holds the sync is merged. The sync agent then leaves `main` alone: it starts no conflict resolution and doesn't dispatch `upstream-sync.yml`. It treats `main` as reserved when any of these is true:

- An open PR has `Release <x.y.z>` in its title.
- An open PR or issue title starts with `Sync upstream RapidRAW` or `Upstream sync:`, and it isn't one of the agent's own `sync/upstream-*` PRs into `main`.
- The conflict issue has a `Local sync in progress` comment without a later `Local sync done` comment.

An open `sync/upstream-*` PR is still kept current while a release PR is open, but the agent asks for sign-off only after the release. If the handoff comment is the only thing left and nothing has happened for a week, the agent asks once whether the handoff is over. It never takes over by itself. End a handoff with a comment that starts with `Local sync done`.

The daily "Still conflicting" comments compare only `main` with upstream, so they continue while a sync waits on a release branch.

The routines share the maintainer’s Claude quota with local Claude agents. A run that hits the five-hour quota limit stops. Re-add the trigger label or wait for the next scheduled run.

The routines' prompts are kept with the maintainer's project notes. Pause them at claude.ai/code/routines.

## Locale catalogs

Take `src/i18n/locales/<lang>.json` from the upstream merge parent byte-for-byte, including formatting. Do not resolve these files by combining RapidRoom strings into them. RapidRoom additions and overrides live in `src/i18n/locales/rapidroom/<lang>.json`, deep-merged over upstream by the small hook in `src/i18n/index.ts`; the overlay wins. Keep the overlay files and merge hook when syncing.

New RapidRoom strings, branding changes and completed plural forms belong only in the overlay. The blocking "Check translation catalogs" step of the Vitest job in `frontend-test.yml` runs `npm run i18n:check` and `src/i18n/check-duplicate-keys.mjs` on every PR, including sync PRs. If a git merge keeps both copies of a block in an overlay, the second command fails with `file:line key`; delete one copy. A repeated key in upstream's own catalogs is only a warning, so leave those files as upstream has them. `npm run i18n:extract` reads the complete merged catalogs in temporary files and writes only differences back to the overlay. After a sync, run `npm run i18n:check`, `npm run i18n:runtime-check`, and the locale-loading Vitest; if upstream adds or changes a key, retain any intentional RapidRoom override. The migration receipt and reproducible checker are in `rapidroom/validation/420-locale-overlay-migration.json` and `rapidroom/validation/check-locale-overlay.mjs`.

## Forked upstream components

Some upstream components have a RapidRoom copy that the app uses instead. The upstream file is then kept byte-identical to upstream and is no longer compiled or run, so nothing fails when upstream changes it. Each sync must carry those changes over by hand:

| Upstream file (kept as upstream, unused)      | RapidRoom copy the app runs                                             | Since      |
| --------------------------------------------- | ----------------------------------------------------------------------- | ---------- |
| `src/components/panel/right/PresetsPanel.tsx` | the RapidRoom presets panel under `src/components/**/rapidroom/` (#826) | 2026-12-07 |

Some RapidRoom functions in sibling modules copy, adapt, or extract part of an upstream function. The original module may retain a wrapper or a separate implementation. When a sync touches the upstream function, check the corresponding RapidRoom code for changes to port.

| Upstream item                                                                               | RapidRoom copy                                                                                                        | Since             |
| ------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- | ----------------- |
| `extract_metadata` in `src-tauri/src/metadata/exif_processing.rs`                           | `extract_metadata_in` in `metadata/rapidroom_exif_processing.rs`                                                      | 2026-12-08 (#838) |
| `convert_xmp_to_preset` and `BASIC_MAPPINGS` in `src-tauri/src/library/preset_converter.rs` | `convert_xmp_to_preset_with_crop` and `BASIC_MAPPINGS` in `library/rapidroom_preset_converter.rs`                     | 2026-12-08 (#838) |
| `extract_tile_mirror` in `src-tauri/src/ai/tiling.rs`                                       | `extract_upscale_tile` and `extract_tile_reflect` in `ai/rapidroom_tiling.rs`                                         | 2026-12-08 (#512) |
| `run_tiled` in `src-tauri/src/ai/tiling.rs`                                                 | `normalize_upscale` in `ai/rapidroom_tiling.rs`                                                                       | 2026-12-08 (#512) |
| `develop_raw_image` in `src-tauri/src/decode/raw_processing.rs`                             | `develop_raw` in `decode/rapidroom_raw_processing.rs`                                                                 | 2026-12-08 (#512) |
| `raw_dimensions` in `src-tauri/src/decode/raw_processing.rs`                                | `get_raw_dimensions` in `decode/rapidroom_raw_processing.rs`                                                          | 2026-12-08 (#512) |
| `read_from_prefix` in `src-tauri/src/decode/raw_processing.rs`                              | `read_raw_header_from` and `prefix_warnings_seen` in `decode/rapidroom_raw_processing.rs`                             | 2026-12-08 (#512) |
| `sync_album_path_changes` in `src-tauri/src/library/albums.rs`                              | `apply_path_changes_to_tree` in `library/rapidroom_albums.rs`                                                         | 2026-12-08 (#512) |
| `find_all_associated_files` in `src-tauri/src/library/file_ops.rs`                          | `associated_files` in `library/rapidroom_file_ops.rs`                                                                 | 2026-12-08 (#512) |
| `write_file_atomic` in `src-tauri/src/library/file_ops.rs`                                  | `write_file_atomic_unmerged` in `library/rapidroom_file_ops.rs`                                                       | 2026-12-08 (#512) |
| `write_unique_output` in `src-tauri/src/library/file_ops.rs`                                | `new_output_tempfile` and `persist_unique_output` in `library/rapidroom_file_ops.rs`                                  | 2026-12-08 (#512) |
| `list_images_in_dir` in `src-tauri/src/library/listing.rs`                                  | `scan_dir` and `list_images_in_dir_blocking` in `library/rapidroom_listing.rs`                                        | 2026-12-08 (#512) |
| `list_images_recursive` in `src-tauri/src/library/listing.rs`                               | `scan_recursive` and `list_images_recursive_blocking` in `library/rapidroom_listing.rs`                               | 2026-12-08 (#512) |
| `read_exif_for_paths` in `src-tauri/src/library/listing.rs`                                 | `exif_for_path` in `library/rapidroom_listing.rs`                                                                     | 2026-12-08 (#512) |
| `apply_adjustments_to_paths` in `src-tauri/src/library/sidecars.rs`                         | `apply_adjustments_to_path` in `library/sidecars/rapidroom.rs`                                                        | 2026-12-08 (#512) |
| `apply_auto_lens_correction_to_paths` in `src-tauri/src/library/sidecars.rs`                | `apply_auto_lens_correction_to_path` in `library/sidecars/rapidroom.rs`                                               | 2026-12-08 (#512) |
| `clear_all_sidecars` in `src-tauri/src/library/sidecars.rs`                                 | `clear_all_sidecars_blocking` in `library/sidecars/rapidroom.rs`                                                      | 2026-12-08 (#512) |
| `create_virtual_copy` in `src-tauri/src/library/sidecars.rs`                                | `create_virtual_copy_on_disk` in `library/sidecars/rapidroom.rs`                                                      | 2026-12-08 (#512) |
| `reset_adjustments_for_paths` in `src-tauri/src/library/sidecars.rs`                        | `reset_adjustments_for_path` in `library/sidecars/rapidroom.rs`                                                       | 2026-12-08 (#512) |
| `save_metadata_and_update_thumbnail` in `src-tauri/src/library/sidecars.rs`                 | `save_metadata_and_update_thumbnail_blocking` and `queue_import_thumbnail_refresh` in `library/sidecars/rapidroom.rs` | 2026-12-08 (#512) |
| `clear_ai_tags` in `src-tauri/src/library/tagging/mod.rs`                                   | `clear_ai_tags_in_tree` in `library/tagging/rapidroom_mod.rs`                                                         | 2026-12-08 (#512) |
| `generate_tags_with_clip` in `src-tauri/src/library/tagging/mod.rs`                         | `encode_clip_texts`, `run_clip`, and `generate_tags_and_embedding_with_clip` in `library/tagging/rapidroom_mod.rs`    | 2026-12-08 (#512) |
| `retain_tags_under` in `src-tauri/src/library/tagging/mod.rs`                               | `clear_tags_in_tree` in `library/tagging/rapidroom_mod.rs`                                                            | 2026-12-08 (#512) |
| `generate_preview_for_path` in `src-tauri/src/render/commands.rs`                           | `render_preview_for_path` in `render/rapidroom_commands.rs`                                                           | 2026-12-08 (#512) |
| `sample_preview_area` in `src-tauri/src/render/commands.rs`                                 | `sample_point_color_input` in `render/rapidroom_commands.rs`                                                          | 2026-12-08 (#512) |
| `decode_s16` in `src-tauri/src/video/audio.rs`                                              | `open_s16` in `video/rapidroom_audio.rs`                                                                              | 2026-12-08 (#512) |

In every sync, run `git log --oneline <previous upstream base>..<new upstream base> -- <upstream file>` for each row. For each commit listed, port the change to the RapidRoom copy, or say in the sync PR why it doesn't apply. List the commits and what was done in the sync PR body.

## What the sync lost

A sync can drop a small piece without any conflict or failing check, mostly where RapidRoom code replaced upstream code: a protection, a menu entry that no longer calls a function, a text no screen shows. After the merge, run this in the merged checkout, with the upstream commit of the previous sync and of this one:

```sh
node rapidroom/sync-lost-lines.mjs <old upstream> <new upstream>
```

It lists upstream's added lines that are nowhere in ours, functions, properties, commands and shortcuts we never use or that nobody calls any more, and interface texts our screens never show. It takes under a minute; `--full` or `--json` print everything. Exit 1 means there is something to look at.

For each entry, either repair it, or add it to `rapidroom/sync-lost-accepted.json` with a `reason`, the `issue` that explains it and the `lines` (with their `file`), `names` or `texts` it covers. Add only what you have read in our code and found present, replaced or left out on purpose. Something that looks lost stays off the list. Write the result into the sync PR: the summary line, what you repaired, what you accepted and what is still open. This is not a required check.

It compares words, not behaviour: a clean run does not show that nothing is lost. It skips tests, translation catalogs, styling and lines upstream already had before this sync.

## Remaining base race

Main deliberately keeps the [non-strict status policy](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches) to avoid forcing all parallel PRs to refresh and repeat long CI after every merge. GitHub binds the merge to the expected head, while our last base read and the merge are separate requests. A seconds-wide base race remains; the post-merge first-parent check detects it and escalates to human review plus full hosted checks on main. The workflow does not silently claim that combination was verified, roll it back, or re-bless a reference.

## Token and maintenance

Use a fine-grained token limited to **RapidRoom/rapidroom**, owned by a maintainer, with read/write **Contents, Pull requests, Issues, Actions and Workflows**, and an expiry of at most 366 days. Store it as `UPSTREAM_SYNC_TOKEN`; renew before expiry. A missing/expired token fails closed. The built-in `GITHUB_TOKEN` cannot push upstream workflow commits or trigger the PR checks.

When required workflows, job names or path filters change, update `rapidroom/upstream-sync/gate.sh` and its mocked tests together. Local validation: `bash rapidroom/upstream-sync/test-gate.sh`, Python panel tests, and actionlint. These do not invoke GitHub, render photos, merge a PR or dispatch the live daily sync.
