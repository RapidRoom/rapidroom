# Native OpenVINO runtime (CPU, with the Intel GPU plugin) for Linux builds

The `native-openvino` Cargo feature is enabled by default. On **Linux x86_64**, the locally staged, verified OpenVINO 2026.5.1 plugin accelerates Best, Fast, DeepSharpen and Okeinla on Intel processors, and Okeinla on an Intel GPU when the system provides OpenCL and Intel's compute runtime. A missing, invalid or unloadable payload leaves those models on ONNX Runtime's own CPU provider. Unsupported platforms retain their existing provider. No provider, model or telemetry download is added.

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

**Processors that are not from Intel.** The OpenVINO plugin registers there but offers no CPU device: it only accepts Intel hardware. The provider that was built into ONNX Runtime 1.24.1 did run on AMD processors. With GPU Acceleration on, Okeinla uses an Intel graphics card through OpenVINO if there is one (not tried next to such a processor), else another Vulkan card through WebGPU; Best, Fast and DeepSharpen, and Okeinla otherwise, use ONNX Runtime's CPU provider. Best, Fast and DeepSharpen must not run on WebGPU 0.6.0: on an Arc 140V all three returned black tiles without an error. Okeinla took 0.52 s per tile there and differed from the CPU by at most 0.002 in a range of 1600. Seconds per tile on hosted runners, four threads:

| Model   | EPYC 7763, before | EPYC 7763, now | EPYC 9V45, before | EPYC 9V45, now |
| ------- | ----------------- | -------------- | ----------------- | -------------- |
| Fast    | 0.025             | 0.032-0.046    | 0.017-0.024       | 0.026          |
| Best    | 0.092             | 0.155          | 0.045             | 0.106-0.121    |
| Okeinla | 1.00              | 2.0            | 0.51-0.55         | 1.34-1.39      |

`check_providers.py` accepts a missing OpenVINO device only on such a processor, and its result lists the plugins that ran a model.

The OpenVINO plugin is verified and registered when a denoise model first needs it. ONNX Runtime would then give its CPU device to any session that names no provider, so every CPU session goes through `on_ort_cpu` (`src-tauri/src/rapidroom/runtime.rs`), which names ONNX Runtime's own CPU device. `ort`'s `CPU` execution provider doesn't do that; it only sets the memory arena. The ignored test `cpu_sessions_stay_on_onnx_runtime_after_openvino_is_registered` reads the provider from ONNX Runtime's profile; the hosted agent check runs it.

The source distribution is `onnxruntime-ep-openvino==1.9.0`. The manifest pins seven original native binaries by size and SHA-256 and preserves their `$ORIGIN` dependency layout; no symlinks are needed. The native payload is **138,030,662 bytes / 131.636 MiB**, plus notices, of which `libopenvino_intel_gpu_plugin.so` is 39,652,905 bytes. Python, NPU, AUTO/HETERO/batch plugins and weights are absent. A Python interpreter is needed only to run the build-time staging tool.

The GPU plugin is Apache-2.0 like the rest of OpenVINO; its oneDNN-for-GPU code and the OpenCL headers it was built with are covered by the oneDNN and runtime notice sets already shipped (the runtime notice lists the OpenCL ICD loader, headers and C++ bindings). The plugin itself is MIT (Intel). Its licence and third-party notices, the MIT ONNX Runtime licence and the 1.25.1 third-party notices are retained alongside the Apache-2.0 OpenVINO licence and runtime/oneTBB/oneDNN notice sets from [OpenVINO source `ab249a03430353404a8946c3dca889f7a469d78f`](https://github.com/openvinotoolkit/openvino/tree/ab249a03430353404a8946c3dca889f7a469d78f/licensing). The stage tool verifies and copies every notice. Local staging accepts a matching source directory. Official Linux releases also use `rapidroom/fetch-openvino.py`: a build-time-only fetch of the exact PyPI wheel pinned in `source-artifact.json`. The wheel is never installed, imported or executed; only the seven native libraries in the manifest are extracted and checked against the binary manifest. The [provider documentation](https://onnxruntime.ai/docs/execution-providers/OpenVINO-ExecutionProvider.html) describes the device options.

```sh
python3 rapidroom/openvino/test_stage.py
# Official release staging (or supply --wheel with the same checksum-pinned wheel):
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

When the plugin loads but a model cannot initialize on it, that model uses ONNX Runtime's CPU provider. A build can explicitly omit this integration with Cargo `--no-default-features`.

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
