# Background mask and the new Feather (#1146)

Everything here was exported by the build of this branch (59c50e788). In each picture the top row is the Feather until now, the bottom row the new one. From left to right: Feather 0, 10, 25, 50 and 100. Mask: Background, one click; the background is 1.6 stops darker, unless the table says otherwise.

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
- Hair hardly changes, and no line runs along it.
- In `sky-roof.jpg` the soft light band above the roof is in the Sky mask itself, also at Feather 0.

## How the numbers were chosen

150 renders of three photos, background darker and subject brighter:

- **Slider:** a width that grows with the square of the slider, or faster at the start, already glowed at 50. The curve taken stays near the old reach up to 50 and gets wide above.
- **Inside or outside:** an even fade glowed on all three photos in both directions. With most of the fade inside the object the glow was gone on all three.

## Measured on masks

|                                                                                                      | First version (fee51ed6c) | Now   |
| ---------------------------------------------------------------------------------------------------- | ------------------------- | ----- |
| Pixels in an added dark line, mantis, Feather 25                                                     | 21,610                    | 1,535 |
| The same for the hair                                                                                | 15,272                    | 744   |
| Leg of 20 pixels where it leaves a body, 33 megapixels, Feather 50: length with less than 200 of 255 | 142 pixels                | 0     |
| The same at Feather 100                                                                              | 251 pixels                | 15    |
| Bar of 8 pixels at Feather 50: value away from the body                                              | 96                        | 255   |
| Along a slanted edge at Feather 10: largest difference between pixels at the same depth              | 79 (8dcbd9d24)            | 29    |

A pixel counts as line when it is darker by 12 of 255 or more than both sides within 6 pixels, and the mask itself is not. Corners of small holes count too, so 0 can't be reached. On the tower, with its many small holes, the count stays high in both versions; the pictures show no line there.

**Old edits:** two edits with the old Feather at 60 (mantis with a Background mask, sky with a Sky mask), exported by the build this branch starts from and by 59c50e788, are the same in every pixel.

**Time** for a mask of 33 megapixels on a busy laptop: 0.07 s once for the outline, then 0.06 s for each slider step in a preview 1,752 pixels wide.

**Editor and export:** at 100 % zoom the editor's picture and the export of the same edit differ by 1.4 of 255 on average, at Feather 13, 27, 50 and 96.
