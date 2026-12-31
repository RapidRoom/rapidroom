# Background mask and the new Feather (#1146)

Photos: `japan-rx100m7-subject-01` (tower), `japan-a7c2-subject-01` (mantis) and `oregon-a7c2-subject-01` (rosebud) from RapidRoom's CC0 test photos, 2,400 pixels wide. Mask: Background, one click.

In each picture, the top row is the Feather until now, the bottom row the new one. From left to right: Feather 0, 25, 50 and 100.

| File                 | Edit                           |
| -------------------- | ------------------------------ |
| `tower-moderate.jpg` | background 0.7 stops darker    |
| `tower-strong.jpg`   | background 1.6 stops darker    |
| `mantis-strong.jpg`  | background 1.6 stops darker    |
| `rosebud-strong.jpg` | background 1.6 stops darker    |
| `app-background.jpg` | the mask right after the click |

What they show: the blur until now leaves a bright rim around the subject, clearly visible from 50 with the strong edit. The new Feather leaves the surroundings clean. At 100 it darkens the edge of the subject instead, softly and over a wider part.

The new masks were faded by the module of this branch in a small program and rendered with an earlier build of the branch.

**How the numbers were chosen** (150 renders of the three photos, background darker and subject brighter):

- **Slider:** a width that grows with the square of the slider, or faster at the start, already glowed at 50. The curve taken stays near the old reach up to 50 and gets wide above.
- **Inside or outside:** an even fade glowed on all three photos in both directions. With most of the fade inside the object the glow was gone on all three. Reaching further inwards than the slider's width darkened thin parts, so it doesn't.

**Old edits:** the edit with the old Feather (at 60), exported by the build before this change and by the first version of the new one, is the same in every pixel. The code for old masks did not change after that.

**Time** for a synthetic mask of 33 megapixels on a laptop: 0.10 s once for the outline, then 0.01 s for each slider step in a preview 1,752 pixels wide, and 0.06 s at full size.
