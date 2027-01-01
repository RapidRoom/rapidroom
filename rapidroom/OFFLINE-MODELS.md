# Prepare local AI models before travel

RapidRoom can use cached local models without a connection. Prepare them while
you still have internet access, then rehearse with your installed app. This guide
covers Linux; it does not implement the proposed application Offline mode (#261).
Startup release checks can still attempt a connection. Remote assistants, Cloud,
community downloads, and online maps require their own connections.

## Collect a compatible model cache

While connected, use the features you need in RapidRoom so their usual model
downloads finish. Alternatively, obtain a trusted copy of a compatible cache from
another installation. Keep the original filenames and respect each model's
licence. This helper does not obtain or distribute weights.

The included [registry](models/offline-registry.json) lists the model files the
Linux app downloads: 36 files, 6,102,727,384 bytes (about 5.68 GiB) in all.

A check needs these, about 2 GiB:

| Feature                     | Files                                                  |
| --------------------------- | ------------------------------------------------------ |
| Subject mask                | SAM ViT-B encoder and decoder                          |
| Foreground mask             | BiRefNet                                               |
| Sky, text and face masks    | EfficientSAM3, two prompt files, MediaPipe (two files) |
| Depth mask                  | Depth Anything V2 Small                                |
| Keywords and library search | CLIP model and tokenizer (also used by text masks)     |
| Remove                      | LaMa                                                   |
| Relight and Ken Burns depth | Depth Anything 3                                       |
| RapidRes upscaling          | SPAN                                                   |
| Shake Reduction             | FFTformer, at least one of its two files               |
| Denoise                     | NIND, Fast, Best, Sharpen                              |

The rest are marked `"optional": true`. A missing optional file does not make a
check fail, and `--prepare` copies it only when the source directory has it. If
you need one of these features offline, look for its files in the check output:

| Optional feature      | Files                   | Size     |
| --------------------- | ----------------------- | -------- |
| AI Object Removal     | `osor-sdxl/`            | 2.55 GiB |
| Video captions        | `parakeet-tdt-0.6b-v3/` | 640 MiB  |
| Voice separation      | `deepfilternet3/`       | 8 MiB    |
| Instrument separation | `htdemucs/`             | 163 MiB  |
| Okeinla denoise       | one file                | 112 MiB  |
| Fast erase on the GPU | `lama_rapidraw.onnx`    | 195 MiB  |

Shake Reduction uses the 16-bit file (`…_fp16_v2.onnx`) when AI GPU acceleration
is on and the graphics card supports it, and the other one otherwise, including
after the GPU has failed. The app downloads only the one it needs; keep both if
you can.

Fast erase (Remove) uses `lama_rapidraw.onnx` when AI GPU acceleration is on and
the graphics card can run it, and `lama_fp16.onnx` on the processor. Without the
first file, erasing still works offline, on the processor.

A `--source-dir` must use the same subfolders as a model cache. The AI Object
Removal models download the first time you use it with both it and AI GPU
acceleration turned on in Settings, and Okeinla after you agree in the Denoise
dialog, so use them once while connected. You can also copy
`okeinla-1.1-model_bayer.onnx` (the `onnx/model_bayer.onnx` file of the pinned
Hugging Face revision, renamed) into the cache with `--prepare`.

Every checksum except the tokenizer's is one the application itself checks. The
tokenizer checksum records the file the application downloaded when the list was
made; the application checks only that it exists. A test
([offline-registry.test.mjs](offline-registry.test.mjs)) fails when the
application's file names or checksums and this list differ. A mismatch in your
cache needs investigation: do not replace registry hashes merely to make a check
pass. Model updates may require the registry from your app's version. The
registry contains no runtime libraries; install a working RapidRoom build before
leaving.

## Check, then explicitly prepare missing files

From a RapidRoom source checkout, use Python 3.11 or newer. No Python packages are
required. The script and adjacent `models/offline-registry.json` can also be kept
together outside the checkout.

```sh
python3 rapidroom/prepare-offline-models.py --check
```

With no mode argument, the script also checks only. Its default destination is
`$XDG_DATA_HOME/io.github.CyberTimon.RapidRAW/models`, or
`~/.local/share/io.github.CyberTimon.RapidRAW/models` when `XDG_DATA_HOME` is unset.
Use `--cache` to check the cache of the installation/profile you will actually
use. Checking never creates the cache or changes its contents.

To fill missing entries from a local directory, close RapidRoom first, then run:

```sh
python3 rapidroom/prepare-offline-models.py --prepare \
  --source-dir /path/to/trusted-models
python3 rapidroom/prepare-offline-models.py --check
```

Use the same `--cache /path/to/models` on both commands for a custom destination.
`--registry /path/to/registry.json` selects another trusted registry. Preparation
verifies all needed sources before copying, leaves valid existing files intact,
refuses corrupt existing entries and symlinked files/cache directories, and
publishes regular files atomically without replacing existing destinations. It
requires space for missing files plus 1 GiB spare. After a failed or interrupted
copy, successfully published files remain usable; rerun the check and preparation.
An abrupt interruption can leave a `.rapidroom-offline-*` temporary file: remove
only those abandoned temporary files after all preparation processes have exited.

Output is JSON with each file's `verified`, `missing`, or `invalid` status and a
list of files copied by this invocation. Exit status 0 means every registered file
verified, 1 means not ready or an I/O/registry error, and 2 means invalid command
arguments. No network request is made by the helper. It never deletes or repairs
an invalid entry: inspect/back up that file yourself before retrying.

## Rehearse before departure

1. Check the actual destination cache and keep its successful JSON output.
2. Disconnect networking and start a **fresh** instance of the installed app.
3. On a disposable copy of a photo, exercise each feature you need: the Sky,
   Foreground, Subject, Text, Face and Depth masks, Remove, Keywords, Relight,
   RapidRes, Shake Reduction and your chosen denoise methods. Keywords must be
   enabled if you plan to use them.
4. Confirm actual results, then export and reopen a result. Check that previews,
   originals, edits and outputs are on local storage available for your trip.
5. If a feature fails, reconnect and resolve it before departure; a successful
   file check alone does not prove runtime compatibility or inference success.

An installed Linux build was rehearsed on 2026-10-16 with the models of that
time: seven GUI model paths plus Fast, Best+Sharpen and NIND CLI runs completed
with outbound networking blocked. Several models have changed since, and the
current list has not been rehearsed.
