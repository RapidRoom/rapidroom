#!/usr/bin/env python3
"""Load the packaged ONNX Runtime and prove that its WebGPU and OpenVINO plugins work with it.

A plugin refuses a runtime older than it needs, and the app then quietly uses the CPU, so a wrong
pairing looks like a working package (#858). This loads the files a package ships, through the
runtime's C API, and fails with the runtime's own message.

  check_providers.py <resources folder>            both plugins must register
  check_providers.py <resources folder> --run      and run a small model, without CPU fallback
  check_providers.py --download <new folder> ...   first fill the folder with the runtime and
                                                   WebGPU plugin pinned in src-tauri/build.rs

OpenVINO's plugin only offers Intel devices. On another processor it must still register, and the
result says that no model ran on it. There the app calls OpenVINO's own C API instead, so that is
loaded, and with --run given a model, on every processor.

WebGPU needs a Vulkan driver for --run; Mesa's software driver (lavapipe) is enough.
"""
import argparse
import ctypes
import hashlib
from pathlib import Path
import re
import struct
import sys
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
RUNTIME = 'libonnxruntime.so'
PLUGINS = {
    'WebGpuExecutionProvider': 'libonnxruntime_providers_webgpu.so',
    'OpenVINOExecutionProvider': 'openvino-cpu/runtime/libonnxruntime_providers_openvino_plugin.so',
}
OPENVINO_C = 'openvino-cpu/runtime/libopenvino_c.so.2651'
API_VERSION = 22
# Positions in OrtApi (onnxruntime_c_api.h). ONNX Runtime only ever appends to this table.
API = {
    'GetErrorMessage': 2, 'CreateEnv': 3, 'CreateSessionFromArray': 8, 'Run': 9,
    'CreateSessionOptions': 10, 'CreateTensorWithDataAsOrtValue': 49, 'GetTensorMutableData': 51,
    'CreateCpuMemoryInfo': 69, 'AddSessionConfigEntry': 130,
    'RegisterExecutionProviderLibrary': 301, 'GetEpDevices': 303, 'EpDevice_EpName': 312,
    'SessionOptionsAppendExecutionProvider_V2': 304,
}
FLOAT = 1


def field(number, value):
    """One protobuf field: a varint for int, length-delimited for bytes."""
    def varint(n):
        out = b''
        while n > 127:
            out += bytes([n & 127 | 128])
            n >>= 7
        return out + bytes([n])
    if isinstance(value, int):
        return varint(number << 3) + varint(value)
    return varint(number << 3 | 2) + varint(len(value)) + value


def model():
    """y = x * x + x for four floats, as a serialized ONNX ModelProto."""
    def value(name):
        shape = field(1, field(1, 4))
        return field(1, name) + field(2, field(1, field(1, FLOAT) + field(2, shape)))
    def node(kind, inputs, output):
        return b''.join(field(1, name) for name in inputs) + field(2, output) + field(4, kind)
    graph = (field(1, node(b'Mul', [b'x', b'x'], b'xx')) + field(1, node(b'Add', [b'xx', b'x'], b'y'))
             + field(2, b'check') + field(11, value(b'x')) + field(12, value(b'y')))
    return field(1, 8) + field(7, graph) + field(8, field(1, b'') + field(2, 13))


