import sys
import numpy as np
from PIL import Image, ImageDraw, ImageFont
S = "/run/media/josh/PHOTOBACKUP/rapidroom-scratch/rendering-review/609"
out = sys.argv[1] if len(sys.argv) > 1 else f"{S}/before-after.png"
X, Y, W, H = 4350, 1560, 700, 440
Image.MAX_IMAGE_PIXELS = None
photo = Image.open(f"{S}/photo.jpg").convert("RGB")
full = photo.size
crop = np.asarray(photo.crop((X, Y, X + W, Y + H))).astype(np.float32) / 255

def mask_crop(side, scale):
    m = Image.open(f"{S}/masks/{side}/scale-{scale}.png").convert("L")
    if m.size != full:
        m = m.resize(full, Image.BICUBIC)  # how the editor shows a reduced preview on a full-size canvas
    return np.asarray(m.crop((X, Y, X + W, Y + H))).astype(np.float32) / 255

def show(m):
    lin = crop ** 2.2 * (1 - m[..., None] * (1 - 2 ** -1.5))
    return Image.fromarray(np.uint8(np.clip(lin ** (1 / 2.2), 0, 1) * 255 + 0.5))

def gray(m):
    return Image.fromarray(np.uint8(m * 255 + 0.5)).convert("RGB")

cols = [("main", "1", "main, export (scale 1)"), ("main", "0.25", "main, preview (scale 0.25)"),
        ("branch", "1", "fix, export (scale 1)"), ("branch", "0.25", "fix, preview (scale 0.25)")]
gap, label = 8, 22
panel = Image.new("RGB", (4 * W + 3 * gap, 2 * H + gap + label), "#171717")
font = ImageFont.load_default()
d = ImageDraw.Draw(panel)
for i, (side, scale, text) in enumerate(cols):
    m = mask_crop(side, scale)
    x = i * (W + gap)
    d.text((x + 4, 5), text, fill="#eeeeee", font=font)
    panel.paste(show(m), (x, label))
    panel.paste(gray(m), (x, label + H + gap))
panel.save(out, optimize=True)
for scale in ("1", "0.25"):
    a, b = (mask_crop(s, scale) for s in ("main", "branch"))
    print(scale, "main vs fix, mean abs diff (0-255):", float(np.abs(a - b).mean() * 255), "max", float(np.abs(a - b).max() * 255))
a, b = mask_crop("main", "1"), mask_crop("main", "0.25")
c, d2 = mask_crop("branch", "1"), mask_crop("branch", "0.25")
print("main export vs preview mean abs diff:", float(np.abs(a - b).mean() * 255))
print("fix  export vs preview mean abs diff:", float(np.abs(c - d2).mean() * 255))
