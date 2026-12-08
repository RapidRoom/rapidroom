# A library on a shared drive or NAS

You can open photos on a NAS or other shared drive from more than one computer.
Edit a given folder from **one computer at a time**.

RapidRoom saves each photo's edits, rating, colour label and keywords in a
`.rrdata` sidecar next to the photo. With XMP sync enabled, RapidRoom also
writes ratings, colour labels and keywords to existing `.xmp` sidecars.
Turn on **Create Missing XMP Files** to write new XMP sidecars. Albums are
stored in each computer's app data.

If two computers edit the same photo, the later save can overwrite the earlier
adjustments. Leave the folder or quit RapidRoom on the first computer, then
open or reopen the folder on the second to load the saved edits. The optional
**Take the Latest Change** setting resolves conflicts between RapidRoom and
XMP for ratings, colour labels and keywords. It leaves editing adjustments alone.