class Runtime:
    def __init__(self, path):
        class Base(ctypes.Structure):
            _fields_ = [('GetApi', ctypes.CFUNCTYPE(ctypes.c_void_p, ctypes.c_uint32)),
                        ('GetVersionString', ctypes.CFUNCTYPE(ctypes.c_char_p))]
        library = ctypes.CDLL(str(path))
        library.OrtGetApiBase.restype = ctypes.POINTER(Base)
        base = library.OrtGetApiBase().contents
        self.version = base.GetVersionString().decode()
        table = base.GetApi(API_VERSION)
        if not table:
            raise RuntimeError(f'ONNX Runtime {self.version} has no C API {API_VERSION}')
        self.table = ctypes.cast(table, ctypes.POINTER(ctypes.c_void_p))
        self.env = self.create('CreateEnv', 3, b'check')

    def function(self, name, result):
        return ctypes.CFUNCTYPE(result)(self.table[API[name]])

    def call(self, name, *arguments):
        status = self.function(name, ctypes.c_void_p)(*arguments)
        if status:
            message = self.function('GetErrorMessage', ctypes.c_char_p)(ctypes.c_void_p(status))
            raise RuntimeError(message.decode(errors='replace'))

    def create(self, name, *arguments):
        out = ctypes.c_void_p()
        self.call(name, *arguments, ctypes.byref(out))
        return out

    def register(self, name, path):
        self.call('RegisterExecutionProviderLibrary', self.env, name.encode(), str(path).encode())

    def devices(self, provider):
        array, count = ctypes.POINTER(ctypes.c_void_p)(), ctypes.c_size_t()
        self.call('GetEpDevices', self.env, ctypes.byref(array), ctypes.byref(count))
        name = self.function('EpDevice_EpName', ctypes.c_char_p)
        return [array[i] for i in range(count.value)
                if name(ctypes.c_void_p(array[i])).decode() == provider]

    def run(self, device):
        options = self.create('CreateSessionOptions')
        self.call('AddSessionConfigEntry', options, b'session.disable_cpu_ep_fallback', b'1')
        self.call('SessionOptionsAppendExecutionProvider_V2', options, self.env,
                  (ctypes.c_void_p * 1)(device), ctypes.c_size_t(1), None, None, ctypes.c_size_t(0))
        data = model()
        session = self.create('CreateSessionFromArray', self.env, data, ctypes.c_size_t(len(data)), options)
        memory = self.create('CreateCpuMemoryInfo', 0, 0)
        source, shape = (ctypes.c_float * 4)(0, 1, 2, -3), (ctypes.c_int64 * 1)(4)
        tensor = self.create('CreateTensorWithDataAsOrtValue', memory, source,
                             ctypes.c_size_t(ctypes.sizeof(source)), shape, ctypes.c_size_t(1), FLOAT)
        output = ctypes.c_void_p()
        self.call('Run', session, None, (ctypes.c_char_p * 1)(b'x'), ctypes.byref(tensor), ctypes.c_size_t(1),
                  (ctypes.c_char_p * 1)(b'y'), ctypes.c_size_t(1), ctypes.byref(output))
        result = self.create('GetTensorMutableData', output)
        values = list(ctypes.cast(result, ctypes.POINTER(ctypes.c_float))[:4])
        if values != [0, 2, 6, 6]:
            raise RuntimeError(f'wrong result {values}')


def check_direct(path, run):
    """OpenVINO through its C API on the CPU, as the app uses it when the plugin has no CPU device."""
    class Property(ctypes.Structure):
        _fields_ = [('key', ctypes.c_char_p), ('value', ctypes.c_char_p)]
    class Shape(ctypes.Structure):
        _fields_ = [('rank', ctypes.c_int64), ('dims', ctypes.POINTER(ctypes.c_int64))]
    library = ctypes.CDLL(str(path))
    library.ov_get_last_err_msg.restype = ctypes.c_char_p
    def call(name, *arguments):
        status = getattr(library, name)(*arguments)
        if status:
            raise RuntimeError(f'{name} failed ({status}): {(library.ov_get_last_err_msg() or b"").decode()}')
    def create(name, *arguments):
        result = ctypes.c_void_p()
        call(name, *arguments, ctypes.byref(result))
        return result
    core = create('ov_core_create')
    if not run:
        return
    with tempfile.NamedTemporaryFile(suffix='.onnx') as file:
        file.write(model())
        file.flush()
        properties = (Property * 1)((b'INFERENCE_PRECISION_HINT', b'f32'))
        compiled = create('ov_core_compile_model_from_file_props', core, file.name.encode(), b'CPU',
                          ctypes.c_size_t(1), properties)
    request = create('ov_compiled_model_create_infer_request', compiled)
    source = (ctypes.c_float * 4)(0, 1, 2, -3)
    shape = Shape(1, (ctypes.c_int64 * 1)(4))
    call('ov_infer_request_set_input_tensor_by_index', request, ctypes.c_size_t(0),
         create('ov_tensor_create_from_host_ptr', 4, shape, source))  # 4 is F32
    call('ov_infer_request_infer', request)
    result = create('ov_tensor_data', create('ov_infer_request_get_output_tensor_by_index', request, ctypes.c_size_t(0)))
    values = list(ctypes.cast(result, ctypes.POINTER(ctypes.c_float))[:4])
    if values != [0, 2, 6, 6]:
        raise RuntimeError(f'wrong result {values}')


