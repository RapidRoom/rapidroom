#!/usr/bin/env python3
"""Download one corpus raw by id into a directory, checking its sha256 (standard library only)."""
import hashlib
import json
import sys
import urllib.request
from pathlib import Path

corpus_id, directory = sys.argv[1], Path(sys.argv[2])
entry = next(f for f in json.loads((Path(__file__).parent / 'regression/corpus.json').read_text())['files'] if f['id'] == corpus_id)
directory.mkdir(parents=True, exist_ok=True)
target = directory / entry['file']
with urllib.request.urlopen(entry['url'], timeout=300) as response:
    data = response.read()
if hashlib.sha256(data).hexdigest() != entry['sha256']:
    sys.exit('sha256 mismatch for ' + corpus_id)
target.write_bytes(data)
print(target)
