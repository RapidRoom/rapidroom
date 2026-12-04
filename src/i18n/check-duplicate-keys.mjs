// Duplicate keys in a JSON object are legal to parse (the last one wins), so neither the extractor nor the
// runtime check notices them. They appear when two branches add the same strings and git merges both.
// RapidRoom overlays fail on them; upstream's top-level catalogs are only reported, since they stay
// byte-identical to upstream.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

/** Every key that appears twice in the same JSON object, with its dotted path and 1-based line. */
export function duplicateKeys(text) {
  const duplicates = [];
  const stack = [];
  let line = 1;
  let i = 0;
  const readString = () => {
    let value = '';
    for (i += 1; i < text.length && text[i] !== '"'; i += 1) {
      if (text[i] === '\\') i += 1;
      value += text[i];
    }
    i += 1;
    return value;
  };
  while (i < text.length) {
    const char = text[i];
    if (char === '"') {
      const startLine = line;
      const value = readString();
      let next = i;
      while (/\s/.test(text[next] ?? '')) next += 1;
      const object = stack[stack.length - 1];
      if (text[next] === ':' && object) {
        if (object.keys.has(value)) {
          duplicates.push({ path: [...object.path, value].join('.'), line: startLine });
        }
        object.keys.add(value);
        object.lastKey = value;
      }
      continue;
    }
    if (char === '\n') line += 1;
    if (char === '{') {
      const parent = stack[stack.length - 1];
      stack.push({ keys: new Set(), path: parent ? [...parent.path, parent.lastKey ?? '[]'] : [] });
    } else if (char === '}') {
      stack.pop();
    } else if (char === '[') {
      stack.push(null);
    } else if (char === ']') {
      stack.pop();
    }
    i += 1;
  }
  return duplicates;
}

const localeDir = path.join(path.dirname(fileURLToPath(import.meta.url)), 'locales');

const scan = (dir) =>
  fs
    .readdirSync(dir)
    .filter((name) => name.endsWith('.json'))
    .sort()
    .flatMap((name) => {
      const file = path.join(dir, name);
      return duplicateKeys(fs.readFileSync(file, 'utf8')).map(
        (d) => `${path.relative(process.cwd(), file)}:${d.line} ${d.path}`,
      );
    });

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const upstream = scan(localeDir);
  const overlays = scan(path.join(localeDir, 'rapidroom'));
  upstream.forEach((found) => console.warn(`warning: duplicate key in upstream catalog (report upstream): ${found}`));
  if (overlays.length > 0) {
    console.error(`Duplicate keys in RapidRoom overlays (${overlays.length}):`);
    overlays.forEach((found) => console.error(`- ${found}`));
    process.exitCode = 1;
  } else {
    console.log('No duplicate keys in the RapidRoom overlays.');
  }
}
