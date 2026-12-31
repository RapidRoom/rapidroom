# Colour and luminance masks: before and after (#1087)

New colour and luminance masks (`rangeVersion: 2`) against the ones made until 2.9.
Masks saved before keep the old maths, so nothing here changes an existing edit.

## Method

- Photos: A7C II raws, ISO 100 to 20000. The pictures below are from the CC0 set
  (`rapidroom/regression/fetch-test-photos.sh`). Two more photos, marked "private", were
  measured only and are not shown.
- In each photo one area that should be selected and one or two that should not were
  marked by hand before the comparison. The colour is picked in the middle of the first area.
  The ISO 20000 shadow areas were marked again after the first run, because one lay on lit wood.
- **holes**: share of the wanted area below 50 %. **leaks**: share of the unwanted area above
  25 %. **specks**: separate spots up to 60 pixels across, per megapixel.
- Both versions ran at full size with the app's own Rust code, at several slider values
  (old: Tolerance 5 to 40 with the default feather; new: Refine 10 to 90, or a fade of 2 to 40).
  "Best" is the value with the least holes plus leaks.
- The raws were decoded with LibRaw at default settings, not with the app's own raw
  development, so the numbers compare the two mask versions; they are not what the app
  shows for these photos.

## Result

Holes % / leaks % / specks per megapixel; the slider value in brackets.

| Photo                     | Before, best               | New, best                | Before, default    | New, default     |
| ------------------------- | -------------------------- | ------------------------ | ------------------ | ---------------- |
| Sky, ISO 5000 (private)   | 38.2 / 1.5 / 1.0 (at 30)   | 3.8 / 0.1 / 0.6 (at 60)  | 57.1 / 0.0 / 1.1   | 5.1 / 0.0 / 0.4  |
| Skin, ISO 10000 (private) | 35.0 / 28.1 / 6.2 (at 12)  | 0.0 / 1.1 / 1.0 (at 60)  | 0.0 / 65.8 / 3.1   | 40.3 / 0.5 / 3.1 |
| Red leaves, ISO 16000     | 48.6 / 7.0 / 4.6 (at 17)   | 13.1 / 7.2 / 1.7 (at 90) | 28.8 / 48.0 / 5.7  | 46.8 / 0.1 / 0.7 |
| Wood, ISO 20000           | 28.8 / 13.1 / 10.8 (at 23) | 4.1 / 10.7 / 0.7 (at 50) | 28.8 / 13.1 / 10.8 | 4.1 / 10.7 / 0.7 |
| Shadows, ISO 16000        | 6.3 / 1.7 / 2.6 (at 40)    | 3.3 / 1.9 / 4.5 (at 25)  | 13.7 / 0.3 / 1.9   | 5.6 / 0.7 / 2.6  |
| Shadows, ISO 20000        | 3.9 / 0.0 / 1.4 (at 12)    | 0.5 / 0.0 / 2.9 (at 5)   | 0.3 / 12.4 / 7.2   | 0.1 / 10.0 / 2.9 |
| Shadows, ISO 5000         | 0.0 / 0.0 / 0.0 (at 23)    | 0.0 / 0.0 / 0.0 (at 5)   | 0.0 / 0.0 / 0.0    | 0.0 / 0.0 / 0.0  |
| Sky, ISO 100              | 0.0 / 0.0 / 0.0 (at 12)    | 0.0 / 0.0 / 0.0 (at 25)  | 0.0 / 0.1 / 0.0    | 0.0 / 0.0 / 0.0  |

- At its best value the new mask has fewer holes and leaks together on all six noisy cases. At
  ISO 100 and in the ISO 5000 shadows both versions are without fault.
- At the default values the old mask takes in much of the wrong area where colours are close
  (skin 66 %, red leaves 48 %). The new one hardly does (1 % and less), but leaves out more of
  the wanted area there (40 % and 47 %): Refine has to be moved up on such photos.
- Refine 60 as the default would cover those two better, but then 5 % of the wrong area comes in
  on the ISO 100 sky (0 % at 50) and 19 % on the wood (11 % at 50). So the default is 50.
- Specks are not better everywhere: at the best values the new mask has a few more in both dark
  shadow cases (4.5 against 2.6, 2.9 against 1.4 per megapixel).
- A first version of the new mask was full of dots 25 to 50 pixels wide at ISO 16000 and 20000.
  The count then stopped at 24 pixels and missed them; the pictures showed them. Noisy photos now
  get more smoothing before the colour is compared, and specks are counted up to 60 pixels (red
  leaves at the default: 9.5 before that change, 0.7 now).

## Pictures

Top row: the marked part of the photo. Bottom row: a piece at 100 %. Default sliders for both.

|                       |                          |
| --------------------- | ------------------------ |
| Red leaves, ISO 16000 | ![](red-iso16000.jpg)    |
| Wood, ISO 20000       | ![](wood-iso20000.jpg)   |
| Shadows, ISO 16000    | ![](shadow-iso16000.jpg) |
| Sky, ISO 100          | ![](sky-iso100.jpg)      |

## In the app

A new colour mask with one sample, and a new luminance mask after its upper limit was dragged up (ISO 16000):

![](panel-colour.jpg)

![](panel-luminance.jpg)

A new luminance mask opened in 2.9, which shows it with the old maths:

![](opened-in-2.9.jpg)
