# Native OpenVINO runtime (CPU, with the Intel GPU plugin) for Linux builds

The `native-openvino` Cargo feature is enabled by default. On **Linux x86_64**, the locally staged, verified OpenVINO 2026.5.1 plugin accelerates Best, Fast, DeepSharpen and Okeinla on Intel processors (other processors call OpenVINO without the plugin, see below), and Okeinla on an Intel GPU when the system provides OpenCL and Intel's compute runtime. A missing, invalid or unloadable payload leaves those models on ONNX Runtime's own CPU provider. Unsupported platforms retain their existing provider. No provider, model or telemetry download is added.

## One ONNX Runtime, two plugins

A process can load only one ONNX Runtime. Every AI model runs in the app's own one, `resources/libonnxruntime.so` (1.25.1, pinned in `src-tauri/build.rs`), and both accelerators are [plugin execution providers](https://onnxruntime.ai/docs/execution-providers/plugin-ep-libraries.html) of it:

| Plugin         | File in `resources/`                                               | Needs ONNX Runtime | Used for                                                                                                                                |
| -------------- | ------------------------------------------------------------------ | ------------------ | --------------------------------------------------------------------------------------------------------------------------------------- |
| WebGPU 0.6.0   | `libonnxruntime_providers_webgpu.so`                               | 1.24.4 or later    | the image encoder of sky, text and people masks, depth, relight, photo tags, upscaling, NIND denoise, shake reduction on any Vulkan GPU |
| OpenVINO 1.9.0 | `openvino-cpu/runtime/libonnxruntime_providers_openvino_plugin.so` | 1.23.0 or later    | Best, Fast, DeepSharpen, Okeinla on Intel hardware                                                                                      |

