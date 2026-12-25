import ts from 'typescript';
import { expect, it } from 'vitest';

// Rust drops a key it doesn't know on every save, so the frontend's setting is silently not kept.
// The other way round, a key only Rust knows is usually one the frontend lost or renamed.

// Only the frontend knows these, so they are never saved.
const TYPESCRIPT_ONLY = [
  'groupPreferredType', // only read, to convert old settings files
  // Left out of the saved filter on purpose (persistedFilterCriteria).
  'filterCriteria.editedSinceExport',
  'filterCriteria.noKeywords', // saved as the `kw:none` pill in libraryFilter
  'filterCriteria.sharpness',
  'sortCriteria.label', // never set
  // Video layout only; saved in videoWorkspace, which Rust keeps as it is.
  ...['workspace', 'rapidroomWorkspaceBackup'].flatMap((key) =>
    ['portraitSplit', 'timelineCollapsed', 'timelineHeight', 'viewerWidth'].map((field) => `${key}.${field}`),
  ),
];

// Only Rust declares these. The frontend sends them back as it got them.
const RUST_ONLY = [
  // Migrations Rust has already run.
  'aiCacheLimitsMigratedV1',
  'keywordSetsMigratedV1',
  'linuxGpuOptimizationMigratedV1',
  'linuxWgpuRendererMigratedV1',
  // Used by the Settings screen without being declared.
  'applyPreprocessingToNonRaws',
  'imageCacheSize',
  'rawPreprocessingColorNr',
  'thumbnailWorkerThreads',
  'useAppleRaw9',
  'taggingThreadCount', // no control; only set in the settings file
];

const rustFiles = import.meta.glob<string>('../../../src-tauri/src/**/*.rs', {
  query: '?raw',
  import: 'default',
  eager: true,
});

interface RustStruct {
  file: string;
  attributes: string;
  body: string;
}

const rustStructs = new Map<string, RustStruct[]>();
for (const [file, source] of Object.entries(rustFiles)) {
  const lines = source.split('\n');
  lines.forEach((line, start) => {
    const name = line.match(/^(?:pub(?:\([^)]*\))? )?struct (\w+) \{$/)?.[1];
    if (!name) return;
    let top = start;
    while (top > 0 && /^(#\[|\/\/)/.test(lines[top - 1])) top -= 1;
    const end = lines.indexOf('}', start);
    const found = {
      file,
      attributes: lines.slice(top, start).join('\n'),
      body: lines.slice(start + 1, end).join('\n'),
    };
    rustStructs.set(name, [...(rustStructs.get(name) ?? []), found]);
  });
}

/** The struct a field's type names, also inside `Option` or `Vec`; free-form types give nothing. */
function rustStruct(type: string, from: string): RustStruct | undefined {
  const path = type.replace(/^(?:(?:Option|Vec)<)+/, '').replace(/>+$/, '');
  const modules = path.split('::');
  // serde_json's, not a struct of ours with the same name.
  if (modules.at(-1) === 'Value') return undefined;
  const found = rustStructs.get(modules.pop()!) ?? [];
  const local = found.filter(({ file }) => file === from);
  const inModule = found.filter(({ file }) => file.endsWith(`/${modules.at(-1)}.rs`));
  const candidates = local.length ? local : inModule.length ? inModule : found;
  if (candidates.length > 1) throw new Error(`Several Rust structs are named ${path}`);
  return candidates[0];
}

/** The keys a struct is saved with, and each one's type. */
function rustFields({ attributes, body }: RustStruct): Map<string, string> {
  const camelCase = attributes.includes('rename_all = "camelCase"');
  const fields = new Map<string, string>();
  let above = '';
  for (const line of body.split('\n')) {
    if (/^\s*\/\//.test(line)) continue;
    const field = line.match(/^ {4}(?:pub(?:\([^)]*\))? )?(\w+): (.+),$/);
    if (!field) {
      above += line;
      continue;
    }
    // A field that is never written back loses the value as well.
    if (!/\bskip(_serializing)?\b(?!_)/.test(above)) {
      const plain = camelCase ? field[1].replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase()) : field[1];
      fields.set(above.match(/\brename = "(\w+)"/)?.[1] ?? plain, field[2]);
    }
    above = '';
  }
  return fields;
}

const program = ts.createProgram(['src/types/settings.ts'], {
  strict: true,
  noEmit: true,
  skipLibCheck: true,
  target: ts.ScriptTarget.ES2022,
  module: ts.ModuleKind.ESNext,
  moduleResolution: ts.ModuleResolutionKind.Bundler,
  jsx: ts.JsxEmit.ReactJSX,
  types: [],
});
const checker = program.getTypeChecker();

/** The object type behind optional values and arrays. */
function objectType(type: ts.Type): ts.Type {
  const value = checker.getNonNullableType(type);
  const element = checker.isArrayType(value) ? checker.getTypeArguments(value as ts.TypeReference)[0] : undefined;
  return element ? objectType(element) : value;
}

const typescriptOnly: string[] = [];
const rustOnly: string[] = [];
const compared: string[] = [];

function compare(type: ts.Type, struct: RustStruct, path: string) {
  const rust = rustFields(struct);
  const properties = checker.getPropertiesOfType(type);
  for (const property of properties) {
    const rustType = rust.get(property.name);
    if (!rustType) {
      typescriptOnly.push(path + property.name);
      continue;
    }
    // `Value`, maps and plain values are kept as they are.
    const nested = rustStruct(rustType, struct.file);
    if (!nested) continue;
    const nestedType = objectType(checker.getTypeOfSymbol(property));
    if (!(nestedType.flags & ts.TypeFlags.Object)) continue;
    compared.push(path + property.name);
    compare(nestedType, nested, `${path}${property.name}.`);
  }
  const known = new Set(properties.map((property) => property.name));
  for (const key of rust.keys()) if (!known.has(key)) rustOnly.push(path + key);
}

it('the frontend and the Rust settings save the same keys, also in nested objects', () => {
  const settings = program
    .getSourceFile('src/types/settings.ts')!
    .statements.find(
      (node): node is ts.InterfaceDeclaration => ts.isInterfaceDeclaration(node) && node.name.text === 'AppSettings',
    )!;
  compare(
    checker.getTypeAtLocation(settings),
    rustStruct('AppSettings', '../../../src-tauri/src/app/settings.rs')!,
    '',
  );
  // An import that stops resolving would make a nested object pass unchecked.
  expect(compared).toEqual(expect.arrayContaining(['workspace', 'copyPasteSettings', 'exportPresets', 'immich']));
  expect(typescriptOnly.sort()).toEqual([...TYPESCRIPT_ONLY].sort());
  expect(rustOnly.sort()).toEqual([...RUST_ONLY].sort());
});
