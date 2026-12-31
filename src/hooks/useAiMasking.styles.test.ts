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

it.each(['undone', 'shown', 'never'])('keeps the Styles after Undo and Redo (answer while %s)', async (answered) => {
  let actions!: ReturnType<typeof useAiMasking>;
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(() => ((actions = useAiMasking()), null))));
  let answer!: (v: unknown) => void;
  mockCommand('generate_ai_sky_mask', () => new Promise((r) => (answer = r)));
  const path = `/p/${answered}.arw`;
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
  // With Auto Sync, one step can have several batches.
  const marks = [7, 8].map((id) => ({ id, undone: false }));
  marks.forEach((mark) => markBatchEdit(masked, mark));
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
  const land = () =>
    act(async () => {
      answer({ maskDataBase64: 'SKY' });
      await run;
    });
  if (answered === 'shown') await land();
  await act(async () => useEditorStore.getState().undo());
  if (answered === 'undone') await land();
  await act(async () => useEditorStore.getState().redo());
  const { adjustments, history } = useEditorStore.getState();
  const [subMask] = adjustments.masks[0].subMasks;
  expect([history.length, subMask.parameters?.maskDataBase64]).toEqual([2, answered === 'never' ? null : 'SKY']);
  expect(activeStyleStack()?.entries.map((e) => e.name)).toEqual(['Film']);
  expect(styleSnapshot(path, adjustments)?.result).toEqual(adjustments);
  expect(batchesOf(adjustments, path).batches).toEqual(marks);
});
