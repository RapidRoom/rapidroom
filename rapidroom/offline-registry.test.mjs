// The offline model list must name the files and checksums the application downloads.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';

const ai = new URL('../src-tauri/src/ai/', import.meta.url);
const read = (file) => readFileSync(new URL(file, ai), 'utf8');
const registry = JSON.parse(readFileSync(new URL('models/offline-registry.json', import.meta.url), 'utf8'));

// Downloaded on other systems only: Linux never picks these variants.
const NOT_ON_LINUX = ['birefnet_general_lite_rapidraw_fp16.onnx', 'lama_rapidraw.onnx'];

function appModels() {
  const found = new Map();
  const add = (file, sha) => {
    assert.ok(!found.has(file), `${file} is declared twice`);
    found.set(file, sha ?? null);
  };
  const models = read('models.rs');
  const constants = new Map([...models.matchAll(/const (\w+): &str =\s*"([^"]+)";/g)].map((m) => [m[1], m[2]]));
  for (const [name, file] of constants) {
    if (name.endsWith('_FILENAME')) add(file, constants.get(name.replace(/_FILENAME$/, '_SHA256')));
  }
  // `ModelAsset` literals with their values written out, and the denoise `Model`s.
  for (const source of [models, read('tree_denoise.rs'), read('okeinla_denoise.rs')]) {
    const literal =
      /\bfile(?:name)?: "([^"]+)",\s*(?:url: std::borrow::Cow::Borrowed\(\s*"[^"]+",?\s*\),\s*)?sha256: (?:Some\()?"([0-9a-f]{64})"/g;
    for (const [, file, sha] of source.matchAll(literal)) add(file, sha);
  }
  return found;
}

test('every checksum in the application is one this test can read', () => {
  const written = readdirSync(ai)
    .filter((file) => file.endsWith('.rs'))
    .flatMap((file) => read(file).match(/"[0-9a-f]{64}"/g) ?? []);
  const readable = [...appModels().values()].filter(Boolean);
  assert.deepEqual(written.map((sha) => sha.slice(1, -1)).sort(), readable.sort());
});

test('the offline registry lists what the application downloads on Linux', () => {
  const expected = [...appModels()].filter(([file]) => !NOT_ON_LINUX.includes(file));
  const listed = registry.assets.map((asset) => [asset.file, asset.application_pin ? asset.sha256 : null]);
  assert.deepEqual(Object.fromEntries(listed), Object.fromEntries(expected));
  assert.equal(listed.length, expected.length, 'a file is listed twice');
});
