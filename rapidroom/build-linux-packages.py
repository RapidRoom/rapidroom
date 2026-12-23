#!/usr/bin/env python3
"""Build Linux packages with the existing MCP feature and stdio adapter."""
import argparse
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import struct
import tempfile


SPEC = importlib.util.spec_from_file_location('package_runtime', Path(__file__).parent / 'openvino/package_runtime.py')
OPENVINO = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(OPENVINO)


def sha(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def source(root):
    return {'head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, text=True).strip(),
            'diff_sha256': hashlib.sha256(subprocess.check_output(['git', 'diff', 'HEAD'], cwd=root)).hexdigest(),
            'status': subprocess.check_output(['git', 'status', '--porcelain'], cwd=root, text=True)}



def elf_payload(path):
    """Identify allocated ELF payloads apart from linuxdeploy's loader rewrite."""
    data = path.read_bytes()
    if data[:6] != b'\x7fELF\x02\x01':
        raise RuntimeError('Expected a little-endian ELF64 executable')
    header = struct.unpack_from('<HHIQQQIHHHHHH', data, 16)
    sections = [struct.unpack_from('<IIQQQQIIQQ', data, header[5] + n * header[10])
                for n in range(header[11])]
    strings = sections[header[12]]
    names = data[strings[4]:strings[4] + strings[5]]
    def name(section):
        return names[section[0]:].split(b'\0', 1)[0].decode()
    identity = {'header': header[:4], 'allocated': {}, 'symbols': [], 'needed': []}
    rpaths = []
    for section in sections:
        label = name(section)
        payload = data[section[4]:section[4] + section[5]] if section[1] != 8 else b''
        if section[2] & 2 and label not in {'.dynstr', '.dynamic', '.dynsym'}:
            if label == '.rodata':
                # Tauri changes only this marker between deb/AppImage/no bundle.
                payload = payload.replace(b'__TAURI_BUNDLE_TYPE_VAR_DEB', b'__TAURI_BUNDLE_TYPE_VAR_UNK')
                payload = payload.replace(b'__TAURI_BUNDLE_TYPE_VAR_APP', b'__TAURI_BUNDLE_TYPE_VAR_UNK')
            identity['allocated'][label] = (section[1], section[2], section[5], hashlib.sha256(payload).hexdigest())
        if section[1] in (6, 11):
            table = sections[section[6]]
            text = data[table[4]:table[4] + table[5]]
            def string(offset):
                return text[offset:].split(b'\0', 1)[0].decode()
            if section[1] == 6:
                for tag, value in struct.iter_unpack('<qQ', payload):
                    if tag == 1:
                        identity['needed'].append(string(value))
                    elif tag in (15, 29):
                        rpaths.extend(string(value).split(':'))
            else:
                for offset, info, other, index, value, size in struct.iter_unpack('<IBBHQQ', payload):
                    target = name(sections[index]) if 0 < index < len(sections) else str(index)
                    relative = value - sections[index][3] if 0 < index < len(sections) else value
                    identity['symbols'].append((string(offset), info, other, target, relative, size))
    identity['symbols'].sort()
    identity['needed'].sort()
    return identity, rpaths


def verify_packages(root, target, kinds, adapter):
    """Check the staged adapter and retained existing notices in each bundle."""
    artifacts = {}
    bundle = target / 'release/bundle'
    notices = list((root / 'rapidroom/assets/poppins').glob('*.txt'))
    for kind in kinds:
        candidates = list((bundle / kind).glob(OPENVINO.SUFFIX[kind]))
        if len(candidates) != 1:
            raise RuntimeError('Expected exactly one ' + kind + ' package')
        package = candidates[0]
        with tempfile.TemporaryDirectory(prefix='mcp-check-', dir=bundle) as temporary:
            folder = Path(temporary)
            contents = OPENVINO.extract(package, kind, folder)
            installed = contents / 'usr/bin/rapidroom-mcp-stdio'
            if not installed.is_file() or not os.access(installed, os.X_OK):
                raise RuntimeError(kind + ' adapter missing or not executable')
            if kind in ('deb', 'rpm'):
                if sha(installed) != sha(adapter):
                    raise RuntimeError(kind + ' adapter differs from staged source')
            else:
                original, _ = elf_payload(adapter)
                packaged, rpaths = elf_payload(installed)
                if packaged != original or rpaths != ['$ORIGIN/../lib']:
                    raise RuntimeError('AppImage adapter differs beyond its expected local loader path')
            for notice in notices:
                copies = list(contents.rglob(notice.name))
                if not any(copy.is_file() and sha(copy) == sha(notice) for copy in copies):
                    raise RuntimeError(kind + ' is missing retained notice ' + notice.name)
            runtime = OPENVINO.verify_tree(root, contents)
            # A process of its own: each package brings its own copy of ONNX Runtime.
            subprocess.run([sys.executable, str(root / 'rapidroom/openvino/check_providers.py'),
                            str(contents / 'usr/lib/RapidRoom/resources')], check=True,
                           env=OPENVINO.launch_environment(contents, kind))
            artifacts[kind] = {'openvino_runtime': runtime, 'path': str(package), 'sha256': sha(package),
                               'adapter_sha256': sha(installed), 'adapter_executable': True, 'adapter_payload_verified': True,
                               'existing_font_notices_retained': True, 'ai_plugins_register': True}
    return artifacts

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundles', default='deb,appimage')
    parser.add_argument('--version')
    parser.add_argument('--record', type=Path)
    parser.add_argument('--artifacts-dir', type=Path, help='pin verified binaries/packages before releasing the build lock (new directory)')
    parser.add_argument('--lock', type=Path, default=Path('/tmp/rapidroom-build.lock'))
    args = parser.parse_args()
    if sys.platform != 'linux' or set(args.bundles.split(',')) - {'deb', 'rpm', 'appimage'}:
        parser.error('Linux deb, rpm and/or appimage bundles only')
    if 'rpm' in args.bundles.split(',') and not shutil.which('rpmbuild'):
        parser.error('RPM bundles need rpmbuild (Fedora: sudo dnf install rpm-build)')
    if args.version and not re.fullmatch(r'\d+\.\d+\.\d+', args.version):
        parser.error('Version must be MAJOR.MINOR.PATCH')
    root = Path(__file__).resolve().parent.parent
    env = os.environ.copy()
    target = Path(env.get('CARGO_TARGET_DIR', str(root / 'src-tauri/target'))).resolve()
    env.update(CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS='4', CARGO_INCREMENTAL='0', NO_STRIP='true')
    # The OpenVINO GPU plugin links the system OpenCL loader, which stays a weak dependency (Recommends in
    # the .deb and RPM). linuxdeploy must neither bundle it nor fail on a build host without it.
    excluded = [x for x in env.get('LINUXDEPLOY_EXCLUDED_LIBRARIES', '').split(';') if x]
    if 'libOpenCL.so*' not in excluded:
        excluded.append('libOpenCL.so*')
    env['LINUXDEPLOY_EXCLUDED_LIBRARIES'] = ';'.join(excluded)
    OPENVINO.staged(root)  # Shipping packages must not silently use the stock fallback.
    if 'appimage' in args.bundles.split(','):
        OPENVINO.appimagetool()
    def disk_guard():
        if shutil.disk_usage(target.parent if target.parent.exists() else root).free < 25 * 1024**3:
            raise RuntimeError('Linux packaging requires at least 25 GiB free')
    disk_guard()
    def run(command):
        subprocess.run(['nice', '-n', '10', *command], cwd=root, env=env, check=True)
    with args.lock.open('a') as lock:
        print('Waiting for Linux package build lock', flush=True)
        fcntl.flock(lock, fcntl.LOCK_EX)
        disk_guard()
        before = source(root)
        triple = next(line.split(': ', 1)[1] for line in subprocess.check_output(['rustc', '-vV'], text=True).splitlines() if line.startswith('host: '))
        if triple != 'x86_64-unknown-linux-gnu':
            parser.error('Official Linux packaging currently targets x86_64-unknown-linux-gnu')
        run(['cargo', 'build', '--manifest-path', 'rapidroom/mcp-client/Cargo.toml', '--release', '--locked'])
        adapter = target / 'release/rapidroom-mcp-stdio'
        staged = root / 'rapidroom/mcp-client/binaries' / ('rapidroom-mcp-stdio-' + triple)
        staged.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(adapter, staged)
        command = ['npm', 'run', 'tauri', 'build', '--', '--features', 'terminal,mcp', '--bundles', args.bundles, '--ci',
                   '--config', 'src-tauri/tauri.mcp-linux.conf.json']
        if args.version:
            command += ['--config', json.dumps({'version': args.version})]
        command += ['--', '--locked']
        run(command)
        if source(root) != before or sha(staged) != sha(adapter):
            raise RuntimeError('Source or staged adapter changed during packaging')
        OPENVINO.finalize(root, target, args.bundles.split(','))
        artifacts = verify_packages(root, target, args.bundles.split(','), adapter)
        if source(root) != before:
            raise RuntimeError('Source changed during package finalization')
        disk_guard()
        record = {'source': before, 'features': ['terminal', 'mcp'], 'mcp_default_enabled': False,
                  'adapter_sha256': sha(adapter), 'engine_sha256': sha(target / 'release/rapidroom'),
                  'bundles': args.bundles.split(','), 'verified_artifacts': artifacts, 'cargo_locked': True, 'jobs': 4, 'target': triple}
        if args.artifacts_dir:
            pinned = args.artifacts_dir.resolve()
            pinned.mkdir(parents=True, exist_ok=False)
            for binary in ['rapidroom', 'rapidroom-mcp-stdio']:
                shutil.copy2(target / 'release' / binary, pinned / binary)
                if sha(pinned / binary) != sha(target / 'release' / binary):
                    raise RuntimeError('Pinned binary differs from verified build: ' + binary)
            for kind, artifact in artifacts.items():
                destination = pinned / kind / Path(artifact['path']).name
                destination.parent.mkdir()
                shutil.copy2(artifact['path'], destination)
                if sha(destination) != artifact['sha256']:
                    raise RuntimeError('Pinned package differs from verified archive: ' + kind)
                artifact['path'] = str(destination)
            record['pinned_directory'] = str(pinned)
            disk_guard()
        output = args.record or target / 'release/bundle/mcp-build.json'
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(json.dumps(record, indent=2) + '\n')
        print('MCP-enabled Linux packages built; control remains off until enabled', flush=True)


if __name__ == '__main__':
    main()
