# Object masks that can be corrected (#222)

What was compared, which model the correction uses, and what a photo looks like before and after.

## Result

Today's model (SAM ViT-B) stays, with no new download. The object is found in the whole photo as
before and then looked at a second time in a square around it; strokes that add or remove run only
the small decoder and start from the mask that is stored.

Mean over 22 outlined objects, overlap / edge (1 is perfect):

|                | 2.9          | new         | after 1 stroke | after 2     | after 3     |
| -------------- | ------------ | ----------- | -------------- | ----------- | ----------- |
| Click          | 0.60 / 0.46  | 0.70 / 0.58 | 0.90 / 0.76    | 0.93 / 0.78 | 0.93 / 0.79 |
| Box            | 0.79 / 0.68  | 0.88 / 0.74 | 0.90 / 0.74    | 0.92 / 0.76 | 0.92 / 0.78 |
| Painted stroke | not possible | 0.81 / 0.62 | 0.92 / 0.74    | 0.92 / 0.76 | 0.93 / 0.78 |

A click misses the object (overlap below 0.5) 9 times in 2.9 and 6 times now, a box 4 and 1 times.

Of 198 corrections 11 made the overlap more than 0.02 worse (worst: -0.20) and 52 made it more than 0.02 better.

## Method

- **Objects:** 22, each with an outline drawn by hand on an enlarged crop and snapped to the edge
  in a narrow band. 20 are in our own CC0 photos (A7C II, RX100 VII); the van and the bin are in
  `canon-r6m2-24mp-raw.CR3` of the public raw corpus. Small ones (bird, bottle, moon), thin
  ones (finial, lamp, branch, tower), low contrast (rock, mantis), touching the picture's edge (cone, lamp,
  rosebud, branch). **There is no hair in these photos;** a hairy rosebud stands in for it.
- **Click:** the point deepest inside the outline. **Box:** the outline's box plus 3 % on each side.
  **Stroke:** a line through the middle of the object.
- **Corrections:** three in a row, each a stroke through the thickest part of what is still wrong, adding
  or removing.
- **Overlap** is the shared area divided by the joined area (1 is perfect). **Edge** is how much of the two
  outlines lies within 0.6 % of the object's diagonal of the other.
- "Today" and "new" come from the Rust code of this branch with the app's own ONNX Runtime
  (1.25.1, CPU). Afterwards one rule was added that these numbers do not include: a removal that would
  leave less than a tenth of the mask only takes away the stroke itself.

## The models compared

Same objects, both with a second look. The numbers for SAM 2.1 tiny (126 MB more to download) are from
the Python comparison. Its corrections were simpler (all points so far and its own last mask), so its
results after a stroke could still be improved.

|                                                 | SAM ViT-B (this branch) | SAM 2.1 tiny     |
| ----------------------------------------------- | ----------------------- | ---------------- |
| Click                                           | 0.70 / 0.58             | 0.63 / 0.46      |
| Box                                             | 0.88 / 0.74             | 0.89 / 0.75      |
| Painted stroke                                  | 0.81 / 0.62             | 0.88 / 0.69      |
| Click, after 1, 2, 3 strokes (overlap)          | 0.90, 0.93, 0.93        | 0.74, 0.82, 0.91 |
| Painted stroke, after 1, 2, 3 strokes (overlap) | 0.92, 0.92, 0.93        | 0.92, 0.94, 0.96 |

SAM 2.1 tiny is better when the object is painted and worse when it is clicked. That does not justify another
download. HQ-SAM 2 (870 MB) was not measured.

## Why the edge got better

