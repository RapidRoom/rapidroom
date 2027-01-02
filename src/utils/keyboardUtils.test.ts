// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import {
  KEYBIND_DEFINITIONS,
  comboMapFor,
  getDefaultCombo,
  keybindContext,
  liveCombo,
  normalizeCombo,
  resolveKeybindMap,
} from './keyboardUtils';

describe('KEYBIND_DEFINITIONS', () => {
  it('has no two actions sharing a default shortcut', () => {
    const seen = new Map<string, string>();
    for (const def of KEYBIND_DEFINITIONS) {
      const combo = def.defaultCombo.join('+');
      if (!combo) continue;
      const slot = `${keybindContext(def)}:${combo}`;
      expect(seen.get(slot), `${def.action} reuses ${combo}`).toBeUndefined();
      seen.set(slot, def.action);
    }
  });

  it('names the modifiers in the order a key press gives them', () => {
    const order = ['ctrl', 'shift', 'alt'];
    for (const os of ['windows', 'macos', 'linux']) {
      for (const def of KEYBIND_DEFINITIONS) {
        const modifiers = getDefaultCombo(def, os).filter((part) => order.includes(part));
        expect(modifiers, `${os}: ${def.action}`).toEqual(order.filter((part) => modifiers.includes(part)));
      }
    }
  });

  it('binds Lights Out to L and Shift+L', () => {
    const combo = (action: string) => KEYBIND_DEFINITIONS.find((def) => def.action === action)?.defaultCombo;
    expect(combo('cycle_lights_out')).toEqual(['KeyL']);
    expect(combo('cycle_lights_out_reverse')).toEqual(['shift', 'KeyL']);
  });
});

const defaultFor = (action: string, os?: string) =>
  getDefaultCombo(
    KEYBIND_DEFINITIONS.find((def) => def.action === action)!,
    os,
  );

it('honors a cleared shortcut and keeps custom assignments ahead of defaults', () => {
  const os = 'linux';
  const zoomAction = 'zoom_out_step';
  const zoomDefault = defaultFor(zoomAction, os).join('+');
  const custom = { [zoomAction]: [], flag_pick: defaultFor('flag_reject', os) };

  for (const map of [comboMapFor('photo', custom, os), resolveKeybindMap(custom, os)]) {
    expect(map.get(zoomDefault)).not.toBe(zoomAction);
    expect(map.get(custom.flag_pick.join('+'))).toBe('flag_pick');
  }
  expect(liveCombo(zoomAction, custom, os, () => true)).toBeNull();
  expect(comboMapFor('photo', {}, os).get(zoomDefault)).toBe(zoomAction);
});

describe('flag shortcuts', () => {
  it('match Lightroom: P picks, X rejects, U removes the flag', () => {
    for (const os of ['windows', 'macos', 'linux']) {
      expect(defaultFor('flag_pick', os)).toEqual(['KeyP']);
      expect(defaultFor('flag_reject', os)).toEqual(['KeyX']);
      expect(defaultFor('unflag', os)).toEqual(['KeyU']);
    }
  });

  it('leave no two default shortcuts on the same keys', () => {
    for (const os of ['windows', 'macos', 'linux']) {
      const seen = new Map<string, string>();
      for (const def of KEYBIND_DEFINITIONS) {
        const combo = getDefaultCombo(def, os).join('+');
        if (!combo) continue;
        const slot = `${keybindContext(def)}:${combo}`;
        expect(seen.get(slot), `${os}: ${def.action} and ${seen.get(slot)} both use ${combo}`).toBeUndefined();
        seen.set(slot, def.action);
      }
    }
  });
});

const keyboardEvent = (parts: Partial<KeyboardEvent>): KeyboardEvent =>
  ({ ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, isComposing: false, ...parts }) as KeyboardEvent;

it('reaches the shortcuts with Alt and Shift', () => {
  const map = comboMapFor('photo', {}, 'linux');
  const actionOf = (code: string, key: string) =>
    map.get(normalizeCombo(keyboardEvent({ code, key, altKey: true, shiftKey: true }), 'linux').join('+'));
  expect(actionOf('KeyP', 'P')).toBe('toggle_pick');
  expect(actionOf('KeyX', 'X')).toBe('toggle_reject');
  expect(actionOf('Digit1', '!')).toBe('keyword_set_1');
});

