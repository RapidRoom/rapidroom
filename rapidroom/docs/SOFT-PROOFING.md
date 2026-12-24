# Soft proofing: see the print before you print

Soft proofing shows on screen how a photo will look on a certain printer and paper. It is a view: your edit, the sidecar file and exports stay as they are. It is available on Linux.

## Turn it on

1. Get the ICC profile for your printer and paper. Paper makers and print labs offer them for download.
2. Open the photo in the editor and click the printer button in the toolbar.
3. Choose the profile file, then tick **Preview printer/paper colours**.

Only printer (output) profiles work here, RGB or CMYK. A monitor profile or a colour space such as Adobe RGB is refused.

## The options

- **Rendering intent:** how colours the paper cannot hold are handled. _Relative colorimetric_ keeps every printable colour and moves the others to the nearest printable one. _Perceptual_ compresses all colours a little, so differences between strong colours survive. Pick the one you will print with.
- **Black point compensation:** fits the photo's darkest tones to the darkest black the paper can show. Leave it on unless your lab says otherwise.
- **Gamut warning:** paints colours the profile cannot print in magenta.
- **Simulate paper white:** shows the paper's own white, which is darker and often a little warm or cool. The photo looks duller at first; give your eyes a moment. The ink's black, which is greyer than a monitor's black, is always shown.

## Using the gamut warning

Magenta does not mean the print will be bad. It means those colours will come out different from the edit, usually less strong. If the area matters, for example petals that lose their detail, lower the saturation or luminance of that colour, or use a mask, until the detail holds in the proof. Small magenta spots can usually stay.

The warning compares, for each colour, what the paper should show with what it can show, and marks the colour when they differ by more than ΔE2000 2, a small but visible difference. It always measures with the profile's colorimetric tables, also with the perceptual intent. Shadows are marked only when black point compensation is off and the intent is relative, because only then are they cut off. The limit is a compromise: smaller differences are not marked, and a coarse profile can mark a few colours that would print well.

## Limits

- The proof assumes an sRGB monitor. On an uncalibrated or wide-gamut monitor it is only a rough guide.
- RapidRoom proofs the finished sRGB picture, so it cannot show colours a printer could reach outside sRGB.
- The clipping warning is off while proofing.

To export with a printer profile, use **Output colour profile** in the export panel. That is a separate setting: the proof options never change an exported file.

An AI assistant connected to RapidRoom can use the same check: the `soft_proof` tool returns the proof and the share of the photo the profile cannot print.