def check_origin(plugin):
    """The plugin's own libraries must come from its folder, not from a copy elsewhere (LD_LIBRARY_PATH)."""
    folder = plugin.parent.resolve()
    ours = {path.name for path in folder.glob('*.so*')}
    loaded = {Path(line.split(maxsplit=5)[5].strip()) for line in open('/proc/self/maps') if '/' in line}
    for path in sorted(loaded):
        if path.name in ours and path.parent.resolve() != folder:
            raise RuntimeError(f'it loaded {path} instead of the copy in {folder}')


def check(resources, run=False):
    """Returns {provider: devices}; raises RuntimeError naming the provider that does not work."""
    runtime = Runtime(resources / RUNTIME)
    intel = 'GenuineIntel' in Path('/proc/cpuinfo').read_text()
    found, ran = {}, []
    for provider, file in PLUGINS.items():
        try:
            if not (resources / file).is_file():
                raise RuntimeError(f'{file} is missing')
            runtime.register(provider, resources / file)
            check_origin(resources / file)
            devices = runtime.devices(provider)
            if not devices and (intel or provider != 'OpenVINOExecutionProvider'):
                raise RuntimeError('it offers no device')
            if run and devices:
                # OpenVINO lists the Intel GPU first where there is one; the CPU is always last.
                runtime.run(devices[-1])
                ran.append(provider)
        except RuntimeError as error:
            raise RuntimeError(f'{provider} does not work with ONNX Runtime {runtime.version}: {error}') from None
        found[provider] = len(devices)
    try:
        if not (resources / OPENVINO_C).is_file():
            raise RuntimeError(f'{OPENVINO_C} is missing')
        check_direct(resources / OPENVINO_C, run)
        check_origin(resources / OPENVINO_C)
        if run:
            ran.append('OpenVINO without the plugin')
    except (RuntimeError, OSError) as error:
        raise RuntimeError(f'OpenVINO without its plugin does not work: {error}') from None
    return {'onnxruntime': runtime.version, 'devices': found, 'ran_a_model': ran}


def download(folder):
    source = (ROOT / 'src-tauri/build.rs').read_text()
    linux = source[source.index('("linux", "x86_64") => vec!['):source.index('("linux", "aarch64") => vec![')]
    base = re.search(r'"(https://huggingface\.co/[^"]+/)"', source)[1]
    folder.mkdir(parents=True)
    for remote, name, digest in re.findall(r'"([^"]+\.so)",\s*"([^"]+\.so)",\s*"([0-9a-f]{64})"', linux):
        with urllib.request.urlopen(base + remote, timeout=60) as response:
            data = response.read()
        if hashlib.sha256(data).hexdigest() != digest:
            raise RuntimeError(remote + ' does not match the hash in build.rs')
        (folder / name).write_bytes(data)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('resources', type=Path)
    parser.add_argument('--run', action='store_true')
    parser.add_argument('--download', action='store_true')
    args = parser.parse_args()
    resources = args.resources.absolute()
    try:
        if args.download:
            download(resources)
            return
        print(check(resources, args.run))
    except (RuntimeError, OSError) as error:
        sys.exit(f'::error::{error}')


if __name__ == '__main__':
    main()