Up to 2.6 the packages loaded a separate OpenVINO build of ONNX Runtime 1.24.1, which refuses the WebGPU plugin, so packaged builds never used WebGPU (#858). When you update any of the three, run `check_providers.py`: it loads the real files and runs a small model through each plugin with CPU fallback off.

```sh
python3 rapidroom/openvino/check_providers.py --run /usr/lib/RapidRoom/resources
```

**Processors that are not from Intel.** The OpenVINO plugin registers there but offers no CPU device: it only accepts Intel hardware. OpenVINO itself has no such limit, so on those processors the app calls it without the plugin, through `libopenvino_c.so.2651` (`src-tauri/src/ai/rapidroom_openvino_direct.rs`). That is OpenVINO's own C API and uses the same libraries as the plugin. Only Best, Fast, DeepSharpen and Okeinla on the CPU use it, and only when the plugin offers no CPU device. `RAPIDROOM_OPENVINO_DIRECT=1` forces it on an Intel processor, for tests.

- Same settings as the plugin (up to four threads, one stream), plus f32 precision. Without that, OpenVINO 2026.5.1 calculates in bf16 on processors that have it (Zen 4, Zen 5, Xeons with AMX), and Okeinla's raw output then differs by up to 25 in a range of 2904, against 0.012 or less with f32.
- If a model cannot be loaded, it uses ONNX Runtime's CPU provider. If a run fails or returns invalid values (or a flat tile, for Okeinla), the whole job is repeated once on ONNX Runtime, and denoise stays there until the GPU Acceleration setting changes. The log says so in each case.
- The cache tag is the plugin's (`OpenVINO CPU` and the fingerprint). With f32 the two give the same bits wherever both ran on the same instruction set: AVX2 (Core Ultra 7 258V and EPYC 7763, Best and Fast) and AVX-512 (Xeon 8573C and EPYC 9V74 / 9V45, all four models).
- With GPU Acceleration on, Okeinla still prefers a graphics card: an Intel one through OpenVINO (not tried next to such a processor), else another Vulkan card through WebGPU. Best, Fast and DeepSharpen must not run on WebGPU 0.6.0: on an Arc 140V all three returned black tiles without an error.

Seconds per tile on hosted runners, four threads, best of ten. Same photo, all three on the same machine:

| Processor           | Model       | 2.6 (OpenVINO 2025.4.1) | ONNX Runtime 1.25.1 CPU | OpenVINO directly |
| ------------------- | ----------- | ----------------------- | ----------------------- | ----------------- |
| EPYC 7763 (AVX2)    | Best        | 0.095                   | 0.152                   | 0.094             |
|                     | Fast        | 0.025                   | 0.029                   | 0.025             |
|                     | DeepSharpen | 0.115                   | 0.190                   | 0.114             |
|                     | Okeinla     | 1.04                    | 2.07                    | 1.05              |
| EPYC 9V74 (AVX-512) | Best        | 0.079                   | 0.143                   | 0.078             |
|                     | Fast        | 0.025                   | 0.030                   | 0.025             |
|                     | DeepSharpen | 0.109                   | 0.187                   | 0.109             |
|                     | Okeinla     | 0.89                    | 1.73                    | 0.89              |
| EPYC 9V45 (AVX-512) | Best        | 0.039                   | 0.091                   | 0.039             |
|                     | Fast        | 0.014                   | 0.021                   | 0.014             |
|                     | DeepSharpen | 0.056                   | 0.126                   | 0.058             |
|                     | Okeinla     | 0.47                    | 1.28                    | 0.47              |

Peak memory for Okeinla was 712 MB, against about 1.4 GB on ONNX Runtime and 816 MB in 2.6.

`check_providers.py` accepts a missing OpenVINO device only on such a processor. It also runs a model through the C API on every processor, and its result lists what ran.

The OpenVINO plugin is verified and registered when a denoise model first needs it. ONNX Runtime would then give its CPU device to any session that names no provider, so every CPU session goes through `on_ort_cpu` (`src-tauri/src/rapidroom/runtime.rs`), which names ONNX Runtime's own CPU device. `ort`'s `CPU` execution provider doesn't do that; it only sets the memory arena. The ignored test `cpu_sessions_stay_on_onnx_runtime_after_openvino_is_registered` reads the provider from ONNX Runtime's profile; the hosted agent check runs it.

The source distributions are `onnxruntime-ep-openvino==1.9.0` and, for `libopenvino_c.so.2651` alone, Intel's `openvino==2026.5.1`, whose other libraries are byte for byte the ones in the first. The manifest pins eight original native binaries by size and SHA-256 and preserves their `$ORIGIN` dependency layout; no symlinks are needed. The native payload is **138,408,207 bytes / 131.996 MiB**, plus notices, of which `libopenvino_intel_gpu_plugin.so` is 39,652,905 bytes. Python, NPU, AUTO/HETERO/batch plugins and weights are absent. A Python interpreter is needed only to run the build-time staging tool.

The GPU plugin is Apache-2.0 like the rest of OpenVINO; its oneDNN-for-GPU code and the OpenCL headers it was built with are covered by the oneDNN and runtime notice sets already shipped (the runtime notice lists the OpenCL ICD loader, headers and C++ bindings). The plugin itself is MIT (Intel). The C API library is part of OpenVINO: the wheel it comes from carries the same Apache-2.0 licence and the same three third-party notices, byte for byte, as the ones shipped here. Its licence and third-party notices, the MIT ONNX Runtime licence and the 1.25.1 third-party notices are retained alongside the Apache-2.0 OpenVINO licence and runtime/oneTBB/oneDNN notice sets from [OpenVINO source `ab249a03430353404a8946c3dca889f7a469d78f`](https://github.com/openvinotoolkit/openvino/tree/ab249a03430353404a8946c3dca889f7a469d78f/licensing). The stage tool verifies and copies every notice. Local staging accepts a matching source directory. Official Linux releases also use `rapidroom/fetch-openvino.py`: a build-time-only fetch of the exact PyPI wheels pinned in `source-artifact.json`. The wheels are never installed, imported or executed; only the eight native libraries in the manifest are extracted and checked against the binary manifest. The [provider documentation](https://onnxruntime.ai/docs/execution-providers/OpenVINO-ExecutionProvider.html) describes the device options.

```sh
python3 rapidroom/openvino/test_stage.py
# Official release staging (or supply --wheel, once for each checksum-pinned wheel):
python3 rapidroom/fetch-openvino.py --out src-tauri/resources/openvino-cpu/runtime \
  --appimagetool-out /local/build-tools/appimagetool.AppImage
export APPIMAGETOOL=/local/build-tools/appimagetool.AppImage
python3 rapidroom/stage-openvino.py --source src-tauri/resources/openvino-cpu/runtime --check-staged

# Alternative local source staging, into a NEW output directory:
python rapidroom/stage-openvino.py --source /local/runtime/capi --check
python rapidroom/stage-openvino.py --source /local/runtime/capi \
  --out src-tauri/resources/openvino-cpu/runtime

# Fedora/RHEL: an RPM instead of (or as well as) the .deb; needs rpm-build and cpio
python3 rapidroom/build-linux-packages.py --bundles rpm
sudo dnf install ./src-tauri/target/release/bundle/rpm/RapidRoom-*.x86_64.rpm

# Acquire the shared build lock on a shared machine; use four jobs and no incremental cache.
npm run tauri build -- --no-bundle -- --locked
```

The trip build must stage the complete CPU payload and notices before building or packaging. `build-linux-packages.py` refuses absent/incomplete staging. After Tauri/linuxdeploy finishes, it restores the verified original runtime subtree in DEB, RPM and AppImage: resource copying can flatten symlinks and deployment tools can rewrite ELF bytes, both of which startup correctly rejects. DEB metadata/checksums are regenerated; RPM is repackaged with `rpmbuild` from the restored tree with no strip, debuginfo or build-id links, so every file keeps its bytes, and with its library requirements generated from the binaries; the bundled libraries under `/usr/lib/RapidRoom` neither provide nor require anything; AppImage retains its original Type-2 runtime, rebuilds its SquashFS using a checksum-pinned `appimagetool`, and updates its desktop-integration digest. Signed or update-indexed AppImages are rejected: signing/index generation must happen after finalization. Every finished archive is reopened and all native bytes, manifest, notices and relative aliases are checked before release hashes are generated. `LINUX-PACKAGE-VERIFICATION.json` records the checks alongside release assets. A default-feature build with no staged payload is a functioning stock fallback, not an accelerated trip artifact. Inspect the packaged runtime and verify selection/inference in the built app. The output directory must be new. Stage checks fail before publication on missing/tampered binaries, unsupported ELF headers or escaped aliases; a failed copy cleans only its newly created output. The first denoise independently verifies the embedded binary/notice checksums and exact aliases, then registers the plugin. Missing, invalid or unloadable optional payloads retain the stock ORT CPU path. No global library search path is added.

When the plugin or the C API loads but a model cannot initialize on it, that model uses ONNX Runtime's CPU provider. A build can explicitly omit this integration with Cargo `--no-default-features`.

Best/Fast/DeepSharpen sessions request the OpenVINO CPU device with up to four threads and one stream. Each model's actual provider and core build information enter the sensor cache identity, preventing CPU/accelerated or mixed-fallback results from sharing a cache. Original float16 weights, tensor contracts and Sharpen default remain unchanged. This does not claim that every model graph node executes on OpenVINO.

Before changing a pinned version, validate their original checkpoints, cancellation and initialization, plus fresh-process CPU/provider comparisons, metadata/cache/batch saves, developed before/after panels and end-to-end native timings. Prototype low average numerical error does not establish visual equivalence. All normal source/build/hosted gates and local full60 apply; denoised changes need human approval. The application does not download or install the optional payload. Official Linux packaging obtains it only at build time; local source staging remains available. Neither helper changes the installed daily application or publishes a release. NPU, AUTO and HETERO plugins stay out of the bundle.

## Intel GPU plugin

`libopenvino_intel_gpu_plugin.so` sits next to the CPU plugin in the DEB, RPM and AppImage, verified by SHA-256 like every other file. It links `libOpenCL.so.1`, which the wheel does not contain; `stage-openvino.py` accepts that one system library besides the C/C++ runtime and rejects any other unknown dependency. Both OpenCL parts are **optional**, so a machine without them installs and runs on the CPU:

| Package  | Recommends                            | Suggests                                          |
| -------- | ------------------------------------- | ------------------------------------------------- |
| `.deb`   | `ocl-icd-libopencl1` (the ICD loader) | `intel-opencl-icd` (Intel's compute runtime)      |
| `.rpm`   | `libOpenCL.so.1()(64bit)`             | `intel-opencl`                                    |
| AppImage | none possible                         | none possible: install both from the distribution |

Intel's compute runtime is large (it carries the graphics compiler), so it is only suggested. `package_runtime.py` writes both fields and checks the finished packages. The GPU plugin loads only when a model asks for the GPU; a missing plugin, missing OpenCL, no Intel GPU or a model the GPU cannot compile falls back to the CPU and is remembered for the session.

Who uses the GPU: Okeinla (FP32), when **Settings > Processing > AI > GPU Acceleration** is on (the default). Turning it off keeps every AI model on the CPU. Best, Fast and DeepSharpen stay on the CPU because the iGPU did not help them (see `rapidroom/DENOISE.md`); `TREE_MODELS_ON_GPU` in `ai/tree_denoise.rs` switches them to the GPU (FP16) for another GPU. If a model fails on the GPU while running (driver error, out of memory, nonfinite output), that denoise job is repeated once on the CPU, the failure is logged, and the CPU is used for denoise until the GPU Acceleration setting changes (`ai/device_fallback.rs`). The `binary_fingerprint` and the provider name are part of every denoise cache identity.
