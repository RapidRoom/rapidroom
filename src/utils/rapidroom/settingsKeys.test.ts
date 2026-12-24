import ts from 'typescript';
import { expect, it } from 'vitest';
import rustSettings from '../../../src-tauri/src/app/settings.rs?raw';
import typescriptSettings from '../../types/settings.ts?raw';

// Rust drops a key it doesn't know on every save, so the frontend's setting is silently not kept.

// Only read, to convert old settings files; never saved again.
const LEGACY = ['groupPreferredType'];

function typescriptKeys(): string[] {
  const file = ts.createSourceFile('settings.ts', typescriptSettings, ts.ScriptTarget.Latest, true);
  const settings = file.statements.find(
    (node): node is ts.InterfaceDeclaration => ts.isInterfaceDeclaration(node) && node.name.text === 'AppSettings',
  );
  return settings!.members.map((member) => member.name!.getText(file));
}

function rustKeys(): Set<string> {
  const body = rustSettings.match(/pub struct AppSettings \{\n([\s\S]*?)\n\}/)![1];
  const keys = new Set<string>();
  let attributes = '';
  for (const line of body.split('\n')) {
    const field = line.match(/^ {4}pub(?:\(crate\))? (\w+):/);
    if (!field) {
      attributes += line;
      continue;
    }
    // A field that is never written back loses the value as well.
    if (!/\bskip(_serializing)?\b(?!_)/.test(attributes)) {
      const renamed = attributes.match(/\brename = "(\w+)"/);
      keys.add(renamed?.[1] ?? field[1].replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase()));
    }
    attributes = '';
  }
  return keys;
}

it('every setting the frontend knows is kept by the Rust settings', () => {
  const rust = rustKeys();
  expect(typescriptKeys().filter((key) => !rust.has(key))).toEqual(LEGACY);
});
