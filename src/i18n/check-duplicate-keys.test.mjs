import { describe, expect, it } from 'vitest';
import { duplicateKeys } from './check-duplicate-keys.mjs';

describe('duplicateKeys', () => {
  it('finds a key repeated in the same object, with its path and line', () => {
    const text = '{\n  "editor": {\n    "a": "x",\n    "a": "y"\n  },\n  "history": {},\n  "history": {}\n}\n';
    expect(duplicateKeys(text)).toEqual([
      { path: 'editor.a', line: 4 },
      { path: 'history', line: 7 },
    ]);
  });

  it('ignores equal keys in different objects and braces or colons inside strings', () => {
    const text = JSON.stringify(
      { a: { title: '{{count}} steps: "x"' }, b: { title: '} {', list: [{ title: 1 }, { title: 2 }] } },
      null,
      2,
    );
    expect(duplicateKeys(text)).toEqual([]);
  });
});
