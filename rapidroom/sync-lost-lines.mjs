#!/usr/bin/env node
// Shows what a sync with upstream lost: see "What the sync lost" in UPSTREAM-SYNC.md.
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, realpathSync, statSync } from 'node:fs';
import { join } from 'node:path';

const USAGE = `usage: node rapidroom/sync-lost-lines.mjs <old upstream> <new upstream> [--json] [--full] [--accepted <file>]

Compares what upstream added between the two commits with the working tree.
Exit 0: nothing new. Exit 1: something to look at. Exit 2: wrong call.
  --json             every finding with all its lines
  --full             print all lines and names, not only the first ones
  --accepted <file>  default: rapidroom/sync-lost-accepted.json of the checkout`;

const CODE = /\.(rs|ts|tsx|js|jsx|mjs|wgsl|css|kt)$/;
const ROOTS = /^(src|src-tauri)\//;
const NOT_CODE =
  /(^|\/)(locales|schemas|target|node_modules|dist|test|tests|__tests__)\/|\.(test|spec)\.|_tests?\.rs$|\.d\.ts$/;
const isCode = (path) => ROOTS.test(path) && CODE.test(path) && !NOT_CODE.test(path);
const EN = 'src/i18n/locales/en.json';
const OVERLAY_EN = 'src/i18n/locales/rapidroom/en.json';

const WORDS = /[A-Za-z_]\w*/g;
const PLURAL = /_(zero|one|two|few|many|other)$/;

// Blanks comments, and text in quotes when `strings` is false. Line numbers stay.
function scan(text, rust, strings) {
  let out = '';
  let i = 0;
  const depth = []; // open `${` inside template literals
  const blank = (s) => s.replace(/[^\n]/g, ' ');
  const take = (end, keep) => {
    const part = text.slice(i, end);
    out += keep ? part : blank(part);
    i = end;
  };
  const template = () => {
    let j = i;
    while (j < text.length && text[j] !== '`' && !text.startsWith('${', j)) j += text[j] === '\\' ? 2 : 1;
    take(j, strings);
    if (text[i] === '`') take(i + 1, true);
    else if (text.startsWith('${', i)) {
      take(i + 2, true);
      depth.push(0);
    }
  };
  while (i < text.length) {
    const c = text[i];
    if (c === '/' && text[i + 1] === '/' && text[i - 1] !== '\\') {
      const end = text.indexOf('\n', i);
      take(end < 0 ? text.length : end, false);
    } else if (c === '/' && text[i + 1] === '*' && text[i - 1] !== '\\') {
      const end = text.indexOf('*/', i + 2);
      take(end < 0 ? text.length : end + 2, false);
    } else if (rust && c === 'r' && /^r#*"/.test(text.slice(i, i + 8)) && !/\w/.test(text[i - 1] ?? '')) {
      const hashes = /^r(#*)"/.exec(text.slice(i, i + 8))[1];
      take(i + hashes.length + 2, true);
      const end = text.indexOf(`"${hashes}`, i);
      take(end < 0 ? text.length : end, strings);
      take(Math.min(text.length, i + 1 + hashes.length), true);
    } else if (rust && c === "'") {
      const char = /^'(\\[^'\n]{1,8}|[^\\'\n])'/.exec(text.slice(i, i + 12));
      if (char) take(i + char[0].length, strings);
      else take(i + 1, true);
    } else if (c === '"' || (!rust && c === "'")) {
      let j = i + 1;
      while (j < text.length && text[j] !== c && (rust || text[j] !== '\n')) j += text[j] === '\\' ? 2 : 1;
      if (text[j] !== c) {
        take(i + 1, true); // an apostrophe in JSX text
      } else {
        take(i + 1, true);
        take(j, strings);
        take(i + 1, true);
      }
    } else if (!rust && c === '`') {
      take(i + 1, true);
      template();
    } else if (depth.length && c === '{') {
      depth[depth.length - 1] += 1;
      take(i + 1, true);
    } else if (depth.length && c === '}') {
      if (depth[depth.length - 1] === 0) {
        depth.pop();
        take(i + 1, true);
        template();
      } else {
        depth[depth.length - 1] -= 1;
        take(i + 1, true);
      }
    } else {
      take(i + 1, true);
    }
  }
  return out;
}

// Without spaces, one kind of quote and no trailing commas: what a formatter may change.
const tight = (code) =>
  code
    .replace(/\s+/g, '')
    .replace(/["`]/g, "'")
    .replace(/,(?=[)\]}])/g, '');
