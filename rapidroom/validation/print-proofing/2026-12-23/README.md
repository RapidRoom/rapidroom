# Gamut warning and paper white evidence, PR #901

Binary: hosted Agent build (`mcp,native-ui-test`) of `075447c41` (run 51545565150). Later commits on the branch only add this folder. Profile: `PSO_Uncoated_NPscreen_ISO12647_bas.ICC` (CMYK, uncoated paper; sha256 `fa023c8b…`) from basICColor printing2009 1.2.0, the Fedora package; not part of this repository. Photos: `japan-a7c2-saturated-01.ARW` and `oregon-a7c2-saturated-01.ARW` from RapidRoom/test-photos (CC0), no edits.

`soft-proof-gamut-paper.jpg`, one photo per row: proof off, proof on, gamut warning, paper white. Relative colorimetric, black point compensation on.

## In the app (virtual display, separate empty profile)

- All three switches start off. The proof changes the picture. Gamut warning off again gives exactly the proof picture, proof off again exactly the starting picture.
- Nothing is written next to the photo, and Undo stays disabled.
- Paper white makes the whites darker (brightest pixel of the second photo: 245, 219, 232 without, 228, 206, 219 with).

## Assistant tool `soft_proof` (same binary, live MCP server)

- Out of gamut: 21.3 % of the first photo, 59.7 % of the second.
- Without the warning the share is `null` and the image is the paper simulation. A missing profile file and an unknown option are refused with a clear message. Edits and files are unchanged.

Not tested: a physical print, a calibrated or wide-gamut monitor, RGB profiles from paper makers, Windows and macOS (soft proof is Linux only).
