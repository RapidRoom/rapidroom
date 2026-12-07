# A library on a shared drive or NAS

You can keep your photos on a NAS or other shared drive and open them from more
than one computer. Edit a given folder from **one computer at a time**.

Each photo's edits live in its `.rrdata` sidecar, next to the photo. Keywords,
ratings and colour labels also go to the photo's `.xmp` sidecar, so they already
travel between computers (and to other programs) through the sidecars.

Edits are not merged. If two computers change the same photo's edits at the same
time, nothing combines them: the last save wins, and the other computer's
changes to that photo are lost. Close the folder, or quit RapidRoom, on one
computer before you start editing it on the other.

The optional **Take the Latest Change** setting only helps with rating, colour
label and keywords. It never merges edits.
