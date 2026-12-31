# Background mask and the new Feather (#1146)

Photo: `japan-a7c2-subject-01` from RapidRoom's CC0 test photos. Mask: Background, one click, in the built app. Exports of 33 megapixels, all with Exposure +1.6.

Each picture from left to right: Feather 0, the old Feather at 50, the new Feather at 50.

| File                        | Edit                           |
| --------------------------- | ------------------------------ |
| `background-darker.jpg`     | background 1.6 stops darker    |
| `background-darker-leg.jpg` | the same, a leg enlarged       |
| `subject-brighter.jpg`      | subject 1.3 stops brighter     |
| `app-background.jpg`        | the mask right after the click |

What they show: the new fade is much wider around the body and stays narrow on the legs. With a strong edit it leaves a visible glow around the body. On the legs, old and new look nearly the same at this setting.

**Old edits:** the edit with the old Feather (at 60), exported by the build before this change and by the new one, is the same in every pixel.

**Time** for a synthetic mask of 33 megapixels on a laptop: 0.11 s once for the outline, then 0.015 s for each slider step in a preview 1,752 pixels wide, and 0.065 s at full size.
