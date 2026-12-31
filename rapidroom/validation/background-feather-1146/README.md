# Background mask and the new Feather (#1146)

Everything here was exported by the build of this branch (db7232e12). In each picture the top row is the Feather until now, the bottom row the new one. From left to right: Feather 0, 10, 25, 50 and 100. Mask: Background, one click; the background is 1.6 stops darker, unless the table says otherwise.

| File                 | Photo                                                                                  | Edit                     |
| -------------------- | -------------------------------------------------------------------------------------- | ------------------------ |
| `mantis-leg.jpg`     | `japan-a7c2-subject-01`, a leg at 100 %                                                | photo 1.5 stops brighter |
| `mantis.jpg`         | the same, the head                                                                     | photo 1.5 stops brighter |
| `tower.jpg`          | `japan-rx100m7-subject-01`, the top                                                    |                          |
| `hair.jpg`           | "Seated woman with blonde hair", CC0, Wikimedia Commons (page 68455555)                |                          |
| `legs.jpg`           | handstand on the beach, CC0, StockSnap                                                 |                          |
| `hand.jpg`           | plaster hand, Smithsonian American Art Museum, CC0, Wikimedia Commons (page 131106975) | hand 1.5 stops darker    |
| `sky-roof.jpg`       | `oregon-a7c2-sky-01`, roof with scaffolding, Sky mask                                  | sky 1.3 stops darker     |
| `app-background.jpg` | `japan-a7c2-subject-01`, the mask right after the click                                |                          |

The photos with a name like `japan-a7c2-subject-01` are RapidRoom's CC0 test photos.

What they show:

- The blur until now leaves a bright rim around the subject, clearly visible from 50, and darkens thin parts. The new Feather keeps the surroundings even and thin parts whole.
- Instead the subject gets a dark edge inside. On thin gold it shows from 25 on, on broad parts at 100.
- The leg looks thinner in its middle from 10 on, because its sides fade. From 25 on it stays the same.
- In `hand.jpg` at 100 the bright area on the finger ends rather suddenly before the crook: the fade is only as wide as the gap beside it, and the gap gets narrow there.
- Hair hardly changes, and no line runs along it.
- In `sky-roof.jpg` the soft light band above the roof is in the Sky mask itself, also at Feather 0.

## How the numbers were chosen

150 renders of three photos, background darker and subject brighter:

- **Slider:** a width that grows with the square of the slider, or faster at the start, already glowed at 50. The curve taken stays near the old reach up to 50 and gets wide above.
- **Inside or outside:** an even fade glowed on all three photos in both directions. With most of the fade inside the object the glow was gone on all three.

## Measured on masks

Made-up masks of 33 megapixels, and the real ones of the mantis and the hair. "Before" is 59c50e788, where a part was measured again for every slider value.

|                                                                                              | Before                    | Now                  |
| -------------------------------------------------------------------------------------------- | ------------------------- | -------------------- |
| Bars and discs of 8 to 100 pixels: how much they get stronger again on the way from 0 to 100 | up to 277 % in sum        | up to 6 %            |
| Preview pixels that jump by more than 32 of 255 at one slider step, three made-up masks      | 114,368, 191,725, 539,824 | 3,043, 3,789, 27,621 |
| Bars of 8 to 60 pixels where they leave a body: longest stretch with less than 200 of 255    | 47 pixels                 | 23 pixels            |
| The same for a straight bar of 20 pixels at Feather 100                                      | 27 pixels                 | 0                    |
| Pixels in an added dark line at Feather 25, mantis and hair                                  | 1,535, 744                | 1,617, 869           |

A pixel counts as line when it is darker by 12 of 255 or more than both sides within 6 pixels, and the mask itself is not. Corners of small holes count too, so 0 can't be reached.

**Old edits:** two edits with the old Feather at 60 (mantis with a Background mask, sky with a Sky mask), exported by the build this branch starts from and by 59c50e788, are the same in every pixel.

**Time:** 0.12 s once for the outline at 33 and 61 megapixels, then 0.03 to 0.07 s for each slider step in a preview of a quarter of the size (8 cores, optimized build).

**Editor and export:** at 100 % zoom the editor's picture and the export of the same edit differ by 1.4 of 255 on average and 24 at most, at Feather 13, 27, 50 and 96 (db7232e12).
