import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const workflow = readFileSync(new URL('../.github/workflows/agent-build.yml', import.meta.url), 'utf8');

test('agent builds isolate Rust caches by repository input', () => {
  const rustCache = workflow.match(/- name: Rust cache[\s\S]*?(?=\n      - uses: actions\/setup-node)/)?.[0];
  assert.ok(rustCache);
  assert.match(rustCache, /shared-key:.*\$\{\{ inputs\.repo \}\}/);
});
