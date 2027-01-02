# Strong Colors (#1191)

## Why a new slider

Neon, lanterns, LED light and autumn leaves should come down a little, and nothing else. At -50, Vibrance leaves a red lantern 55 % of its colour, but brown skin also only 55 %, wood 52 % and a clear sky 64 %. It judges by HSV saturation, and a dark brown has as much of that as a red lamp. Saturation takes everything down. The colour mixer picks by hue, and a red lantern and skin share theirs.

## What it does

`strongColors`, -100 to 100, under Vibrance and Saturation, for the photo and in masks.

- **How strong is a colour?** Its Oklab chroma as shown, after the tone curve, Match Camera or the camera profile. So the slider acts alike on all of them. In HDR the chroma is divided by the lightness where that is above white.
- **Start at 0.09.** Skin, wood, foliage and a normal sky lie at 0.05 to 0.11, leaves at 0.17 to 0.20, lamps and neon above 0.23.
- **Change:** with `e` = chroma above the start, the colour moves by `e² / (e + 0.06)`, times the slider. A colour that is already as strong as the screen can show gains little to the right: a neon green gains 4 % at 25 and nothing at 100.
- **No edge:** the change and its slope are both 0 at the start.
- **Order is kept:** the change grows more slowly than the chroma, so a stronger colour never ends up weaker than a paler one. A plain mask over strong colours would do that and draw rings around lamps.
- **Where:** in the scene colour, right after Saturation and Vibrance and before colour grading. Chroma is scaled in Oklab, so hue and lightness stay. To the right, a colour goes only as far as no channel falls below zero, so it never gets paler. A colour that reaches the edge of sRGB there can turn by a few degrees when it is fitted to the screen.

## Nothing changes without it

The code sits behind its own shader feature, so a photo that doesn't use the slider is rendered without it. Editor, export, video look and edited thumbnails use the same shader; there is no second formula on the processor.

An older version ignores the key. The assistant of an older version refuses to set a whole edit that has it, as with every new key. The Lightroom import never sets it.
