#!/usr/bin/env python3
"""Fetch the pinned release artifacts and stage only their verified native files.

Build time only: the wheels are never installed, imported or executed. Their Python
ABI is irrelevant to the eight C libraries; each must match runtime-manifest.json.
The second wheel (Intel's own `openvino`) supplies only OpenVINO's C API.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import tempfile
import urllib.request
import zipfile

SPEC = importlib.util.spec_from_file_location('stage_openvino', Path(__file__).with_name('stage-openvino.py'))
STAGE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(STAGE)
ARTIFACT = Path(__file__).parent / 'openvino/source-artifact.json'
APPIMAGETOOL = Path(__file__).parent / 'openvino/appimage-tool.json'


def download(artifact, destination):
    with urllib.request.urlopen(artifact['url'], timeout=120) as response, destination.open('xb') as output:
        remaining = artifact['bytes']
        while chunk := response.read(min(1024 * 1024, remaining + 1)):
            remaining -= len(chunk)
            if remaining < 0:
                raise ValueError('Release artifact exceeds pinned size')
            output.write(chunk)
    if destination.stat().st_size != artifact['bytes'] or STAGE.digest(destination) != artifact['sha256']:
        raise ValueError('Release artifact size/checksum mismatch')


def fetch(out, wheels=()):
    artifacts = json.loads(ARTIFACT.read_text())
    manifest = json.loads(STAGE.MANIFEST.read_text())
    if out.exists() or out.is_symlink():
        raise FileExistsError(out)
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='openvino-source-', dir=out.parent) as temporary:
        folder = Path(temporary)
        local = {STAGE.digest(wheel): wheel for wheel in wheels if not wheel.is_symlink()}
        if set(local) - {artifact['sha256'] for artifact in artifacts} or len(local) != len(wheels):
            raise ValueError('OpenVINO source artifact size/checksum mismatch')
        source = folder / 'native'
        source.mkdir()
        elsewhere = {name for artifact in artifacts for name in artifact.get('files', [])}
        for number, artifact in enumerate(artifacts):
            wheel = local.get(artifact['sha256'])
            if wheel is None:
                wheel = folder / f'source-{number}.whl'
                download(artifact, wheel)
            rows = [row for row in manifest['files']
                    if (row['file'] in artifact['files'] if 'files' in artifact else row['file'] not in elsewhere)]
            with zipfile.ZipFile(wheel) as archive:
                for row in rows:
                    member = artifact['folder'] + '/' + row['file']
                    matches = [info for info in archive.infolist() if info.filename == member]
                    if len(matches) != 1 or matches[0].file_size != row['bytes']:
                        raise ValueError('Missing, duplicate or wrong-sized native wheel member: ' + member)
                    # Never extract paths or other files supplied by the wheel.
                    with archive.open(matches[0]) as stream, (source / row['file']).open('xb') as destination:
                        shutil.copyfileobj(stream, destination)
        size = STAGE.stage(source, out, manifest)
    return {'artifact_sha256': [artifact['sha256'] for artifact in artifacts], 'bytes_unique': size,
            'binary_fingerprint': manifest['binary_fingerprint'], 'verified': True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--wheel', type=Path, action='append', default=[],
                        help='use a local copy of a pinned artifact (repeat for the second one)')
    parser.add_argument('--appimagetool-out', type=Path, help='also fetch the pinned build-only AppImage packaging tool')
    args = parser.parse_args()
    result = fetch(args.out.absolute(), args.wheel)
    if args.appimagetool_out:
        download(json.loads(APPIMAGETOOL.read_text()), args.appimagetool_out)
        args.appimagetool_out.chmod(0o755)
    print(json.dumps(result))


if __name__ == '__main__':
    main()
