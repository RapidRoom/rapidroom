# Glowing reds stay red (#1172)

## What was wrong

A lamp-lit red is stronger than sRGB can show. The last step of the picture (`output_transform` in the shader, `OutputTransform` on the processor) makes such colours paler until they fit: channels far below the strongest one are lifted. That began at 80 % of the way to the edge. A pure red has green and blue close to zero, and blue is usually lifted more than green, so the red turns towards pink.

## What changes

The lifting now begins at **97 %**. It is the same formula with another starting point; no shader line changes.

| Last step                      | Red against the camera's JPEG | Bright reds with a channel at zero |
| ------------------------------ | ----------------------------- | ---------------------------------- |
| before, from 80 %              | 3.7° towards pink             | 0 %                                |
| plain cut                      | 0.9°                          | 4 %, in imported edits 32 %        |
| **from 97 %**                  | **1.2°**                      | **0 %**                            |
| from 98 % / 99 %               | 1.0° / 0.9°                   | 0 %                                |
| cut and old way mixed 70/30    | 1.8°                          | 0 %                                |
| paling at constant hue (Oklab) | 1.1°                          | 0 %, but a pale pink glare         |

(Night photos with strong reds, Match Camera on, all from the same 16-bit picture before the last step.)

- **Why not cut:** folds in a lit red cloth become flat patches with hard edges.
- **Why not 98 or 99 %:** a few tenths of a degree are not visible, and the closer to the edge, the nearer it comes to the plain cut.
- **Orange with Match Camera** turns about 2° towards yellow on average (5° at most) and gets stronger. It stays about as far from the camera's JPEG as before: closer in 9 of 21 photos, the same in 7, farther in 5. Reds are closer in 13 of 15. The camera match was fitted without this step, so nothing has to be fitted again.
- **Skin** hardly moves, it is not close to the edge.
- **Grass and leaves in sunlight** do reach the edge, because their blue is close to zero. In a meadow 45 % of the yellow and 36 % of the green areas change by more than 2 of 255: on average by 2, at most by 14. They look the same or very slightly fuller. A bright sky can change a little too.

The first fitting, when the raw is opened, is unchanged. In very bright reds of imported edits the yellow part is lost there, so they stay a little too pink.

## Which photos

The photo stores the way it is shown as `colorFitVersion` in its adjustments: absent or 0 is the old way, 1 the new one.

| Case                                           | Way                                             |
| ---------------------------------------------- | ----------------------------------------------- |
| Raw without edits                              | new                                             |
| Edit made with 2.10 or older                   | old, the picture stays the same to the last bit |
| Lightroom import or XMP on a raw without edits | new                                             |
| The same on a photo that has edits             | old                                             |
| Copy and paste of settings, presets, sync      | the target photo keeps its own way              |
| Virtual copy                                   | the way of its photo                            |
| Reset (also to neutral) of an older edit       | new; Undo brings the old way back               |
| History, going back                            | the way that belongs to that step               |
| JPEG and other finished pictures               | never had this step                             |

**Reset takes the new way** because nothing of the edit is left: the photo should look like one that was just opened.

**Defaults saved by an older version** (a sidecar with adjustments, but no real edit) still count as "not edited" in the library, and still look as before.

**Other versions:** RapidRAW and older RapidRoom versions don't know the key and show the photo the old way. The assistant of 2.10 refuses to set the whole edit of such a photo; changing single settings works.

Preview, thumbnails, export, before/after, LUT swatches and denoised copies all read the same mark. Soft proof starts from the finished picture. One gap: a raw without a usable preview from the camera keeps its thumbnail from 2.10 until something else renews it. Masks by colour or brightness do not use this step, so selections stay the same.

## Clipping warning

The marks for bright areas are the same. The marks for dark areas grow a little (0.7 % to 1.1 % of the picture on 49 test pictures; a plain cut would give 3.7 %). That is right: a red whose blue is almost zero really is at the edge of sRGB.
