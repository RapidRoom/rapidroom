import { readdirSync, readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import i18n from 'i18next';
import '../i18n/index';
import upstreamEn from '../i18n/locales/en.json';
import rapidroomEn from '../i18n/locales/rapidroom/en.json';
import { deepMerge } from '../i18n/rapidroom.mjs';

const reasons = deepMerge(upstreamEn, rapidroomEn).contextMenus.xmpImportReport.settings.reasons;
const source = readFileSync(
  new URL('../../src-tauri/src/integrations/lightroom_report.rs', import.meta.url),
  'utf8',
).split('#[cfg(test)]')[0];

function functionBody(name) {
  const start = source.indexOf(`fn ${name}(`);
  expect(start, name).toBeGreaterThan(-1);
  return source.slice(start, source.indexOf('\n}\n', start));
}

describe('Lightroom import report reasons', () => {
  it('has a string for every reason code the Rust report can emit', () => {
    const reasonText = functionBody('reason_text');
    // Arms are `"code" => "text"` or `"code" => {\n "text"\n }`; the `_` arm is the `unsupported` fallback.
    const rustStrings = new Map(
      [...reasonText.matchAll(/^\s*"([A-Za-z]+)" => \{?\s*"([^"]+)"/gm)].map(([, code, text]) => [code, text]),
    );
    const fallback = reasonText.match(/_ => "([^"]+)"/)?.[1];
    // Everything else that picks a reason: `(Outcome::X, "code")` tuples and bare `"code"` branch values.
    const emitting = source.replace(reasonText, '').replace(functionBody('warning_lines'), '');
    const emitted = new Set([
      ...[...emitting.matchAll(/Outcome::\w+,\s*"([A-Za-z]+)"/g)].map((m) => m[1]),
      ...[...emitting.matchAll(/^\s*"([a-z][A-Za-z]+)",?$/gm)].map((m) => m[1]),
    ]);
    for (const known of ['asShotReset', 'alreadyApplied', 'whiteBalanceBaseline', 'sharpenCompanion', 'unsupported']) {
      expect(emitted, `parser should find ${known}`).toContain(known);
    }

    expect(reasons.unsupported).toBe(fallback);
    for (const code of new Set([...emitted, ...rustStrings.keys()])) {
      if (code === 'unsupported') continue;
      expect(rustStrings.get(code), `Rust reason_text("${code}")`).toBeDefined();
      expect(reasons[code], `en reasons.${code}`).toBe(rustStrings.get(code));
    }
  });

  it('resolves every reason in every language and keeps copied tables complete', () => {
    const overlayDir = new URL('../i18n/locales/rapidroom/', import.meta.url);
    for (const filename of readdirSync(overlayDir).filter((name) => name.endsWith('.json'))) {
      const lng = filename.slice(0, -5);
      for (const code of Object.keys(reasons)) {
        // Directly or through the English fallback (cs, lt and uk carry only `unsupported`).
        expect(i18n.exists(`contextMenus.xmpImportReport.settings.reasons.${code}`, { lng }), `${lng} ${code}`).toBe(
          true,
        );
      }
      const overlay = JSON.parse(readFileSync(new URL(filename, overlayDir), 'utf8'));
      const table = overlay.contextMenus?.xmpImportReport?.settings?.reasons ?? {};
      if (Object.keys(table).length > 1)
        expect(Object.keys(table).sort(), filename).toEqual(Object.keys(reasons).sort());
    }
  });
});
