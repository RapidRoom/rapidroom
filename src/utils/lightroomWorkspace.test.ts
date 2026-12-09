import { describe, expect, it } from 'vitest';
import { createLightroomWorkspace, lightroomDefaultCombo } from './lightroomWorkspace';
import { KEYBIND_DEFINITIONS, getDefaultCombo, keybindContext } from './keyboardUtils';
import { reconcileWorkspace } from '../store/useUIStore';
import { Panel } from '../types/ui';
import { workspaceForPreset } from './workspacePreset';

describe('optional Lightroom workspace', () => {
  it('rearranges each supported panel once and leaves the original workspace available for restoration', () => {
    const original = reconcileWorkspace(undefined, true, true);
    const snapshot = structuredClone(original);
    const workspace = createLightroomWorkspace(original);
    expect(original).toEqual(snapshot);
    expect(workspace.leftPanelWidth).toBe(245);
    expect(workspace.rightPanelWidth).toBe(330);
    expect(workspace.activePanels.rightTop).toBe(Panel.Adjustments);
    const panels = Object.values(workspace.panelLayout).flat();
    expect(new Set(panels).size).toBe(panels.length);
    expect(new Set(panels)).toEqual(new Set(Object.values(original.panelLayout).flat()));
    expect(workspace.panelLayout.rightBottom).toEqual([]);
    expect(workspace.activePanels.rightBottom).toBeNull();
    expect(workspace.panelLayout.rightTop).toEqual(
      expect.arrayContaining([Panel.Adjustments, Panel.Metadata, Panel.Export, Panel.Tethering]),
    );
    expect(workspace.panelLayout.bottom).toEqual([Panel.Terminal]);
  });
  it('leaves unsupported optional panels out', () => {
    const original = reconcileWorkspace(undefined, false, false);
    const panels = Object.values(createLightroomWorkspace(original).panelLayout).flat();
    expect(panels).not.toContain(Panel.Terminal);
    expect(panels).not.toContain(Panel.Tethering);
  });
});
describe('optional Lightroom keymap', () => {
  it('preserves normal defaults and assigns module, editing, rating and view keys without duplicates', () => {
    const effective = new Map<string, string>();
    for (const def of KEYBIND_DEFINITIONS) {
      const normal = getDefaultCombo(def, 'linux');
      expect(lightroomDefaultCombo(def, normal, false)).toEqual(normal);
      const combo = lightroomDefaultCombo(def, normal, true);
      if (!combo.length) continue;
      const key = `${keybindContext(def)}:${combo.join('+')}`;
      expect(effective.get(key), `duplicate ${key}: ${def.action}`).toBeUndefined();
      effective.set(key, def.action);
    }
    expect(effective.get('photo:KeyG')).toBe('open_library');
    expect(effective.get('photo:KeyD')).toBe('open_develop');
    expect(effective.get('photo:KeyK')).toBe('toggle_masks');
    expect(effective.get('photo:KeyY')).toBe('toggle_before_after');
    expect(effective.get('photo:KeyJ')).toBe('toggle_clipping');
    expect(effective.get('photo:Backslash')).toBe('show_original');
    expect(effective.get('photo:Digit5')).toBe('rate_5');
  });
});
describe('optional Lightroom keymap and the slideshow keys', () => {
  it('leaves F, F11, P, X and U alone and gives no other action those keys', () => {
    const keep: Record<string, string[]> = {
      toggle_fullscreen: ['KeyF'],
      toggle_window_fullscreen: ['F11'],
      flag_pick: ['KeyP'],
      flag_reject: ['KeyX'],
      unflag: ['KeyU'],
    };
    const owners = new Map<string, string>();
    for (const def of KEYBIND_DEFINITIONS) {
      const normal = getDefaultCombo(def, 'linux');
      const combo = lightroomDefaultCombo(def, normal, true);
      if (def.action in keep) expect(combo, def.action).toEqual(keep[def.action]);
      const key = `${keybindContext(def)}:${combo.join('+')}`;
      if (['photo:KeyF', 'photo:F11', 'photo:KeyP', 'photo:KeyX', 'photo:KeyU'].includes(key))
        owners.set(key, def.action);
    }
    expect(Object.fromEntries(owners)).toEqual({
      'photo:KeyF': 'toggle_fullscreen',
      'photo:F11': 'toggle_window_fullscreen',
      'photo:KeyP': 'flag_pick',
      'photo:KeyX': 'flag_reject',
      'photo:KeyU': 'unflag',
    });
  });
});
describe('switching workspace presets', () => {
  it('keeps a supported Tethering tab in both directions', () => {
    const original = reconcileWorkspace(undefined, true, true);
    const support = { tethering: true, terminal: true };
    const lightroom = workspaceForPreset('lightroom', original, undefined, support);
    expect(Object.values(lightroom.panelLayout).flat()).toContain(Panel.Tethering);
    const back = workspaceForPreset('rapidroom', lightroom, original, support);
    expect(back.panelLayout).toEqual(original.panelLayout);
    expect(Object.values(back.panelLayout).flat()).toContain(Panel.Tethering);
  });
  it('drops Tethering only where it is unsupported', () => {
    const original = reconcileWorkspace(undefined, true, true);
    const support = { tethering: false, terminal: true };
    const lightroom = workspaceForPreset('lightroom', original, undefined, support);
    expect(Object.values(lightroom.panelLayout).flat()).not.toContain(Panel.Tethering);
  });
});
