# Panasonic MakerNote lens type: before/after

Sample: the DMC-G3 RW2 attached to `CyberTimon/RapidRAW#2340` (LUMIX G 25mm F1.7). It has no EXIF LensModel and no lens ID; the lens name is only in the Panasonic MakerNote of the embedded JPEG.

Both exports used the hosted agent-build binaries, a fresh copy of the RW2 (no sidecar), default adjustments (lens correction Auto), and an isolated HOME:

```
rapidroom export LUMIX_G_25_F1.7.rw2 --output <name>.jpg --quality 92 --keep-metadata
```

|                                | before                                          | after                               |
| ------------------------------ | ----------------------------------------------- | ----------------------------------- |
| Build                          | main `3c1258d2` (run 46784241704)               | branch `e29bc064` (run 46784237351) |
| Exported LensModel             | none                                            | `LUMIX G 25mm F1.7`                 |
| Lens correction                | none ("more than one lens on mount, giving up") | Lensfun "Lumix G 25mm f/1.7 Asph."  |
| Mean luma, centre 600 px       | 120.8                                           | 121.5                               |
| Mean luma, top-left 600 px     | 197.3                                           | 224.7                               |
| Mean luma, bottom-right 600 px | 56.5                                            | 92.5                                |

The change is vignetting correction at f/1.7 (brighter corners; the bright top-left background clips to white sooner) plus the profile's small distortion correction. The centre is unchanged. A fresh RW2 reads the same at `e29bc064` and at the branch head `bda3a5f2`; `bda3a5f2` only adds the re-read for photos whose stored EXIF predates the fix, plus unit tests.

- `rw2-2340-before-after.jpg`: full frame, downscaled.
- `rw2-2340-top-left-100.jpg`: top-left 900 px at 100%.
