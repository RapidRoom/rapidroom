"""Makes a small AVCHD clip with a recording date where Sony's cameras put it: python3 make_avchd.py out.MTS tz(hex) YYYYMMDDhhmmss"""
import re, subprocess, sys
out, tz, dt = sys.argv[1], int(sys.argv[2], 16), bytes.fromhex(sys.argv[3])
run = lambda *a, **k: subprocess.run(['ffmpeg', '-v', 'error', '-y', *a], check=True, capture_output=True, **k).stdout
es = run('-f', 'lavfi', '-i', 'testsrc=size=64x64:rate=25:duration=0.04', '-c:v', 'libx264', '-preset', 'ultrafast',
         '-bsf:v', 'filter_units=remove_types=6', '-f', 'h264', '-')
mdpm = b'MDPM\x03\x18' + bytes([tz]) + dt[:3] + b'\x19' + dt[3:] + b'\x70\x01\x08\x10\x03'
body = bytes.fromhex('17ee8c60f84d11d98cd60800200c9a66') + mdpm
nal = re.sub(b'\x00\x00(?=[\x00-\x03])', b'\x00\x00\x03', b'\x06\x05' + bytes([len(body)]) + body + b'\x80')
cut = es.index(b'\x00\x00\x01\x65')
# Pushes the date over the end of a packet.
filler = b'\x06\x05\x4b' + b'x' * 75 + b'\x80'
es = es[:cut] + b'\x00\x00\x01' + filler + b'\x00\x00\x01' + nal + es[cut:]
open('t.h264', 'wb').write(es)
run('-r', '25', '-i', 't.h264', '-c', 'copy', '-f', 'mpegts', '-mpegts_m2ts_mode', '1', out)
