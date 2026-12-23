# Native OpenVINO runtime (CPU, with the Intel GPU plugin) for Linux builds

The `native-openvino` Cargo feature is enabled by default. On **Linux x86_64**, a locally staged, verified ORT 1.24.1 / OpenVINO 2025.4.1 runtime accelerates Best, Fast, DeepSharpen and Okeinla automatically on the CPU, and Okeinla on an Intel GPU through the OpenVINO GPU plugin when the system provides OpenCL and Intel's compute runtime. Missing, invalid or unloadable optional payloads use the stock bundled ORT CPU runtime. Unsupported platforms retain their existing runtime/provider. No provider, model or telemetry download is added.

The source distribution is `onnxruntime-openvino==1.24.1`. The manifest pins nine original native binaries by size and SHA-256, preserves their `$ORIGIN` dependency layout and uses relative aliases instead of duplicated OpenVINO/frontend/TBB files. The unique native payload is **151,259,902 bytes / 144.253 MiB**, plus notices: the 133,101,397-byte CPU runtime and the 18,158,505-byte (17.3 MiB) `libopenvino_intel_gpu_plugin.so`, taken from the same pinned wheel. Python, NPU, AUTO/HETERO plugins and weights are absent from the staged runtime. A Python interpreter is needed only to run the build-time staging tool.

The GPU plugin is Apache-2.0 like the rest of OpenVINO; its oneDNN-for-GPU code and the OpenCL headers it was built with are covered by the oneDNN and runtime notice sets already shipped (the runtime notice lists the OpenCL ICD loader, headers and C++ bindings). The MIT ORT licence and its exact wheel third-party notices are retained alongside the Apache-2.0 OpenVINO licence and runtime/oneTBB/oneDNN notice sets from [OpenVINO source `82bbf0292c5bd490bc25a383e63d6461d3ee05c5`](https://github.com/openvinotoolkit/openvino/tree/82bbf0292c5bd490bc25a383e63d6461d3ee05c5/licensing). The stage tool verifies and copies every notice. Local staging accepts a matching source directory. Official Linux releases also use `rapidroom/fetch-openvino.py`: a build-time-only fetch of the exact PyPI wheel pinned in `source-artifact.json`. The wheel is never installed, imported or executed; only the nine native libraries in the manifest (eight CPU-side files and the Intel GPU plugin) are extracted and checked against the binary manifest. Its CPython 3.13 filename identifies the artifact, not a Python dependency of RapidRoom or of the build host. The [provider documentation](https://onnxruntime.ai/docs/execution-providers/OpenVINO-ExecutionProvider.html) records this runtime pairing and explicit CPU/thread/stream options.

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

The trip build must stage the complete CPU payload and notices before building or packaging. `build-linux-packages.py` refuses absent/incomplete staging. After Tauri/linuxdeploy finishes, it restores the verified original runtime subtree in DEB, RPM and AppImage: resource copying can flatten symlinks and deployment tools can rewrite ELF bytes, both of which startup correctly rejects. DEB metadata/checksums are regenerated; RPM is repackaged with `rpmbuild` from the restored tree with no strip, debuginfo or build-id links, so every file keeps its bytes, and with its library requirements generated from the binaries; the bundled libraries under `/usr/lib/RapidRoom` neither provide nor require anything; AppImage retains its original Type-2 runtime, rebuilds its SquashFS using a checksum-pinned `appimagetool`, and updates its desktop-integration digest. Signed or update-indexed AppImages are rejected: signing/index generation must happen after finalization. Every finished archive is reopened and all native bytes, manifest, notices and relative aliases are checked before release hashes are generated. `LINUX-PACKAGE-VERIFICATION.json` records the checks alongside release assets. A default-feature build with no staged payload is a functioning stock fallback, not an accelerated trip artifact. Inspect the packaged runtime and verify selection/inference in the built app. The output directory must be new. Stage checks fail before publication on missing/tampered binaries, unsupported ELF headers or escaped aliases; a failed copy cleans only its newly created output. Application startup independently verifies the embedded binary/notice checksums and exact aliases, then checks the core C API/version before selecting it. Missing, invalid or unloadable optional payloads retain the stock ORT CPU path. The optional native core handle lives for the process lifetime; no global library search path is added.

When runtime loading succeeds but a provider/model cannot initialize, fallback stays on CPU within that selected ORT core; the process does not switch core versions after ORT initialization. A build can explicitly omit this integration with Cargo `--no-default-features`.

With a selected runtime, only Best/Fast/DeepSharpen sessions explicitly request `OpenVINOExecutionProvider`, CPU, up to four threads and one stream. Session/model initialization failures create an ORT CPU session using the selected core. Each model's actual provider and core build information enter the sensor cache identity, preventing CPU/accelerated or mixed-fallback results from sharing a cache. Original float16 weights, tensor contracts and Sharpen default remain unchanged. This does not claim that every model graph node executes on OpenVINO.

Selecting the optional core also affects the other AI features' runtime, even though their providers are unchanged. Before integration, validate their original checkpoints, cancellation and initialization against the replacement core, plus fresh-process CPU/provider comparisons, metadata/cache/batch saves, developed before/after panels and end-to-end native timings. Prototype low average numerical error does not establish visual equivalence. All normal source/build/hosted gates and local full60 apply; denoised changes need human approval. The application does not download or install the optional payload. Official Linux packaging obtains it only at build time; local source staging remains available. Neither helper changes the installed daily application or publishes a release. NPU, AUTO and HETERO plugins stay out of the bundle.

## Intel GPU plugin

`libopenvino_intel_gpu_plugin.so` sits next to the CPU plugin in the DEB, RPM and AppImage, verified by SHA-256 like every other file. It links `libOpenCL.so.1`, which the wheel does not contain; `stage-openvino.py` accepts that one system library besides the C/C++ runtime and rejects any other unknown dependency. Both OpenCL parts are **optional**, so a machine without them installs and runs on the CPU:

| Package  | Recommends                            | Suggests                                          |
| -------- | ------------------------------------- | ------------------------------------------------- |
| `.deb`   | `ocl-icd-libopencl1` (the ICD loader) | `intel-opencl-icd` (Intel's compute runtime)      |
| `.rpm`   | `libOpenCL.so.1()(64bit)`             | `intel-opencl`                                    |
| AppImage | none possible                         | none possible: install both from the distribution |

Intel's compute runtime is large (it carries the graphics compiler), so it is only suggested. `package_runtime.py` writes both fields and checks the finished packages. The GPU plugin loads only when a model asks for the GPU; a missing plugin, missing OpenCL, no Intel GPU or a model the GPU cannot compile falls back to the CPU and is remembered for the session.

Who uses the GPU: Okeinla (FP32), when **Settings > Processing > AI > GPU Acceleration** is on (the default). Turning it off keeps every AI model on the CPU. Best, Fast and DeepSharpen stay on the CPU because the iGPU did not help them (see `rapidroom/DENOISE.md`); `TREE_MODELS_ON_GPU` in `ai/tree_denoise.rs` switches them to the GPU (FP16) for another GPU. If a model fails on the GPU while running (driver error, out of memory, nonfinite output), that denoise job is repeated once on the CPU, the failure is logged, and the CPU is used for denoise until the GPU Acceleration setting changes (`ai/device_fallback.rs`). The `binary_fingerprint` is unchanged: the CPU libraries are byte-identical, and a GPU session has its own provider name in every cache identity.
