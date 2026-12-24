# Print phase 1: ICC export and soft proof

This is the scoped first phase of #122. The [original design](README.md) is still the plan for later work. The maintainer approved this phase on 2026-12-01, when #337 was re-ported onto the restructured code. Both controls start **off**. Without a chosen profile, rendering and export do not change.

## Chosen-profile export

In Export → Output colour profile, choose a local `.icc` or `.icm` file, then turn the conversion on. Relative colorimetric is the default intent and black point compensation is on by default. Perceptual is optional; for profiles without perceptual tables, LittleCMS falls back to colorimetric behaviour.

- **Formats:** JPEG, PNG and TIFF, with RGB output, display or colour-space profiles. CMYK profiles, other formats, HDR output and original-file exports are refused before anything is written.
- **Pipeline:** the conversion runs on the final pixels, after geometry, resize, border, padding, watermark and output sharpening. Its source is the export's own colour space, so a ProPhoto or Rec.2020 export reaches the printer profile without first being clipped to sRGB. A chosen profile renders at 16 bits before format quantization; PNG keeps 16 bits and alpha.
- **Embedding:** the exact bytes of the converting profile are embedded, also with Keep Metadata off and with TIFF resolution tags. With metadata kept, EXIF ColorSpace is set to uncalibrated (0xFFFF) instead of sRGB.
- **Scope of the selection:** it lasts for the Export panel session. It is not saved in recipes, and choosing a recipe turns it off. It is independent of the soft proof.
- **Reopening:** RapidRoom treats non-RAW inputs as sRGB, so check a converted file in an ICC-aware viewer, not by reopening it here. Input ICC conversion is outside this phase.

Headless (paths are illustrative):

```sh
rapidroom export input.dng --output converted.tiff --format tiff --tiff-bit-depth 16 --icc-profile output-rgb.icc --icc-intent relative
rapidroom export input.dng --output converted.png --format png --icc-profile output-rgb.icc --icc-intent perceptual --no-icc-bpc
```

## Soft proof (Linux)

Use the printer button in the editor toolbar. Choose an RGB or CMYK **output-class** printer/paper profile, then turn on Preview printer/paper colours. LittleCMS proofs sRGB → printer/paper → sRGB, with relative or perceptual intent and optional BPC. The user guide is [SOFT-PROOFING.md](../../docs/SOFT-PROOFING.md).

- **Display:** the display is assumed to be sRGB. While the proof is on, previews use the CPU readback path instead of the wgpu display surface, so a display colour mode or monitor ICC profile set in Settings does not apply to the proof. There is no calibrated-monitor or physical-print accuracy claim.
- **View state only:** the proof never enters adjustments, sidecars, Undo, recipes or exported pixels. It travels with each preview request, including the uncropped Crop preview. A late frame rendered for a different proof setting is dropped. Proof frames stay out of the photo-preview cache and the viewer window.
- **Overlays and analytics:** the clipping overlay is off while proofing, so it is not read as photo colour. The histogram and waveform still describe the edit before proofing.

Profiles are local, read-only regular files of at most 16 MiB. An invalid, missing or ineligible profile is an error; there is no silent sRGB fallback and no unconverted tagging. Nothing is downloaded. The proof control is shown on Linux only; other platforms are untested.

## Not in this phase

Monitor profiles for the proof, wide-gamut display, CMYK encoding and book support stay in #122. The gamut warning, paper white and the MCP tool followed in #863. These opt-in transforms change output, so the PR carries before/after evidence and needs the maintainer's approval. A good-looking panel does not prove printer calibration.
