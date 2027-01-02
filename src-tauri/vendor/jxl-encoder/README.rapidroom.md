# jxl-encoder 0.3.4, changed for RapidRoom

Source: <https://crates.io/crates/jxl-encoder/0.3.4> by Imazen (repository <https://github.com/imazen/jxl-encoder>), AGPL-3.0-only. It contains ports of libjxl code (BSD-3-Clause). The licence texts are `LICENSE` and `rapidroom/LICENSES/libjxl-BSD-3-Clause.txt` in RapidRoom's repository. `README.md` is the original one. Tests, examples and `Cargo.lock` of the package are left out.

**This is a changed copy, not Imazen's release.** RapidRoom's changes (1 January 2027, issue 1298) use less memory and more threads. **The files stay the same to the last byte**; the test `the_vendored_encoder_writes_the_files_of_the_original` in `src/export/rapidroom_jxl_tests.rs` compares them with the package from crates.io.

- `vardct/ac_strategy.rs`: one map of the whole picture per 64-pixel tile, all kept until the end, grew with the square of the picture (14 GB at 61 megapixels). Now one per running task.
- `vardct/epf.rs`, `vardct/reconstruct.rs`: the filter strengths are tried in tiles of 512 pixels, not on nine more copies of the picture.
- `vardct/transform.rs`: 64 groups at a time, so the coefficients exist once, not twice.
- `vardct/patches.rs`: a shape that is too large for a patch (often the whole photo) is marked row by row, with a small stack.
- `modular/frame.rs`, `modular/section.rs` (lossless): the code is built from statistics, not from two lists of all samples; the picture before its split into groups is freed.
- `modular/encode.rs`, `modular/rct.rs` (lossless): the seven colour transforms are tried on all threads and on one copy of the picture, not three.
- `api.rs`, `vardct/encoder.rs`, `vardct/xyb.rs`: `EncodeRequest::encode_rows` asks for the picture row by row, so that nobody needs a float copy of it. `with_stop` stops in the middle of both kinds of files: before, the token was stored and never looked at again.

When the package is updated: see whether upstream has these changes, then drop this folder and use the package again.
