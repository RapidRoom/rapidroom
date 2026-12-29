# Releasing RapidRoom

Linux only for now: a Debian `.deb`, a Fedora `.rpm`, and an AppImage, built on Ubuntu 22.04 (x86_64). Windows and macOS builds come later.

## Versions

RapidRoom has its own version, `MAJOR.MINOR.PATCH`, independent of upstream. It started at **2.2.0**.

| What                                         | Where                                                                                                                             | Example  |
| -------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- | -------- |
| RapidRoom version                            | `RAPIDROOM_VERSION` in `src/utils/rapidroom.ts` **and** `version` in `src-tauri/tauri.conf.json` (a Vitest test keeps them equal) | `2.2.0`  |
| Release tag                                  | `v` + RapidRoom version                                                                                                           | `v2.2.0` |
| Package version (.deb, RPM, AppImage, About) | the RapidRoom version                                                                                                             | `2.2.0`  |

- The start screen shows `RapidRoom 2.2.0 - community build of RapidRAW`.
- The update check strips the `v` from the latest release's tag and compares the numbers with `RAPIDROOM_VERSION`, so suffixes like `-rc.1` don't compare. The release workflow refuses a tag that isn't exactly `v<RAPIDROOM_VERSION>`, or a `tauri.conf.json` version that differs.
- **Upstream syncs:** upstream bumps `version` in `tauri.conf.json` on its releases. Keep RapidRoom's value there. The start screen names RapidRAW without an upstream version number, so syncs do not update a separate display constant.
- The update check only sees published, non-prerelease releases (`/releases/latest`). Drafts are invisible to users.

### Which number to bump

Look at the records in `rapidroom/changes/` (and merged PRs) since the last tag:

| Bump                      | When                                                                                                                                                                                                                             | Example                                                  |
| ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------- |
| **PATCH** (2.2.0 → 2.2.1) | Only fixes: crashes, wrong behaviour, performance, packaging. No new features or settings, and **no deliberate change to how existing photos render**. Safe to take without reading the notes.                                   | a crash fix, a broken export option                      |
| **MINOR** (2.2.x → 2.3.0) | Anything else that keeps compatibility: new features or settings, harvests, upstream syncs, and deliberate rendering changes (entries with `rendering_change: true`, marked ⚑; the regression reference is re-blessed for them). | Reference View, an upstream sync that changes highlights |
| **MAJOR** (2.x → 3.0.0)   | A break: edits or sidecars that older RapidRoom/RapidRAW can't read, settings or catalog data that must be migrated or reset, a removed feature or platform. Rare, and announced ahead.                                          | a new sidecar format                                     |

When in doubt between two, take the bigger one. Release notes list rendering changes first, so nobody is surprised by an edit that looks different.

### When to release

- **Minor:** when `main` has a verified batch worth shipping, roughly every one to two weeks while development is busy. Everything on `main` has already passed CI and the 60-image regression check, so a release is a tag, not a freeze.
- **Patch:** any time, for a regression or a bad bug in the latest release. Branch from the release tag if `main` already has minor-level changes, fix there, tag `vX.Y.Z+1`, and merge the fix into `main` too.
- Between releases, `main` keeps the last released number; the bump PR is the first step of the next release.

## Steps

1. On `main`, bump `RAPIDROOM_VERSION` in `src/utils/rapidroom.ts` in a PR, and merge it.
2. Tag the merge commit and push the tag:

   ```sh
   git checkout main && git pull
   git tag -a v2.2.0 -m "RapidRoom 2.2.0"
   git push origin v2.2.0
   ```

3. The **RapidRoom release: Linux** workflow (`.github/workflows/rapidroom-release-linux.yml`) checks the tag, builds, and attaches these to a **draft** release named after the tag:
   - `RapidRoom_v2.2.0_amd64.deb`
   - `RapidRoom_v2.2.0_x86_64.rpm`
   - `RapidRoom_v2.2.0_amd64.AppImage`
   - `SHA256SUMS`
   - `LINUX-PACKAGE-VERIFICATION.json` (finished-archive runtime/alias/notices and MCP checks)

   Before attaching the assets, CI installs the RPM with DNF on `fedora:latest` and the Debian package with APT on `debian:stable`. Each job checks the installed binaries with `ldd` and exercises the app’s headless CLI usage.

   It never publishes. If the draft already exists, it replaces the assets; if the release is already published, it fails and leaves it alone.

