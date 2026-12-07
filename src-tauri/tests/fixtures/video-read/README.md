`clip.mp4` is a 3 second synthetic clip (64x48 MPEG-4 test pattern at 10 fps, 16 kHz AAC sine tone), made with
`ffmpeg -f lavfi -i testsrc=size=64x48:rate=10:duration=3 -f lavfi -i sine=duration=3:sample_rate=16000 -c:v mpeg4 -q:v 10 -c:a aac -b:a 16k -movflags +faststart`.
It has 30 video frames and 48 audio packets. `src/video/libav/tests.rs` reads it with a failing `av_read_frame`.
