`avchd.m2ts` is one made-up 64x64 frame with the recording date where Sony's AVCHD cameras put it (the MDPM record in the
H.264 stream), made with `python3 make_avchd.py avchd.m2ts 12 20240503000001` (needs ffmpeg). The date crosses the end of a
transport packet and holds an escaped `00 00 01`. ExifTool 13.55 reads it as `2024:05:03 00:00:01+09:00`.