4. Download the packages and test them on a machine that also has stock RapidRAW installed (see the checklist below).
5. Edit the draft's notes using its generated `CHANGES.md` attachment (the new entries since the last release), then publish it. From then on the update check offers it.

If the build fails, fix it on `main`, then move the tag (`git tag -f -a v2.2.0 …` and `git push -f origin v2.2.0`) or bump to the next version. Delete a broken draft by hand. If only the workflow was wrong, leave the tag alone: fix the workflow on `main` and run it by hand with that tag and `dry_run` off. It then builds the tagged source and makes the draft. Packages that failed a check are kept for three days as `failed-linux-packages`. If the `linux` job passed and a later job failed (a download, for example), use **Re-run failed jobs**; the packages are not built again.

For a binary of any other branch or commit, use the **Agent build** workflow (`agent-build.yml`, started by hand). It builds only the release binary with `--no-bundle`, so there is no `.deb` or AppImage, and its artifact is kept for 7 days. It is for testing and never makes a release. See [AGENTS.md](../AGENTS.md#hosted-checks-and-builds).

Push the tag; don't create the release by hand. Upstream's `release.yml` (all platforms, triggered by `release: created`) only runs in `CyberTimon/RapidRAW`.

## Dry-run a release

Run **RapidRoom release: Linux** from Actions with an existing release tag such as `v2.5.0` and leave `dry_run` enabled. The selected workflow ref supplies the workflow, and the tag supplies the source. The run uploads `linux-release-assets`, including the packages, checksums and verification record. The Fedora and Debian install jobs use that artifact. Dry runs leave GitHub releases untouched.

```sh
gh workflow run rapidroom-release-linux.yml --ref main -f tag=v2.5.0 -F dry_run=true
```

## What makes it install next to RapidRAW

Set in `src-tauri/tauri.linux.conf.json` and `src-tauri/src/lib.rs`:

| Thing                                           | RapidRAW                                       | RapidRoom                                         |
| ----------------------------------------------- | ---------------------------------------------- | ------------------------------------------------- |
| Debian and RPM package                          | `rapid-raw`                                    | `rapid-room`                                      |
| Binary                                          | `/usr/bin/RapidRAW`                            | `/usr/bin/rapidroom`                              |
| Resources (ONNX Runtime, film LUTs, lensfun DB) | `/usr/lib/RapidRAW`                            | `/usr/lib/RapidRoom` (AppImage: inside the image) |
| Desktop entry                                   | `RapidRAW.desktop`                             | `RapidRoom.desktop`, `StartupWMClass=RapidRoom`   |
| Icon                                            | `RapidRAW`                                     | `rapidroom`                                       |
| Window class / Wayland app ID                   | `RapidRAW`                                     | `RapidRoom`                                       |
| Single-instance D-Bus name                      | `io.github.CyberTimon.RapidRAW.SingleInstance` | `io.github.RapidRoom.RapidRoom.SingleInstance`    |

Tauri's resource directory on Linux is `<exe dir>/../lib/<productName>`, falling back to `$APPDIR/usr/lib/<productName>` and then `/usr/lib/<productName>`. With `productName` set to `RapidRoom` none of these can be RapidRAW's. The workflow fails if either native package is missing `/usr/bin/rapidroom`, `RapidRoom.desktop` or the resources under `/usr/lib/RapidRoom`, or contains any path with `RapidRAW` in it. The one exception is the Lightroom Classic plugin from upstream, `/usr/lib/RapidRoom/resources/lightroom/RapidRAW.lrplugin`, which is inside our own folder.

**Still shared:** the app identifier stays `io.github.CyberTimon.RapidRAW`, so settings, presets, the library database, thumbnails, logs and the WebView storage live in the same folders as RapidRAW's (`~/.config/io.github.CyberTimon.RapidRAW`, `~/.local/share/io.github.CyberTimon.RapidRAW`, `~/.cache/io.github.CyberTimon.RapidRAW`). That is on purpose for now, so existing users keep their settings. Moving to a RapidRoom identifier needs a settings migration and is a separate issue.

## MCP in Linux packages

`python3 rapidroom/build-linux-packages.py` builds the existing stdio adapter, stages the host-suffixed sidecar, and builds the requested bundles with `terminal,mcp` under the shared build lock and four Cargo jobs. The official workflow uses this helper. `tauri.mcp-linux.conf.json` adds only the adapter; package names, desktop identity and resource paths remain as above. The existing Poppins OFL 1.1 and ab_glyph Apache-2.0 notices are retained in all packages and checked by the helper. Debian and RPM adapter bytes must match the staged executable. AppImage verification permits linuxdeploy’s local `$ORIGIN/../lib` loader path while requiring unchanged allocated payloads, dynamic-symbol semantics and library requirements. No dependency or licence is added by this packaging change.

All three packages contain `usr/bin/rapidroom-mcp-stdio`. AI control is off by default, with no listener or endpoint file. Settings **Let AI assistants control RapidRoom** and the first assistant launch offer enable control; disabling stops it and removes the endpoint. Each enable/start uses a fresh private key. See [MCP.md](MCP.md) for per-launch registration and external-plugin setup. Keep the adapter with the app when making a user-local install.

## Native OpenVINO payload in Linux releases

The workflow stages the build-time-only, checksum-pinned source wheels with `rapidroom/fetch-openvino.py`. Only the eight native libraries in the manifest are copied (the OpenVINO plugin with its CPU and Intel GPU parts, and OpenVINO's C API for processors the plugin refuses); Python code, NPU/AUTO/HETERO plugins and weights are excluded. No application download is added. To build offline, supply `--wheel /local/path/to/a-pinned.whl` once for each of the two wheels; see [openvino/README.md](openvino/README.md) for local-source staging.

The package helper requires the complete payload before compiling, restores its original ELF bytes after bundling, and verifies all finished archives against the committed manifest and eight notices, and that the packaged ONNX Runtime accepts both the WebGPU and the OpenVINO plugin and that OpenVINO's C API loads (`openvino/check_providers.py`; the install jobs also run a model through all three). The DEB and RPM list the GPU plugin's OpenCL loader as Recommends and Intel's compute runtime as Suggests, never as hard dependencies (the helper and the workflow check this). libheif, which decodes HEIC photos, is listed the same way: `libheif1` in the DEB and `libheif.so.1()(64bit)` in the RPM as Recommends. Fedora's own libheif has no HEVC decoder, so the RPM also Suggests RPM Fusion's `libheif-freeworld`. It updates Debian Installed-Size/md5sums and the unsigned AppImage's integration digest before recording final SHA-256 hashes. The workflow also fetches a checksum-pinned, build-only `appimagetool` 1.9.1; set `APPIMAGETOOL` to that file when building locally. It reuses the original AppImage runtime via `--runtime-file`, without fetching a replacement runtime. `dpkg-deb` is required for DEBs. Signed or update-indexed AppImages must be finalized before signing/index generation; the helper refuses to invalidate either. Package verification remains mandatory even when a direct Tauri build succeeds. Inspect `LINUX-PACKAGE-VERIFICATION.json` and test actual provider selection/inference before publishing.

## Test checklist (before publishing)

With stock RapidRAW installed:

- [ ] `sudo apt install ./RapidRoom_v2.2.0_amd64.deb` installs without conflicts and without removing RapidRAW.
- [ ] `sudo dnf install ./RapidRoom_v2.2.0_x86_64.rpm` installs on Fedora. With an older `rapid-room` RPM installed, `sudo dnf upgrade ./RapidRoom_v2.2.0_x86_64.rpm` upgrades it in place.
- [ ] `rpm -ql rapid-room` and `dpkg -L rapid-room` lists `/usr/bin/rapidroom`, `/usr/lib/RapidRoom/…` and `/usr/share/applications/RapidRoom.desktop`, and nothing named RapidRAW except the Lightroom plugin folder in RapidRoom's own `resources/lightroom`.
- [ ] Both apps can run at the same time; starting one doesn't just focus the other.
- [ ] The taskbar/dock shows the RapidRoom icon for RapidRoom's window, on X11 and on Wayland (`xprop WM_CLASS` shows `"RapidRoom", "RapidRoom"`).
- [ ] On a machine with a Vulkan GPU, the log says `AI models use WebGPU through /usr/lib/RapidRoom/resources/…` after the first depth map or upscale.
- [ ] AI masks work (ONNX Runtime loads from `/usr/lib/RapidRoom/resources`), film LUTs list, and lens correction finds lenses.
- [ ] All three packages contain the verified OpenVINO runtime (CPU and Intel GPU plugins), eight notices; real Fast denoise selects OpenVINO and completes without initialization fallback. On a machine with Intel's compute runtime, Okeinla uses the GPU (cache identity `OpenVINO GPU FP32`); with GPU Acceleration off, or without OpenCL, they use the CPU.
- [ ] A machine without OpenCL (a Debian container with `apt install --no-install-recommends`) installs the .deb and runs Fast denoise on the CPU.
- [ ] All three packages contain an executable stdio adapter; AI control initially has no endpoint/listener, and enable/cancel/disable work. Start Claude/Codex uses the installed adapter and a real client edit reaches the slider and preview.
- [ ] The AppImage runs on its own (`chmod +x`, run it) with the same checks.
- [ ] The start screen shows `RapidRoom 2.2.0` and identifies it as a community build of RapidRAW.
- [ ] Upgrading from the previous RapidRoom `.deb` replaces it in place.

## Install from the package repository

Publishing a release updates a signed dnf and apt repository on GitHub Pages, at `https://rapidroom.github.io/rapidroom/`. The **RapidRoom package repository** workflow (`.github/workflows/rapidroom-package-repo.yml`) runs on `release: published`, and by hand with **Run workflow**. Publishing a stable release from a draft triggers the same event.

- **What it builds.** It rebuilds the whole site each time from the `.deb` and `.rpm` assets of the latest three published, non-prerelease releases. It indexes only the release workflow’s `RapidRoom_v<version>_amd64.deb` and `RapidRoom_v<version>_x86_64.rpm` assets. Older uploads with other filenames are excluded. The site is deployed with `actions/deploy-pages`, so no packages are committed to git.
- **Signing.** The repository key is the secret `PACKAGE_SIGNING_KEY` (RSA 4096, no passphrase). The public half is `packaging/rapidroom-archive-key.asc` and is served from the site. The workflow signs a copy of each rpm, `repomd.xml`, and the apt `Release` file (`InRelease` and `Release.gpg`). The release assets themselves stay unsigned. A backup of the private key is on the NAS under `RapidRoom/keys/`. If the key is replaced, update the secret and the committed public key, and tell users to re-import it.
- **Checks.** After deploying, the workflow installs `rapid-room` from the live site in `fedora:latest` (skipped while there are no release RPMs to index) and in `debian:stable`, with signature checks on. Check any install failure before announcing the release.
- **Triggers.** A `release` event runs the workflow file from the tagged commit, so tags created before this workflow existed do not trigger it. Run it by hand once after publishing such a release. The `github-pages` environment allows deployments from `main` and from `v*` tags.

One-time setup for users:

Fedora setup is available once a release RPM is indexed.

```sh
sudo curl -fsSLo /etc/yum.repos.d/rapidroom.repo https://rapidroom.github.io/rapidroom/rapidroom.repo
sudo dnf install rapid-room
```

Debian and Ubuntu:

```sh
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSLo /etc/apt/keyrings/rapidroom.gpg https://rapidroom.github.io/rapidroom/rapidroom-archive-key.gpg
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/rapidroom.gpg] https://rapidroom.github.io/rapidroom/apt stable main" | sudo tee /etc/apt/sources.list.d/rapidroom.list
sudo apt update
sudo apt install rapid-room
```

After that, `dnf upgrade` and `apt upgrade` pick up each new release.

## Changelog snapshots

Feature PRs add independent JSON records and never regenerate the shared changelog or README status block. The Linux release workflow validates the records, refreshes upstream status, and attaches `CHANGES.md` and `RAPIDROOM-STATUS.md` to the draft release alongside the packages. It does not push generated files to main. Main pushes and the weekly status workflow also publish a 30-day preview artifact. The committed documents are a historical snapshot; records and generated artifacts contain newer changes.

Release generation is simpler than post-merge bot commits: it needs no bypass token, causes no additional main commits, and keeps the snapshot tied to the tagged code. For a local preview, run `node rapidroom/status.mjs` and `node rapidroom/status.mjs --check-generated`; discard those generated-file edits before submitting a feature PR.
