# AI raw denoise

Issue #91 makes AI raw denoise the main Denoise dialog path. Best uses TreeNetDenoise; Fast uses TreeNetDenoiseSuperLight. Sharpen is independent and defaults on, adding DeepSharpen after either model. Existing NIND, BM3D and Apple RAW 9 remain under More methods. Quick luminance/chroma reduction remains opt-in under a collapsed basic section; existing saved adjustment values are preserved.

## Source and licence check (2026-10-04)

[RawForge](https://github.com/rymuelle/RawForge/blob/79f17700c29765b28a4cf5bd1b6d90bc7e3eb7f2/LICENSE) declares MIT, copyright 2025 rymuelle. The Rust implementation adapts the RawForge 0.2.4 preprocessing/model contracts, RawHandler 0.2.2 colour conversion (MIT, same author), and blended-tiling-numpy's overlap scheme (MIT, copyright 2022 ProGamerGov). Malvar preprocessing follows colour-demosaicing (BSD-3-Clause, Colour Developers). Notices are retained in `src-tauri/resources/raw-denoise-licenses/` and included in the existing Tauri resource bundle.

The author publishes the weights in [RawForge's onnx_v1.0.0 release](https://github.com/rymuelle/RawForge/releases/tag/onnx_v1.0.0), under the MIT project's release channel. That release has no separate per-checkpoint licence file or model card; this is a repository-level licence statement, not an independently stated model grant. No weights are bundled, mirrored or re-licensed by RapidRoom. First use downloads directly from the author's release and verifies its published SHA-256. RawForge credits RawNIND and NAFNet for training; their datasets are not redistributed here.

| Preset/stage | Asset                             |    Bytes | SHA-256                                                          |
| ------------ | --------------------------------- | -------: | ---------------------------------------------------------------- |
| Best         | ShadowWeightedL1.onnx             | 10073980 | 76a07047a33dba3fa27330cec483b43bb57ecb1c1f10db8d979355ce110e34c9 |
| Fast         | ShadowWeightedL1_super_light.onnx |   835451 | 1684f549fec52812ffacc3020bfd61c5fde610e77460fcc03b2a7003f61e60dd |
| Sharpen      | Deblur_deep_24.onnx               |  9961220 | 4b714af59026352990f5cc1b84af5dc01cf4a66abd0b5f8d845b0c43d99511a7 |

The assets match those used in the maintainer's local blind reviews. Those private photographs and crops are never bundled or uploaded. Downloading models sends an ordinary request to GitHub and its release CDN; no image bytes, paths, metadata or ratings leave the machine.

Before disconnected use, follow [local model preparation](OFFLINE-MODELS.md) to
check or fill a cache from verified local files and rehearse a fresh offline launch.

## Implementation contract

Use RapidRoom's existing ONNX Runtime, CPU execution (up to four threads per session) and float16 model inputs. Condition on the original ISO divided by 6400 (capped at 65535 before division). Bayer normalization/colour conversion and Malvar interpolation precede inference; no tone curve, editor exposure or white-balance adjustment is baked into model inputs. The optional sharpen stage consumes the first model's output. Map the result back to the original CFA before the normal RAW development path, preserving source metadata, crop and orientation.

Cache identity includes source content, model hashes, preset, sharpening, sensor geometry/calibration, CPU thread count and pipeline version. A raw that the camera exposed darker to save highlights (Auto Lighting Optimizer, Active D-Lighting, DR200 and the like) also counts that amount, and its DNG carries it in `DNGPrivateData`, because the maker notes are not copied (#1189). Outside the cache each copy gets the camera's preview and, next to it, the camera match of its original (`decode/rapidroom_copied_match.rs`, #1231): fitted again to the copy it came out different, because blown-out pixels are smoothed there and no longer left out of the fit. Cache publication is atomic, corrupt entries are discarded, and cancellation checks precede publication and preview/result storage. Save writes the cached CFA as a DNG (including in batch mode); opening it uses the normal RAW editor. Changing editor adjustments does not rerun inference. Older methods keep their existing TIFF/PNG outputs. Since #1186 BM3D from the dialog saves a raw as a linear DNG in camera colours (`decode/rapidroom_linear_copy.rs`), so edits work on the copy as on the original; raws without known three-colour camera data keep the TIFF. The private cache is bounded at 2 GiB in the app cache directory (`raw-denoise`), evicting older completed entries. Default rendering bypasses this entire opt-in path.

The first implementation supports three-colour Bayer RAWs at least 256 pixels per side with compatible black/white levels, a usable daylight camera matrix and ISO metadata. Repeating black levels with an odd active-area shift are rejected when the pinned DNG reader could not preserve their phase. X-Trans, monochrome, linear DNG and non-Bayer reduced-resolution RAWs use More methods. Camera matrices come from RapidRoom’s pinned rawler camera database or embedded RAW metadata; this is not a claim of pixel identity with RawForge/LibRaw.

## Validation and human checks

Numerical Bayer/Malvar/tiling fixtures cover all four Bayer phases and irregular last tiles. DNG roundtrips cover CFA, active/default crop, black/white levels and orientation. Cache corruption, batch cancellation and stale job-ID protection have automated coverage. Local probes ran all three real checkpoints with the shipped ONNX Runtime 1.22 CPU library and verified cancellation before the second tile.

All four combinations ran on a local Sony A7C II (ILCE-7CM2), ISO 12800, 7040 × 4688 sensor buffer. Each output remained a finite Float32 CFA DNG with the source dimensions, active/default crop, black/white levels, white balance, ISO, camera identity and orientation. Each cache hit bypassed inference; changing the preset or Sharpen option missed the cache.

| Preset | Sharpen | Sensor stage | Cache hit |
| ------ | ------- | -----------: | --------: |
| Best   | On      |      399.8 s |   0.081 s |
| Best   | Off     |      193.5 s |   0.091 s |
| Fast   | On      |      271.6 s |   0.100 s |
| Fast   | Off     |       63.7 s |   0.083 s |

These are single local runs before the DNG write-buffer fix, in the optimized Rust test profile with four CPU threads per session. They include decoding, preprocessing, tiled inference, CFA restoration and cache publication, but exclude model initialization, source-file reading and developed previews. They are not end-to-end dialog timings or a quality-equivalence claim. The earlier private RawForge review used OpenVINO CPU and is not an interchangeable runtime benchmark.

The pinned DNG writer emits Float32 samples individually. A 1 MiB buffer reduced a standalone 33 MP DNG rewrite from 27.45 s to 0.134 s, with identical bytes and checksum; the implementation now buffers those writes and flushes before syncing the file. This changes neither model precision nor the Sharpen default. Provider/precision acceleration remains a separate investigation.

A full Fast + Sharpen check after that fix took 236.4 s (cache hit 0.088 s), with the same sensor/metadata/cache assertions passing. Timings remain single runs; the standalone byte-identical rewrite isolates the buffering improvement from run-to-run inference variation.

Before merge, also require fmt, strict Clippy, library tests, Vitest, generated status checks, a locked release build and the 60-image default regression. Final evidence belongs in the PR.

Human check: Best/Fast selection, Sharpen checkbox, first-use download, before/after preview and saved DNGs at fit and 100%, closing/cancelling then reopening on another photo, batch cancellation, saving/opening a denoised result, and the collapsed basic sliders including existing non-zero sidecars. Full-frame/phone-size sharpening preference and focus-aware denoise remain separate follow-ups.

## Legacy NIND encoding and neutral saves (#28)

The original RGB NIND inference driver loads 8/16-bit RGB files and scales them to floats without removing their file encoding: [primary source loader at 272428e60ef8a0a281135db0c39a4a04af802e6b](https://github.com/trougnouf/nind-denoise/blob/272428e60ef8a0a281135db0c39a4a04af802e6b/src/common/libs/np_imgops.py). RapidRoom develops RAW input through the same default GPU RAW renderer used for the original photo, including its basic display curve or configured RAW tonemapper. That encoded 16-bit RGB view is supplied to legacy NIND; ordinary RGB inputs are already encoded and pass through once. The model does not receive a separate approximation of the RAW display curve, and the saved TIFF does not skip the source's RAW look. The legacy model view is then bounded to [0, 1], matching the original integer-file loader; negative/HDR highlights outside that range are clipped only in this view. Nonfinite inputs are refused. The original file, sensor data and other denoise methods are unchanged; legacy NIND TIFF output does not preserve scene-linear HDR range. This follows the original RGB inference contract, rather than treating this RGB model as a RAW denoiser. The converted ONNX checkpoint's published hash identifies our existing artifact; it has no separate training-transfer model card, so original-driver correspondence is not independent checkpoint provenance or a universal quality claim.

The legacy NIND result is already an encoded RGB image. It is saved directly as a neutral TIFF/PNG, without the previous fixed gamma 2.38/contrast 1.28 display curve. Its preview compares it against the same default-developed encoded original; Best/Fast, BM3D and Apple RAW 9 keep their existing contracts. This default RAW look is baked into the RGB model view; scene-linear HDR latitude is not retained. GPU development failure is reported before inference rather than silently supplying linear samples. The existing save path still copies edit sidecars; a baked RGB result does not regain sensor RAW latitude or automatically reproduce every RAW-only camera adjustment.

All legacy quality settings now retain context: Faster has a 12-pixel halo/24-pixel overlap, Balanced has 28/32, and Higher quality has 64/64, with the existing 504-pixel model input. The larger retained border rejection costs extra tiles; quality/timing evidence belongs in the PR. The dependent #172 implementation below supplies normalized seam geometry, float32 accumulation and whole-image colour restoration in the encoded NIND input domain. These changes affect selected legacy NIND processing only; untouched photo exports do not invoke it.

### Faster NIND inference (#802)

`src-tauri/src/ai/onnx_rewrite.rs` replaces the model's `ConvTranspose` layers with `Conv` (and, on WebGPU, `Conv` plus `DepthToSpace`) in memory when the session is created. The model file and its hash stay the same. It is by elhigu, from the open upstream pull request `CyberTimon/RapidRAW#2301`. WebGPU output is identical to the original model's; CPU output differs by float rounding, at most 6e-7. The cache tag `nind-v7` stays on purpose, although a cached result can come from either version: the cache rounds each value to a half float with 7 mantissa bits, so a value next to a rounding border can land one step apart, which is not visible, while a new tag would make every photo denoise again for minutes. If ONNX Runtime refuses a rewritten model, the original file is opened instead. The module comment has timings and lists what is left alone.

## Seam and colour follow-up (#172, partial)

Best/Fast and legacy NIND now move overhanging final tiles back to the image edge, feather each actual overlap with a raised cosine, normalize the separable weights and accumulate in float32. The unchanged float16 Best/Fast graphs still receive float16 tensors; conversion occurs after accumulation, never per weighted contribution. Whole-image five-level à trous B3-spline restoration replaces the model's low frequencies with the original's after the complete denoise/sharpen chain. Legacy NIND uses its encoded input as the reference. Best/Fast use the unclamped camera-RGB (Rec2020) demosaic, not the [0, 1]-clamped model input, and the CFA write no longer clamps below black, so noise below black and channels above the model's range keep their means (#660). Pixels above 1 or under -0.04 in any channel (measured on a 5x5 mean of the original, over the neighbours within 0.1 of the pixel in the model's result and within 0.6 of it in the original), and the 2 pixels around them, take that mean instead and stay out of the low-frequency step, so lamps and saturated lights neither glow over the dark pixels around them nor lose their own light (#1204). Best/Fast retains the existing editable sensor DNG save contract and uses a new pipeline cache identity. NIND no longer clips individual contributions; final image encoders bound their representable range. NIND rejects malformed or nonfinite graph outputs. Cancellation is checked during wavelet passes before publication.

The pure Rust star-field control checks faint peaks and aperture flux near tile intersections and irregular image edges. It validates stitching only: learned-model faint-star survival, PSF spread and colour need measured real-night before/after evidence and human review. No Lightroom equivalence is claimed.

The AutoShade noise-aware recipe remains deferred: its generalized Anscombe transform and 71% grain-return calibration were measured for its separate fine-tuned weights, which issue #172 excludes. TreeNet's fixed ISO-conditioned linear-RGB tensors cannot be replaced with that transformed input without validating a new model contract. Post-demosaic luminance return needs both source and denoised developed images; baking it into the CFA can create colour speckle and cannot preserve our current sensor-DNG save semantics. A future explicit grain setting therefore needs a renderer/cache/save design and per-model calibration, rather than copying the 71% constant. No AutoShade weights or code are included in this patch.

CalibRaw's scalar per-tile mean gain matching was inspected and deliberately left out: a local object or model-dependent bias changes tile means and can introduce exposure steps between overlapping tiles. Colour correction is performed once over the assembled image.

## Okeinla 1.1 (#627, optional)

Okeinla 1.1 is a NAFNet fine-tuned from RawNIND on 106 Sony A7C II scenes by Ayéda Okambawa. It denoises and demosaics a Bayer mosaic in one pass. The weights are GPL-3.0-only (author-declared), the NAFNet architecture notice is MIT, and the RawNIND and Okeinla training data are CC BY-SA 4.0. Notices: `src-tauri/resources/raw-denoise-licenses/Okeinla-GPL-3.0.txt` and `NAFNet-MIT.txt`. The training data is not redistributed and no weights are bundled.

| Asset                          | Source                                                                                                        |     Bytes | SHA-256                                                          |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------- | --------: | ---------------------------------------------------------------- |
| `okeinla-1.1-model_bayer.onnx` | `onnx/model_bayer.onnx` at Hugging Face `AyedaOk/okeinla` revision `699e832c7af22515b7d746b23ad2fce9c678608d` | 117179233 | 7ea8dc9e562eb554e11ad808f551bdc8989258e222bb3846c23d21ce8acf9543 |

**Network and consent.** Nothing is downloaded until the person picks Okeinla in the Denoise dialog and ticks the box that says it fetches about 117 MB from Hugging Face. The backend refuses the download unless the dialog passes that consent (`allowModelDownload`); the queue and the CLI never download and ask for the model to be installed first. The request goes to the immutable revision URL above; the file's size and SHA-256 are checked before it is used. No image data, paths or metadata leave the machine. Offline: the error says the model could not be fetched and points to the offline cache, where the model is an optional entry (`rapidroom/OFFLINE-MODELS.md`).

**Contract** (`rawnind-bayer-v1`, from the model's `onnx/model.json` and Okeinla's `benchmark/benchmark.py` at `8ce1e395`): the aligned active area, black/white normalised per CFA position, no white balance and no ISO, packed as R, G1, G2, B planes; `[1, 4, 512, 512]` float32 tiles; output `[1, 3, 1024, 1024]` linear camera RGB. Tiles overlap by 64 packed pixels and use the same raised-cosine weights as Best/Fast (`denoise_quality::Axis`, applied at the output scale). An image smaller than one tile is mirror-padded. FP32 only: the probe saw NaN from the RawNIND family in FP16 on the GPU.

**Per-tile fit.** The raw output has an arbitrary scale (about −1/4400, negative) and a small offset per channel, so each tile is fitted back to its own source. The adapter fits one gain on samples with `0.001 < source < 0.999`. Selecting on the noisy source near black drops the negative half of the shadow noise, so the gain comes out too large and deep shadows are lifted; a gain alone also can't absorb the model's offset. RapidRoom fits one shared gain plus one offset per CFA channel, by least squares on every unclipped sample (`source < 0.999`, negative values included). Measured on four of the maintainer's high-ISO A7C II frames (crop means against the raw channel means, percent R G B; private frames, numbers only):

| Crop                            | Adapter fit (gain, `> 0.001`) | Gain on all unclipped | Gain + channel offsets (used) |
| ------------------------------- | ----------------------------- | --------------------- | ----------------------------- |
| ISO 16000 dark sky              | +8.7 +7.0 +4.8                | +1.6 +0.0 −2.0        | +0.2 −0.4 −1.3                |
| ISO 16000 dark foliage          | +2.8 +1.3 +2.4                | +1.7 +0.2 +1.3        | +0.7 +0.3 +0.4                |
| ISO 20000 dark glass            | +19.3 +20.1 +15.5             | −0.4 +0.3 −3.5        | −0.7 −1.0 +0.6                |
| ISO 20000 window frames         | +26.3 +25.6 +27.5             | +23.1 +22.5 +24.4     | −1.5 −4.4 −2.8                |
| ISO 8000 smooth sky             | +3.1 +0.5 +0.5                | +2.3 −0.3 −0.3        | −0.2 −0.3 −0.3                |
| ISO 8000 shadow under beam      | +3.6 +1.1 +2.1                | +3.5 +1.0 +2.1        | −3.2 +0.6 +0.7                |
| ISO 6400 moss shadows           | +0.4 +0.1 −0.1                | +0.3 +0.0 −0.1        | −0.1 +0.1 −0.3                |
| ISO 20000 light string (bright) | −1.8 +2.1 +1.3                | −1.8 +2.0 +1.3        | −3.5 −1.2 −3.8                |
| ISO 8000 moon (near clip)       | −11.0 −0.9 −9.6               | −11.0 −0.9 −9.6       | −9.2 +0.3 −8.7                |

The high-pass residual (a noise proxy) of the fitted output stayed within 0.84-1.05 of the adapter fit in all 16 crops, so the fit does not add noise. Bright crops move by a few percent either way; the moon's red/blue loss near clipping is the model's and remains. The script and all 16 crops' numbers are kept with the probe (`shadow_fit.py`, outside the repository, since the frames are private).

**Output.** A LinearRaw DNG (`PhotometricInterpretation` 34892, three 16-bit float samples with Deflate and the floating-point predictor, DNG 1.4; `BlackLevel` 0, `WhiteLevel` 1, which is rawler's own scaled form) of the aligned active area, with the source's Make/Model/UniqueCameraModel, colour matrices and calibration illuminants, `AsShotNeutral`, orientation, crop (moved by the alignment offset) and EXIF, written by the same DNG writer and named like other denoise DNGs. Half floats keep the relative error under 0.05%, well below the model's own error, and cut the 24 MP R50 file from 290 MB (Float32, uncompressed) to about 82 MB. Best and Fast still write uncompressed sensor DNGs, byte for byte as before. DNG opcode lists of the source are not carried over, since they address the sensor layout. A source with an OpcodeList2 (a phone's lens-shading gain map) is refused with a message pointing to Best or Fast, which keep the list; otherwise its corners would come out shaded. The editor opens it as a normal RAW, so white balance and other RAW edits keep working; it is not a CFA file, so Best/Fast can't be run on it again. No whole-image colour restoration is applied: the per-tile fit keeps the model's own low frequencies.

**Device.** On Linux x86_64 with the staged OpenVINO runtime, Okeinla uses OpenVINO on the GPU in FP32 when GPU Acceleration is on in Settings and the GPU plugin (`libopenvino_intel_gpu_plugin.so`) sits next to the runtime. OpenVINO supports Intel hardware only, so on a computer with another processor Okeinla uses the graphics card through WebGPU instead. Otherwise it uses the same OpenVINO CPU / ONNX Runtime CPU choice as Best/Fast: OpenVINO through its ONNX Runtime plugin on an Intel processor, OpenVINO called directly on any other (the plugin refuses those), and ONNX Runtime's own CPU provider if OpenVINO is missing or fails. Best, Fast and DeepSharpen stay on the CPU (see the GPU timings below); the code path for them is kept behind `TREE_MODELS_ON_GPU`. The Linux packages ship the plugin (see `rapidroom/openvino/README.md`); it needs the system's OpenCL loader and Intel's compute runtime, which are optional dependencies. If the GPU cannot compile a model, or a job fails on the GPU while running (driver error, out of memory, a nonfinite output), the job is repeated once on the CPU and the CPU is used for denoise until the GPU Acceleration setting changes (`ai/device_fallback.rs`). Errors that are not the GPU's (an unsupported file, a cancel) are not retried. The provider is part of the cache identity, with the model hash and pipeline version, so GPU and CPU results never share a cache entry.

**Timings** (laptop: Intel Core Ultra 7 258V, Arc 140V iGPU; other agents were using the machine, single runs). Through `rapidroom denoise` on the 24 MP CC0 Canon R50 ISO 32000 corpus frame: Okeinla 56 s wall on OpenVINO CPU, Best 127 s on CPU (main build). The #627 probe measured a 33 MP A7C II frame at about 23 s with OpenVINO GPU FP32 and 54 s on CPU (Python, same model). The ignored Rust smoke test (`okeinla_denoise::tests::real_model_crop_smoke`) runs a 1200 × 900 crop (two tiles) of that frame in 0.59 s with OpenVINO GPU FP32 (the onnxruntime-openvino 1.24.1 wheel used at the time) and 2.44 s on ONNX Runtime CPU, with finite output and channel means within 5% of the source. Before/after crops: `rapidroom/validation/627-okeinla/`.

**GPU against CPU** (same laptop, `rapidroom denoise` with an agent build of #704, runtime with the GPU plugin, other agents loading the machine, so single runs vary; whole-run wall time including decode, DNG write and model load, one CC0 corpus raw per row):

| Raw               | Method  | iGPU (OpenVINO GPU) | CPU (OpenVINO CPU) |
| ----------------- | ------- | ------------------- | ------------------ |
| Canon R50 24 MP   | Okeinla | 21 s, 22 s          | 42 s, 44 s         |
| Canon R50 24 MP   | Best    | 82 s, 70 s          | 96 s, 53 s         |
| Canon R50 24 MP   | Fast    | 50 s, 62 s, 51 s    | 28 s, 17 s         |
| Sony A7C II 15 MP | Okeinla | 16 s                | 31 s               |
| Sony A7C II 15 MP | Best    | 61 s                | 59 s               |
| Sony A7C II 15 MP | Fast    | 43 s                | 18 s               |

Okeinla is about twice as fast on the iGPU. Best is no faster and Fast is 2-3 times slower, so those two stay on the CPU. Pixels: the Okeinla DNG from the GPU differs from the CPU one by at most 0.05% of white (mean 0.0008 of 16383 codes); a Best DNG run on the GPU in FP16 differed by at most 0.15% of white (mean 0.005%), which is why changing Best's device would be a rendering change.

**Limits.** Trained and benchmarked on one camera (A7C II). Bayer RGB only, like Best/Fast. No sharpen stage and no strength control.