const norm = (line) => tight(line).replace(/[,;]+$/, '');

// Lines that say nothing about behaviour.
const dull = (raw, normal) => {
  const s = raw.trim();
  return (
    normal.length < 12 ||
    !/[A-Za-z]{3}/.test(normal) ||
    /^(\/\/|\/\*|\*|\{\/\*|import\b|use\s|pub use\s|mod\s|pub mod\s|#\[|\} from\b|export \*)/.test(s) ||
    /^(className|class|style|d|viewBox|transition|initial|animate|exit)[=:]/.test(s) ||
    /^(console\.\w+|log::\w+!|(error|warn|info|debug|trace)!)\(/.test(s) ||
    /^['"`][^'"`]*['"`][,;]?$/.test(s) || // a lone string: CSS classes, messages
    /^[\w$]+,?$/.test(s) // a lone name in a list
  );
};

function parse(path, text) {
  const rust = path.endsWith('.rs');
  let full = scan(text, rust, true);
  let bare = scan(text, rust, false);
  const tests = rust
    ? /#\[cfg\((all\()?test\b[^\n]*\n(\s*#\[[^\n]*\n)*\s*(pub(\([a-z]+\))? )?mod \w+\s*\{/.exec(bare)
    : null;
  if (tests) {
    full = full.slice(0, tests.index);
    bare = bare.slice(0, tests.index);
  }
  const raw = text.split('\n');
  const code = full.split('\n');
  const bareLines = bare.split('\n');
  const kept = [];
  for (let n = 0; n < code.length; n += 1) {
    if (code[n].trim()) kept.push({ n: n + 1, raw: raw[n].trim(), normal: norm(code[n]), bare: bareLines[n] });
  }
  // Without imports and re-exports, which are not uses.
  const used = bare
    .replace(/^\s*(import|export)\s+(type\s+)?(\{[^}]*\}|\*[^;'"]*)(\s*from\s*['"][^'"]*['"])?;?/gm, ' ')
    .replace(/^\s*import\s[^;]*?from\s*['"][^'"]*['"];?/gm, ' ')
    .replace(/^\s*(pub(\([a-z]+\))? )?use\s[^;]*;/gm, ' ');
  return { path, rust, lines: kept, full, bare, used };
}

const count = (map, key, by = 1) => map.set(key, (map.get(key) ?? 0) + by);

const DECLARES = [
  /\bfn\s+([A-Za-z_]\w*)/g,
  /\bfunction\s+([A-Za-z_]\w*)/g,
  /\bconst\s+([A-Za-z_]\w*)\s*(?::[^=\n]+)?=\s*(?:async\s*)?(?:\([^()]*(?:\([^()]*\))?[^()]*\)|[A-Za-z_]\w*)\s*(?::[^=\n]+)?=>/g,
  /\bconst\s+([A-Za-z_]\w*)\s*=\s*useCallback\b/g,
  /(?:^|[{,;])[ \t]*([A-Za-z_]\w*)\s*:\s*(?:async\s*)?\([^()\n]*\)\s*=>/gm,
];
const FIELDS = [
  /(?:^|[{,;(])[ \t]*(?:pub(?:\([a-z]+\))?\s+)?([A-Za-z_]\w*)\??\s*:(?!:)/gm,
  /(?:^|\s)([a-z]\w*)=(?=[{'"])/gm,
];

// `{ name }` and `{ a, name }`, but not the same words in a list of arguments or of dependencies.
function shorthands(code) {
  const names = [];
  const open = [];
  const tokens = code.match(/[A-Za-z_]\w*|\S/g) ?? [];
  tokens.forEach((token, i) => {
    if (token === '{' || token === '(' || token === '[') open.push(token);
    else if (token === '}' || token === ')' || token === ']') open.pop();
    else if (open.at(-1) === '{' && /^[a-z]/.test(token)) {
      if (/^[{,]$/.test(tokens[i - 1]) && /^[,}]$/.test(tokens[i + 1])) names.push(token);
    }
  });
  return names;
}

// What one side declares, mentions, uses and sets.
function index(files) {
  const all = {
    functions: new Map(), // name -> first path
    fields: new Map(),
    words: new Map(), // every mention in code
    uses: new Map(), // mentions that are not a declaration or an import
    literal: new Set(), // options given a fixed value
    given: new Set(), // options given any value
  };
  for (const file of files) {
    for (const [name] of file.bare.matchAll(WORDS)) count(all.words, name);
    for (const [name] of file.used.matchAll(WORDS)) count(all.uses, name);
    for (const pattern of DECLARES) {
      for (const match of file.used.matchAll(pattern)) {
        if (!all.functions.has(match[1])) all.functions.set(match[1], file.path);
        count(all.uses, match[1], -1);
      }
    }
    for (const pattern of FIELDS) {
      for (const match of file.used.matchAll(pattern)) {
        if (!all.fields.has(match[1])) all.fields.set(match[1], file.path);
      }
    }
    for (const m of file.full.matchAll(
      /([A-Za-z_]\w*)\s*:\s*(?=true\b|false\b|['"`\d-])|(?:\s)([a-z]\w*)=(?=[{'"])/g,
    )) {
      all.literal.add(m[1] ?? m[2]);
    }
    for (const m of file.used.matchAll(
      /([A-Za-z_]\w*)\s*:(?!:)(?!\s*(?:boolean|string|number|bool)\b)|(?:\s)([a-z]\w*)=(?=[{'"])/g,
    )) {
      all.given.add(m[1] ?? m[2]);
    }
    for (const name of shorthands(file.used)) all.given.add(name);
  }
  return all;
}

// The commands the app registers. Ours wraps upstream's list in `rapidroom::commands!`.
const handlers = (files) => {
  const names = new Set();
  for (const { bare: code } of files.filter((f) => f.rust)) {
    for (const start of code.matchAll(/\b(generate_handler|commands)!\s*\[/g)) {
      let list = '';
      for (let i = start.index + start[0].length, depth = 0; i < code.length; i += 1) {
        if (code[i] === ']' && depth === 0) break;
        depth += code[i] === '[' ? 1 : code[i] === ']' ? -1 : 0;
        list += code[i];
      }
      for (const entry of list.replace(/#\[[^\]]*\]/g, ' ').split(',')) {
        const name = entry.trim().split('::').pop();
        if (/^\w+$/.test(name)) names.add(name);
      }
    }
  }
  return names;
};

const commandCalls = (files) => {
  const front = files.filter((f) => f.path.startsWith('src/'));
  const names = new Map();
  for (const file of front) {
    for (const m of file.full.matchAll(/^\s*(\w+)\s*=\s*['"]([a-z0-9_]+)['"]/gm)) names.set(m[1], m[2]);
  }
  const called = new Set();
  for (const file of front) {
    for (const m of file.used.matchAll(/\bInvokes\.(\w+)/g)) called.add(names.get(m[1]) ?? m[1]);
    for (const m of file.full.matchAll(/\binvoke\s*(?:<[^()\n]*>)?\(\s*['"](\w+)['"]/g)) called.add(m[1]);
  }
  return called;
};

const shortcuts = (files) => {
  const file = files.find((f) => f.path === 'src/utils/keyboardUtils.ts');
  return new Set([...(file?.full ?? '').matchAll(/\baction:\s*['"](\w+)['"]/g)].map((m) => m[1]));
};

const flatten = (object, prefix = '', out = new Map()) => {
  for (const [key, value] of Object.entries(object)) {
    const path = prefix ? `${prefix}.${key}` : key;
    if (value && typeof value === 'object') flatten(value, path, out);
    else out.set(path.replace(PLURAL, ''), String(value));
  }
  return out;
};

// Whether the screens name a key, directly or by building it.
const textUse = (files) => {
  const front = files.filter((f) => f.path.startsWith('src/'));
  const source = front.map((f) => f.full).join('\n');
  const literal = new Set([...source.matchAll(/['"`]([A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+)+)['"`]/g)].map((m) => m[1]));
  const built = [...source.matchAll(/['"`]((?:[A-Za-z0-9_-]+\.){2,}[A-Za-z0-9_-]*)(?:\$\{|['"]\s*\+)/g)].map(
    (m) => m[1],
  );
  return (key) => literal.has(key) || built.some((start) => key.startsWith(start));
};

function compare(before, after, ours, texts) {
  const oldLines = new Set(before.flatMap((f) => f.lines.map((l) => l.normal)));
  const ourLines = new Set(ours.flatMap((f) => f.lines.map((l) => l.normal)));
  const ourFlat = ours.map((f) => tight(f.full)).join('\n');
  const added = after.map((file) => ({ file, lines: file.lines.filter((l) => !oldLines.has(l.normal)) }));
  const addedWords = new Set();
  const addedText = added.map((a) => a.lines.map((l) => l.raw).join('\n')).join('\n');
  for (const { lines } of added) for (const l of lines) for (const [w] of l.bare.matchAll(WORDS)) addedWords.add(w);

  const findings = [];

  // (1) lines
  for (const { file, lines } of added) {
    const seen = new Set();
    const lost = lines.filter((l) => {
      if (dull(l.raw, l.normal) || seen.has(l.normal) || ourLines.has(l.normal) || ourFlat.includes(l.normal)) {
        return false;
      }
      seen.add(l.normal);
      return true;
    });
    if (lost.length) {
      findings.push({ kind: 'lines', file: file.path, lines: lost.map((l) => ({ n: l.n, text: l.raw })) });
    }
  }

  // (2) names
  const up = index(after);
  const we = index(ours);
  const named = new Set();
  const name = (kind, item, file, why) => {
    if (named.has(item)) return;
    named.add(item);
    findings.push({ kind, file, name: item, why });
  };
  const ourHandlers = handlers(ours);
  const ourCalls = commandCalls(ours);
  const upCalls = commandCalls(after);
  for (const command of handlers(after)) {
    if (!addedWords.has(command) && !addedText.includes(command)) continue;
    const file = 'src-tauri/src/lib.rs';
    if (!ourHandlers.has(command)) name('command', command, file, 'not registered');
    else if (upCalls.has(command) && !ourCalls.has(command)) name('command', command, file, 'never invoked');
  }
  const ourShortcuts = shortcuts(ours);
  const oldShortcuts = shortcuts(before);
  for (const action of shortcuts(after)) {
    if (!ourShortcuts.has(action) && (!oldShortcuts.has(action) || addedText.includes(action))) {
      name('shortcut', action, 'src/utils/keyboardUtils.ts', 'no shortcut of this name');
    }
  }
  for (const [fn, file] of up.functions) {
    if (fn.length < 4 || !addedWords.has(fn)) continue;
    if (!we.words.has(fn)) name('function', fn, file, 'never used');
    else if (we.functions.has(fn) && (we.uses.get(fn) ?? 0) <= 0 && (up.uses.get(fn) ?? 0) > 0) {
      name('function', fn, we.functions.get(fn), 'nobody calls it');
    }
  }
  for (const [field, file] of up.fields) {
    if (field.length < 4 || !addedWords.has(field) || up.functions.has(field)) continue;
    if (!we.words.has(field)) name('property', field, file, 'never used');
    else if (up.literal.has(field) && !we.given.has(field)) name('property', field, file, 'never set');
  }

  // (3) texts
  if (texts) {
    const upUses = textUse(after);
    const weUse = textUse(ours);
    for (const [key, value] of texts.after) {
      const fresh = !texts.before.has(key) || addedText.includes(key);
      if (fresh && upUses(key) && !weUse(key)) findings.push({ kind: 'text', file: EN, key, value });
    }
  }
  const order = ['lines', 'command', 'shortcut', 'function', 'property', 'text'];
  return findings.sort(
    (a, b) =>
      a.file.localeCompare(b.file) ||
      order.indexOf(a.kind) - order.indexOf(b.kind) ||
      (a.name ?? a.key ?? '').localeCompare(b.name ?? b.key ?? ''),
  );
}

// Folder and file name: enough to tell the many mod.rs apart, and it survives a move of the folder.
const place = (path) => path.split('/').slice(-2).join('/');

// Drops what the list holds. Lines match by their text, wherever in the file they stand.
function unaccepted(findings, accepted) {
  const lines = new Set();
  const names = new Set();
  const keys = [];
  accepted.forEach((entry) => {
    for (const line of entry.lines ?? []) lines.add(`${place(entry.file)}\0${norm(line)}`);
    for (const item of entry.names ?? []) names.add(`${entry.file ? place(entry.file) : ''}\0${item}`);
    keys.push(...(entry.texts ?? []));
  });
  const left = [];
  for (const finding of findings) {
    if (finding.kind === 'lines') {
      const rest = finding.lines.filter((l) => !lines.has(`${place(finding.file)}\0${norm(l.text)}`));
      if (rest.length) left.push({ ...finding, lines: rest });
    } else if (finding.kind === 'text') {
      const held = keys.some((k) => (k.endsWith('*') ? finding.key.startsWith(k.slice(0, -1)) : k === finding.key));
      if (!held) left.push(finding);
    } else if (!names.has(`${place(finding.file)}\0${finding.name}`) && !names.has(`\0${finding.name}`)) {
      left.push(finding);
    }
  }
  return left;
}

function checkAccepted(list) {
  if (!Array.isArray(list)) throw new Error('the accepted list must be an array');
  list.forEach((entry, i) => {
    const where = `accepted entry ${i + 1}`;
    if (typeof entry.reason !== 'string' || entry.reason.trim().length < 10) throw new Error(`${where}: no reason`);
    if (!Number.isInteger(entry.issue)) throw new Error(`${where}: no issue number`);
    if (!entry.lines?.length && !entry.names?.length && !entry.texts?.length) {
      throw new Error(`${where}: names no lines, names or texts`);
    }
    if (entry.lines && typeof entry.file !== 'string') throw new Error(`${where}: lines need a file`);
  });
  return list;
}

// One line of output each: a file's lines, its names, a group of texts.
function group(findings) {
  const groups = new Map();
  for (const f of findings) {
    const id =
      f.kind === 'lines'
        ? `lines\0${f.file}`
        : f.kind === 'text'
          ? `text\0${f.key.split('.').slice(0, -1).join('.')}`
          : `${f.kind}\0${f.file}\0${f.why}`;
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(f);
  }
  return [...groups.values()];
}

const short = (s, width = 110) => (s.length > width ? `${s.slice(0, width - 1)}…` : s);

function report(findings, full) {
  const out = [];
  let file;
  for (const items of group(findings)) {
    const [first] = items;
    if (first.file !== file) {
      file = first.file;
      out.push('', file);
    }
    if (first.kind === 'lines') {
      out.push(`  ${first.lines.length} upstream line${first.lines.length > 1 ? 's' : ''} nowhere in ours`);
      const shown = full ? first.lines : first.lines.slice(0, 3);
      for (const line of shown) out.push(`    ${line.n}: ${short(line.text)}`);
    } else if (first.kind === 'text') {
      const prefix = first.key.slice(0, first.key.lastIndexOf('.'));
      const tails = items.map((i) => i.key.slice(prefix.length + 1));
      out.push(`  texts never shown: ${prefix}.{${(full ? tails : tails.slice(0, 6)).join(', ')}}`);
      if (!full && tails.length > 6) out.push(`    … ${tails.length} in all`);
      else if (tails.length === 1) out.push(`    "${short(first.value, 90)}"`);
    } else {
      const names = items.map((i) => i.name);
      const shown = (full ? names : names.slice(0, 8)).join(', ');
      const more = !full && names.length > 8 ? `, … ${names.length} in all` : '';
      out.push(`  ${first.kind}, ${first.why}: ${shown}${more}`);
    }
  }
  return out.slice(1).join('\n');
}

function run(argv) {
  const flags = { json: false, full: false, accepted: null };
  const revs = [];
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--json') flags.json = true;
    else if (argv[i] === '--full') flags.full = true;
    else if (argv[i] === '--accepted' && argv[i + 1]) flags.accepted = argv[++i];
    else if (argv[i].startsWith('-')) return usage(`unknown option ${argv[i]}`);
    else revs.push(argv[i]);
  }
  if (revs.length !== 2) return usage('two upstream commits are needed');

  const git = (root, args, input) =>
    execFileSync('git', ['-C', root, ...args], { input, maxBuffer: 1 << 29, stdio: ['pipe', 'pipe', 'pipe'] });
  let root;
  try {
    root = git('.', ['rev-parse', '--show-toplevel']).toString().trim();
  } catch {
    return usage('not inside a checkout');
  }
  const commits = [];
  for (const rev of revs) {
    try {
      commits.push(
        git(root, ['rev-parse', '--verify', '--quiet', `${rev}^{commit}`])
          .toString()
          .trim(),
      );
    } catch {
      return usage(`no commit ${rev} here: fetch upstream first`);
    }
  }

  const tree = (commit) => {
    const paths = git(root, ['ls-tree', '-r', '-z', '--name-only', commit])
      .toString()
      .split('\0')
      .filter((p) => isCode(p) || p === EN);
    const data = git(root, ['cat-file', '--batch'], paths.map((p) => `${commit}:${p}\n`).join(''));
    const out = new Map();
    let at = 0;
    for (const path of paths) {
      const end = data.indexOf(10, at);
      const size = Number(data.subarray(at, end).toString().split(' ')[2]);
      out.set(path, data.subarray(end + 1, end + 1 + size).toString());
      at = end + size + 2;
    }
    return out;
  };
  const working = new Map();
  for (const path of git(root, ['ls-files', '-z', '--cached', '--others', '--exclude-standard'])
    .toString()
    .split('\0')) {
    const full = join(root, path);
    if ((isCode(path) || path === EN || path === OVERLAY_EN) && existsSync(full) && statSync(full).isFile()) {
      working.set(path, readFileSync(full, 'utf8'));
    }
  }
  const [oldTree, newTree] = commits.map(tree);
  const parsed = (files) => [...files].filter(([p]) => isCode(p)).map(([p, text]) => parse(p, text));
  const en = (files) => (files.has(EN) ? flatten(JSON.parse(files.get(EN))) : new Map());

  let accepted;
  const list = flags.accepted ?? join(root, 'rapidroom/sync-lost-accepted.json');
  try {
    accepted = existsSync(list) || flags.accepted ? checkAccepted(JSON.parse(readFileSync(list, 'utf8'))) : [];
  } catch (error) {
    return usage(`${list}: ${error.message}`);
  }

  const findings = compare(parsed(oldTree), parsed(newTree), parsed(working), {
    before: en(oldTree),
    after: en(newTree),
  });
  const left = unaccepted(findings, accepted);
  const size = (items) => items.reduce((n, f) => n + (f.lines?.length ?? 1), 0);
  const totals = {
    entries: group(left).length,
    lines: size(left.filter((f) => f.kind === 'lines')),
    names: left.filter((f) => f.name).length,
    texts: left.filter((f) => f.kind === 'text').length,
    accepted: size(findings) - size(left),
  };
  if (flags.json) {
    console.log(JSON.stringify({ old: commits[0], new: commits[1], totals, findings: left }, null, 1));
  } else {
    const range = `${commits[0].slice(0, 9)}..${commits[1].slice(0, 9)}`;
    if (left.length) console.log(`${report(left, flags.full)}\n`);
    console.log(
      `${range}: ${left.length ? `${totals.entries} entries to look at` : 'nothing new'} ` +
        `(${totals.lines} lines, ${totals.names} names, ${totals.texts} texts; ${totals.accepted} accepted).`,
    );
    if (left.length)
      console.log('Repair each, or add it to the accepted list with a reason. --full or --json: everything.');
  }
  return left.length ? 1 : 0;
}

function usage(message) {
  console.error(`${message}\n\n${USAGE}`);
  return 2;
}

if (process.argv[1] && import.meta.filename === realpathSync(process.argv[1]))
  process.exitCode = run(process.argv.slice(2));
