// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { mockCommand } from '../test/tauriMock';
import { useEditorStore } from '../store/useEditorStore';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import { rememberStyleSnapshot, styleSnapshot } from '../utils/appliedPreset';
import { activeStyleStack } from '../utils/presetApplication';
import { batchesOf, markBatchEdit } from '../utils/autoSyncBatch';
import type { StyleStack } from '../utils/styleStack';
import { useAiMasking } from './useAiMasking';

vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn() }) }));
vi.mock('../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.each([true, false])('keeps the Styles after undo and Redo (answer while undone: %s)', async (landsUndone) => {
  let actions!: ReturnType<typeof useAiMasking>;
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(() => ((actions = useAiMasking()), null))));
  let answer!: (v: unknown) => void;
  mockCommand('generate_ai_sky_mask', () => new Promise((r) => (answer = r)));
  const path = `/p/${landsUndone}.arw`;
  const styled = { ...INITIAL_ADJUSTMENTS, exposure: 1 } as Adjustments;
  const masked = {
    ...styled,
    masks: [
      {
        id: 'c',
        name: 'm',
        visible: true,
        invert: false,
        opacity: 100,
        adjustments: {},
        subMasks: [{ id: 's', type: 'ai-sky', mode: 'additive', visible: true, parameters: { maskDataBase64: null } }],
      },
    ],
  } as unknown as Adjustments;
  const stack = {
    version: 1,
    base: INITIAL_ADJUSTMENTS,
    overrides: [],
    result: styled,
    entries: [{ presetId: 'p1', name: 'Film', amount: 100, adjustments: { exposure: 1 } }],
  } as unknown as StyleStack;
  rememberStyleSnapshot(path, styled, stack);
  rememberStyleSnapshot(path, masked, {
    ...stack,
    result: masked,
    overrides: [{ path: ['masks'], value: masked.masks }],
  });
  markBatchEdit(masked, { id: 7, undone: false });
  useEditorStore.setState({
    selectedImage: { path, isReady: true } as SelectedImage,
    adjustments: styled,
    history: [styled],
    historyIndex: 0,
    historyLabels: [''],
    historyDetails: [null],
    historySteps: [{}],
  });
  useEditorStore.getState().pushHistory(masked, 'Add mask');
  useEditorStore.setState({ adjustments: masked });
  const run = actions.handleGenerateAiSkyMask('s');
  await act(async () => useEditorStore.getState().undo());
  if (landsUndone)
    await act(async () => {
      answer({ maskDataBase64: 'SKY' });
      await run;
    });
  await act(async () => useEditorStore.getState().redo());
  const { adjustments } = useEditorStore.getState();
  expect(activeStyleStack()?.entries.map((e) => e.name)).toEqual(['Film']);
  expect(styleSnapshot(path, adjustments)?.result).toEqual(adjustments);
  expect(batchesOf(adjustments, path).batches).toEqual([{ id: 7, undone: false }]);
});