The step that snaps the mask to the photo had a fault on objects that are darker than their background
(#1120). With the same model mask on 12 of the objects (box, close up): the model alone 0.898 / 0.67, the
filter of 2.9 0.856 / 0.44, the colour filter used here 0.901 / 0.67.

## Every object

| Object                       | click 2.9   | click new   | + 1 stroke  | box 2.9     | box new     | + 1 stroke  |
| ---------------------------- | ----------- | ----------- | ----------- | ----------- | ----------- | ----------- |
| rubbish bin                  | 0.84 / 0.51 | 0.98 / 0.88 | 0.98 / 0.88 | 0.85 / 0.38 | 0.87 / 0.63 | 0.98 / 0.89 |
| bird (small)                 | 0.60 / 0.28 | 0.73 / 0.57 | 0.83 / 0.78 | 0.61 / 0.30 | 0.67 / 0.53 | 0.83 / 0.75 |
| sake bottle                  | 0.98 / 0.89 | 0.98 / 0.89 | 0.98 / 0.95 | 0.98 / 0.90 | 0.98 / 0.94 | 0.90 / 0.62 |
| wooden bowl                  | 0.98 / 0.89 | 0.97 / 0.87 | 0.99 / 0.97 | 0.98 / 0.90 | 0.98 / 0.91 | 0.99 / 0.99 |
| bare branch across the photo | 0.07 / 0.03 | 0.03 / 0.01 | 0.43 / 0.25 | 0.00 / 0.82 | 0.00 / 0.50 | 0.00 / 0.02 |
| traffic cone (at the edge)   | 0.76 / 0.25 | 0.76 / 0.21 | 0.91 / 0.51 | 0.90 / 0.52 | 0.92 / 0.54 | 0.95 / 0.57 |
| pagoda finial                | 0.10 / 0.08 | 0.03 / 0.01 | 0.86 / 0.55 | 0.84 / 0.48 | 0.86 / 0.52 | 0.86 / 0.54 |
| persimmon                    | 0.98 / 0.83 | 0.99 / 0.96 | 0.99 / 0.99 | 0.98 / 0.84 | 0.98 / 0.89 | 0.99 / 0.92 |
| lamp (at the edge)           | 0.98 / 0.90 | 0.97 / 0.85 | 0.98 / 0.89 | 0.18 / 0.10 | 0.97 / 0.86 | 0.99 / 0.90 |
| mantis                       | 0.58 / 0.40 | 0.80 / 0.86 | 0.88 / 0.91 | 0.90 / 0.91 | 0.89 / 0.88 | 0.87 / 0.90 |
| overexposed moon in its glow | 0.96 / 0.55 | 0.88 / 0.03 | 0.89 / 0.07 | 0.96 / 0.50 | 0.84 / 0.00 | 0.85 / 0.03 |
| dark vase                    | 0.21 / 0.06 | 0.24 / 0.13 | 0.39 / 0.18 | 0.37 / 0.08 | 0.88 / 0.39 | 0.85 / 0.39 |
| neon sign                    | 0.04 / 0.00 | 0.05 / 0.00 | 0.99 / 0.98 | 0.99 / 0.97 | 0.97 / 0.91 | 0.99 / 0.99 |
| rock                         | 0.96 / 0.70 | 0.96 / 0.69 | 0.96 / 0.67 | 0.96 / 0.65 | 0.82 / 0.50 | 0.95 / 0.62 |
| hairy rosebud (at the edge)  | 0.89 / 0.61 | 0.93 / 0.69 | 0.94 / 0.70 | 0.57 / 0.45 | 0.95 / 0.78 | 0.90 / 0.71 |
| hanging scroll               | 0.31 / 0.49 | 0.31 / 0.49 | 0.98 / 0.90 | 0.98 / 0.93 | 0.98 / 0.91 | 0.99 / 0.91 |
| paper strip (at the edge)    | 0.98 / 0.99 | 0.98 / 0.98 | 0.98 / 0.99 | 0.98 / 0.99 | 0.98 / 0.99 | 0.98 / 1.00 |
| lattice tower                | 0.24 / 0.27 | 0.95 / 0.94 | 0.95 / 0.95 | 0.96 / 0.97 | 0.95 / 0.94 | 0.95 / 0.96 |
| tower                        | 0.42 / 0.49 | 0.97 / 0.87 | 0.97 / 0.86 | 0.97 / 0.84 | 0.97 / 0.84 | 0.97 / 0.85 |
| box of sea urchin            | 0.02 / 0.00 | 0.01 / 0.00 | 0.98 / 0.86 | 0.49 / 0.70 | 0.98 / 0.86 | 0.99 / 0.96 |
| van                          | 0.42 / 0.13 | 0.98 / 0.92 | 0.98 / 0.93 | 0.98 / 0.89 | 0.98 / 0.93 | 0.98 / 0.92 |
| grated wasabi                | 0.98 / 0.85 | 0.99 / 0.92 | 0.99 / 0.92 | 0.98 / 0.85 | 0.99 / 0.94 | 0.99 / 0.94 |

## Pictures

From left to right: the photo, version 2.9, this branch, this branch after two strokes.

A small tower at night, one click.

![A small tower at night, one click.](tokyotower-click.jpg)

A lamp at the picture edge, a box around it.

![A lamp at the picture edge, a box around it.](lamp-box.jpg)

A mantis with thin legs, one click.

![A mantis with thin legs, one click.](mantis-click.jpg)

A box of sea urchin, a box around it.

![A box of sea urchin, a box around it.](unibox-box.jpg)

A hairy rosebud, a box around it.

![A hairy rosebud, a box around it.](rosebud-box.jpg)

A traffic cone, one click: the click takes the cone without its foot, the strokes add the foot.

![A traffic cone, one click: the click takes the cone without its foot, the strokes add the foot.](cone-click.jpg)

**Worse than 2.9 at first:** the moss on the rock is left out; the first stroke brings it back.

![Worse than 2.9 at first: the moss on the rock is left out; the first stroke brings it back.](rock-box.jpg)

Also worse than 2.9, without a picture: the overexposed moon in its glow (box 0.96 to 0.84, click 0.96 to
0.88, and the outline no longer follows its edge). Strokes hardly change that (0.85 and 0.89 after one).

In the app: a click on the bowl, then one Subtract stroke (the light circle is the brush under the pointer).

![The built app before and after a Subtract stroke](app-subtract.jpg)

## Time, and what is not covered

- Memory of the whole app at its peak, one trial each: 6.4 GB with 2.9, 6.0 GB with this branch.
- An edit with a corrected mask was opened in version 2.9: it shows the corrected mask, leaves it as it is, and a
  new click there works. 2.9 then keeps the old strokes in the edit, so a later correction in this version still
  gets them as hints. That case was not tried.
- Time, on a laptop (Core Ultra, CPU): a new mask about 3 s after the photo is prepared, as in 2.9; a
  correction 0.2 to 0.6 s, about 3 s more when the stroke is outside of the squares seen so far or after a
  restart. The app runs this model on the CPU, so there is no GPU number.
- Hair and fur were not measured; there is no such photo in the CC0 set.
- Video clips, the quick eraser and generative edits keep the mask of 2.9.
