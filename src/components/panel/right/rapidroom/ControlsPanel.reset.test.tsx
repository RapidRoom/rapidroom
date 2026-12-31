// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { debouncedSetHistory } from '../../../../hooks/useEditorActions';
import { useEditorStore } from '../../../../store/useEditorStore';
import { mockCommand, resetTauriMock } from '../../../../test/tauriMock';
import type { Preset, SelectedImage } from '../../../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../../../../utils/adjustments';
import { cacheAppliedPreset, useAppliedPresetStore } from '../../../../utils/appliedPreset';
import { commitPresetApplication, preparePresetApplication } from '../../../../utils/presetApplication';
import AppliedPresetBadge from '../../../ui/AppliedPresetBadge';
import ControlsPanel from '../ControlsPanel';

vi.mock('../../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  initReactI18next: { type: '3rdParty', init: () => {} },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const A = '/a.ARW';
const initial = useEditorStore.getState();
const editor = useEditorStore.getState;
let root: Root;
let node: HTMLDivElement;

const applied = () => node.querySelector('[data-applied-preset]')?.textContent ?? null;
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
const apply = (adjustments: object) =>
  act(async () => {
    const preset = { id: 'warm', name: 'Warm', adjustments } as Preset;
    commitPresetApplication(preparePresetApplication(preset, 100), (result) => {
      editor().setEditor({ adjustments: result });
      editor().pushHistory(result);
    });
  });
const reset = async () => {
  const button = node.querySelector<HTMLElement>('[data-tooltip="editor.adjustments.tooltips.resetAdjustments"]')!;
  await act(async () => button.click());
  await settle();
};

beforeEach(async () => {
  resetTauriMock();
  mockCommand('get_default_adjustments', () => ({ adjustments: INITIAL_ADJUSTMENTS, camera: null, source: 'factory' }));
  mockCommand('load_applied_preset', () => null);
  mockCommand('save_applied_preset', () => null);
  mockCommand('load_presets', () => []);
  mockCommand('list_luts', () => []);
  const loaded = { ...INITIAL_ADJUSTMENTS };
  editor().setEditor({
    selectedImage: { path: A, isReady: true, exif: {}, width: 6000, height: 4000 } as SelectedImage,
    adjustments: loaded,
  });
  editor().resetHistory(loaded, A);
  cacheAppliedPreset(A, null, loaded, null);
  node = document.body.appendChild(document.createElement('div'));
  root = createRoot(node);
  await act(async () =>
    root.render(
      <>
        <AppliedPresetBadge />
        <ControlsPanel />
      </>,
    ),
  );
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  debouncedSetHistory.cancel();
  editor().resetHistory(INITIAL_ADJUSTMENTS, null);
  useEditorStore.setState(initial, true);
  useAppliedPresetStore.setState({ records: {} });
});

it('a preset is no longer applied after the panel was reset, and is again after Undo', async () => {
  await apply({ exposure: 2, lutPath: '/film.cube', lutData: 'x' });
  expect(applied()).toContain('Warm');
  await reset();
  expect([editor().adjustments.exposure, applied()]).toEqual([0, null]);
  await act(async () => editor().undo());
  await settle();
  expect(editor().adjustments.exposure).toBe(2);
  expect(applied()).toContain('Warm');
});

it('a preset whose mask is still on the photo stays applied', async () => {
  const mask = { id: 'm', name: 'Sky', visible: true, opacity: 100, adjustments: {}, subMasks: [] };
  await apply({ exposure: 2, masks: [mask] });
  await reset();
  expect([editor().adjustments.exposure, editor().adjustments.masks.length]).toEqual([0, 1]);
  expect(applied()).toContain('Warm');
});
