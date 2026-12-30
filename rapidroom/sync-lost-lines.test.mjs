import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

const SCRIPT = join(import.meta.dirname, 'sync-lost-lines.mjs');

const write = (dir, files) => {
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  }
};

// Upstream has two commits; the working tree is "our" copy of the second.
function repo(t, { before, after, ours }) {
  const dir = mkdtempSync(join(tmpdir(), 'sync-lost-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const git = (...args) =>
    execFileSync('git', ['-C', dir, '-c', 'user.name=t', '-c', 'user.email=t@example.com', ...args])
      .toString()
      .trim();
  git('init', '-q');
  const commit = (files) => {
    write(dir, files);
    git('add', '-A');
    git('commit', '-qm', 'upstream', '--no-gpg-sign');
    return git('rev-parse', 'HEAD');
  };
  const range = [commit(before), commit(after)];
  write(dir, ours);
  const run = (...args) => {
    const done = spawnSync('node', [SCRIPT, ...range, ...args], { cwd: dir, encoding: 'utf8' });
    return { code: done.status, out: done.stdout, err: done.stderr };
  };
  const found = (...args) => JSON.parse(run('--json', ...args).out).findings;
  return { dir, range, run, found };
}

const names = (findings) => findings.filter((f) => f.name).map((f) => `${f.kind} ${f.name}: ${f.why}`);
const lines = (findings) => findings.flatMap((f) => (f.lines ?? []).map((l) => l.text));

const OPS = `export const deleteAlbums = async (ids: string[]) => {
  await removeAll(ids);
};
`;
const MENU_BEFORE = `export const menu = (ids: string[]) => ids.length;
`;
const MENU_AFTER = `import { deleteAlbums } from './ops';
export const menu = (ids: string[]) => {
  askUser({
    confirmOnEnter: false,
    onConfirm: () => void deleteAlbums(ids),
  });
  return ids.length;
};
`;
// Takes the option but is never given it, like our delete dialog.
const MODAL = `interface Props {
  confirmOnEnter?: boolean;
  onConfirm(): void;
}
export function Modal({ confirmOnEnter = true, onConfirm }: Props) {
  useKey(() => confirmOnEnter && onConfirm(), [onConfirm, confirmOnEnter]);
}
`;

test('a lost option, a function nobody calls and their lines', (t) => {
  const { run, found } = repo(t, {
    before: { 'src/menu.ts': MENU_BEFORE, 'src/Modal.tsx': MODAL },
    after: { 'src/menu.ts': MENU_AFTER, 'src/ops.ts': OPS },
    ours: {
      'src/menu.ts': `export const menu = (ids: string[]) => {
  askUser({
    onConfirm: () => void ourDelete(ids),
  });
  return ids.length;
};
`,
      // ours keeps the function but lost the call
      'src/ops.ts': OPS.replace('export ', ''),
    },
  });
  const findings = found();
  assert.deepEqual(names(findings), ['property confirmOnEnter: never set', 'function deleteAlbums: nobody calls it']);
  assert.ok(lines(findings).includes('confirmOnEnter: false,'));
  assert.equal(run().code, 1);
});

test('nothing to report when ours has it, also rewrapped, moved or renamed to another folder', (t) => {
  const { run } = repo(t, {
    before: { 'src/menu.ts': MENU_BEFORE },
    after: { 'src/menu.ts': MENU_AFTER, 'src/ops.ts': OPS, 'src/Modal.tsx': MODAL },
    ours: {
      'src/menu.ts': MENU_BEFORE,
      'src/elsewhere/menu.ts': MENU_AFTER.replace('void deleteAlbums(ids),', 'void deleteAlbums(\n      ids,\n    ),'),
    },
  });
  const done = run();
  assert.equal(done.code, 0, done.out);
  assert.match(done.out, /nothing new \(0 lines, 0 names, 0 texts; 0 accepted\)/);
});

test('commands, settings, shortcuts and texts', (t) => {
  const lib = (...commands) => `mod app;
pub fn run() {
    builder().invoke_handler(tauri::generate_handler![
        #[cfg(unix)]
        app::open_photo,
        ${commands.map((c) => `app::${c},`).join('\n        ')}
    ]);
}
`;
  const invokes = (extra) => `export enum Invokes {
  OpenPhoto = 'open_photo',
  ${extra}
}
`;
  const settings = (field) => `pub struct AppSettings {
    pub theme_name: String,
    ${field}
}
`;
  const keys = (action) => `export const KEYBIND_DEFINITIONS = [{ action: 'open_image' }, ${action}];
`;
  const en = (menu) => JSON.stringify({ menu });
  const { found } = repo(t, {
    before: {
      'src-tauri/src/lib.rs': lib(),
      'src-tauri/src/app/settings.rs': settings(''),
      'src/types/invokes.ts': invokes(''),
      'src/utils/keyboardUtils.ts': keys(''),
      'src/i18n/locales/en.json': en({ open: 'Open' }),
      'src/menu.ts': `export const label = () => t('menu.open');\n`,
    },
    after: {
      'src-tauri/src/lib.rs': lib('empty_trash', 'count_photos'),
      'src-tauri/src/app/settings.rs': settings('pub ask_before_delete: bool,'),
      'src/types/invokes.ts': invokes(`EmptyTrash = 'empty_trash',\n  CountPhotos = 'count_photos',`),
      'src/utils/keyboardUtils.ts': keys("{ action: 'target_album' }"),
      'src/i18n/locales/en.json': en({ open: 'Open', add_one: 'Add one', add_other: 'Add to Library' }),
      'src/menu.ts': `export const label = () => [t('menu.open'), t('menu.add', { count: 2 })];
export const trash = () => invoke(Invokes.EmptyTrash);
`,
    },
    ours: {
      // the list is wrapped in our own macro
      'src-tauri/src/lib.rs': lib('empty_trash').replace('tauri::generate_handler!', 'rapidroom::commands!'),
      'src-tauri/src/app/settings.rs': settings(''),
      'src/types/invokes.ts': invokes(`EmptyTrash = 'empty_trash',`),
      'src/utils/keyboardUtils.ts': keys(''),
      'src/menu.ts': `export const label = () => t('menu.open');\n`,
    },
  });
  const findings = found();
  assert.deepEqual(
    names(findings).filter((n) => !n.startsWith('function ')),
    [
      'property ask_before_delete: never used',
      'command count_photos: not registered',
      'command empty_trash: never invoked',
      'property count: never used',
      'shortcut target_album: no shortcut of this name',
    ],
  );
  assert.deepEqual(
    findings.filter((f) => f.kind === 'text').map((f) => `${f.key} ${f.value}`),
    ['menu.add Add to Library'],
  );
});

test('a text we build from parts counts as shown', (t) => {
  const { found } = repo(t, {
    before: { 'src/i18n/locales/en.json': '{}', 'src/a.ts': '' },
    after: {
      'src/i18n/locales/en.json': JSON.stringify({ tool: { mode: { erase: 'Erase' } } }),
      'src/a.ts': `export const a = () => t('tool.mode.erase');\n`,
    },
    ours: { 'src/a.ts': 'export const a = (mode: string) => t(`tool.mode.${mode}`);\n' },
  });
  assert.deepEqual(
    found().filter((f) => f.kind === 'text'),
    [],
  );
});

test('comments, strings, tests and lines upstream already had are left alone', (t) => {
  const shared = 'export const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);\n';
  const { run } = repo(t, {
    before: { 'src/a.ts': shared },
    after: {
      'src/a.ts': shared,
      // the same line again in a new file, a comment and a test
      'src/b.ts': `${shared}// recomputeEverything({ force: true });\n`,
      'src/b.test.ts': 'recomputeEverything({ force: true });\n',
      'src-tauri/src/c.rs': '#[cfg(test)]\nmod tests {\n    fn recompute_everything() { assert_eq!(1, 1); }\n}\n',
    },
    ours: { 'src/a.ts': '', 'src/b.ts': '', 'src-tauri/src/c.rs': '' },
  });
  assert.equal(run().code, 0);
});

test('the accepted list: lines and names of that file only, and every entry says why', (t) => {
  const change = 'export const go = () => {\n  startTheEngine({ slowly: true });\n};\n';
  const { dir, run, found } = repo(t, {
    before: { 'src/a/mod.ts': '', 'src/b/mod.ts': '' },
    after: { 'src/a/mod.ts': change, 'src/b/mod.ts': change.replace('go', 'stop').replace('slowly', 'safely') },
    ours: { 'src/a/mod.ts': '', 'src/b/mod.ts': '' },
  });
  const entry = {
    file: 'src/a/mod.ts',
    issue: 7,
    reason: 'Our own engine starts by itself.',
    // indented and quoted differently: matching goes by the words
    lines: ['export const go = () => {', 'startTheEngine({slowly: true})'],
    names: ['slowly'],
  };
  const list = (entries) => write(dir, { 'rapidroom/sync-lost-accepted.json': JSON.stringify(entries) });
  list([entry]);
  assert.deepEqual(
    found().map((f) => f.file),
    found().map(() => 'src/b/mod.ts'),
  );
  assert.ok(lines(found()).includes('startTheEngine({ safely: true });'));
  for (const broken of [{ reason: '' }, { issue: undefined }, { lines: [], names: [] }]) {
    list([{ ...entry, ...broken }]);
    const done = run();
    assert.equal(done.code, 2);
    assert.match(done.err, /accepted entry 1/);
  }
});

test('a wrong call exits 2, also through a link to the script', (t) => {
  const { dir, range } = repo(t, { before: { 'src/a.ts': '' }, after: { 'src/a.ts': 'x\n' }, ours: {} });
  const link = join(dir, 'link.mjs');
  symlinkSync(SCRIPT, link);
  for (const args of [[range[0]], [range[0], 'no-such-commit'], [...range, '--jsno']]) {
    assert.equal(spawnSync('node', [link, ...args], { cwd: dir }).status, 2, args.join(' '));
  }
});