describe('layout-aware punctuation shortcuts', () => {
  it('uses the Czech physical 1 key for ratings ahead of the Plus alias', () => {
    const event = keyboardEvent({ code: 'Digit1', key: '+' });
    expect(normalizeCombo(event, 'linux')).toEqual(defaultFor('rate_1', 'linux'));
    expect(normalizeCombo(keyboardEvent({ ...event, ctrlKey: true }), 'linux')).toEqual(defaultFor('zoom_in', 'linux'));
  });

  it('matches AZERTY Ctrl+- to the default Zoom out binding', () => {
    const event = keyboardEvent({ code: 'Digit6', key: '-', ctrlKey: true });
    expect(normalizeCombo(event, 'linux')).toEqual(defaultFor('zoom_out', 'linux'));
    expect(normalizeCombo(event, 'windows')).toEqual(defaultFor('zoom_out', 'windows'));
  });

  it.each([
    ['Digit1', '&', 'rate_1'],
    ['Digit2', 'é', 'rate_2'],
    ['Digit3', '"', 'rate_3'],
    ['Digit4', "'", 'rate_4'],
    ['Digit5', '(', 'rate_5'],
    ['Digit0', 'à', 'rate_0'],
  ])('matches unmodified French %s (%s) to %s', (code, key, action) => {
    for (const os of ['linux', 'windows', 'macos']) {
      expect(normalizeCombo(keyboardEvent({ code, key }), os)).toEqual(defaultFor(action, os));
    }
  });

  it('keeps modified number-row punctuation and shifted colour labels', () => {
    expect(normalizeCombo(keyboardEvent({ code: 'Digit4', key: "'", ctrlKey: true }))).toEqual(['ctrl', 'Quote']);
    expect(normalizeCombo(keyboardEvent({ code: 'Digit6', key: '-', ctrlKey: true }))).toEqual(defaultFor('zoom_out'));
    expect(normalizeCombo(keyboardEvent({ code: 'Digit4', key: '4', shiftKey: true }))).toEqual(
      defaultFor('color_label_blue'),
    );
  });

  it('keeps Alt+number on the physical digit for favorite presets', () => {
    for (const os of ['linux', 'windows', 'macos']) {
      expect(normalizeCombo(keyboardEvent({ code: 'Digit6', key: '-', altKey: true }), os)).toEqual(['alt', 'Digit6']);
      expect(normalizeCombo(keyboardEvent({ code: 'Digit3', key: '"', altKey: true }), os)).toEqual(['alt', 'Digit3']);
      expect(normalizeCombo(keyboardEvent({ code: 'Digit1', key: '¡', altKey: true }), os)).toEqual(['alt', 'Digit1']);
      expect(
        comboMapFor('photo', undefined, os).get(
          normalizeCombo(keyboardEvent({ code: 'Digit6', key: '-', altKey: true }), os).join('+'),
        ),
      ).toBe('apply_favorite_preset_6');
    }
    expect(normalizeCombo(keyboardEvent({ code: 'Digit6', key: '-', ctrlKey: true, altKey: true }))).toEqual([
      'ctrl',
      'alt',
      'Minus',
    ]);
  });

  it('records and matches relocated punctuation without changing modifiers', () => {
    for (const [key, expected] of [
      [';', 'Semicolon'],
      [',', 'Comma'],
      ['[', 'BracketLeft'],
      [']', 'BracketRight'],
      ['/', 'Slash'],
      ["'", 'Quote'],
      ['.', 'Period'],
      ['=', 'Equal'],
      ['`', 'Backquote'],
      ['\\', 'Backslash'],
    ]) {
      expect(normalizeCombo(keyboardEvent({ code: 'KeyM', key, ctrlKey: true, shiftKey: true, altKey: true }))).toEqual(
        ['ctrl', 'shift', 'alt', expected],
      );
    }
    expect(normalizeCombo(keyboardEvent({ code: 'Semicolon', key: 'm' }))).toEqual(['KeyM']);
    expect(normalizeCombo(keyboardEvent({ code: 'KeyW', key: 'z', ctrlKey: true }))).toEqual(['ctrl', 'KeyZ']);
  });

  it('preserves QWERTY, number-row ratings, numpad and macOS delete mappings', () => {
    expect(normalizeCombo(keyboardEvent({ code: 'Minus', key: '-', ctrlKey: true }))).toEqual(['ctrl', 'Minus']);
    expect(normalizeCombo(keyboardEvent({ code: 'Digit1', key: '&' }))).toEqual(['Digit1']);
    expect(normalizeCombo(keyboardEvent({ code: 'Numpad1', key: '1' }))).toEqual(['Digit1']);
    expect(normalizeCombo(keyboardEvent({ code: 'NumpadAdd', key: '+' }))).toEqual(['Equal']);
    expect(normalizeCombo(keyboardEvent({ code: 'NumpadSubtract', key: '-' }))).toEqual(['Minus']);
    expect(normalizeCombo(keyboardEvent({ code: 'NumpadDivide', key: '/' }))).toEqual(['NumpadDivide']);
    expect(normalizeCombo(keyboardEvent({ code: 'Backspace', key: 'Backspace', metaKey: true }), 'macos')).toEqual([
      'Delete',
    ]);
  });

  it('ignores dead and composition events without falling back to their physical keys', () => {
    expect(normalizeCombo(keyboardEvent({ code: 'KeyP', key: 'Dead' }))).toEqual([]);
    expect(normalizeCombo(keyboardEvent({ code: 'KeyP', key: 'Process' }))).toEqual([]);
    expect(normalizeCombo(keyboardEvent({ code: 'KeyP', key: 'p', isComposing: true }))).toEqual([]);
  });
});
