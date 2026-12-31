// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { emit, invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import type { SubMask } from '../../types/masks';
import type { AppSettings } from '../../types/settings';
import { INITIAL_ADJUSTMENTS, PasteMode, type Adjustments } from '../../utils/adjustments';
import { sameAdjustmentValue } from '../../utils/editHistory';
import { markEditorDraftLoaded } from '../../utils/editorAutosave';
import { loadSavedHistory, useSavedHistoryStore } from '../../utils/savedHistory';
import { useAiMasking } from '../useAiMasking';
import { debouncedSave, useEditorActions } from '../useEditorActions';
import { useImageProcessing } from '../useImageProcessing';
import { useSavedHistorySync } from '../useRapidRoomHistory';
import { useTauriListeners } from '../useTauriListeners';

vi.mock('../../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const A = '/photos/A.ARW';
const stores = [useEditorStore, useSettingsStore, useSavedHistoryStore, useUIStore].map((store) => {
  const initial = store.getState();
  return () => (store.setState as (state: unknown, replace: true) => void)(initial, true);
});

let root: Root;
let actions: ReturnType<typeof useEditorActions>;
let ai: ReturnType<typeof useAiMasking>;
let disk: Adjustments;
let answers: Record<string, () => void>;

const editor = useEditorStore.getState;
const wait = (ms = 1000) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const subMasksOf = (edit: Adjustments) => (edit.masks ?? []).flatMap((mask) => mask.subMasks);
const REQUEST = ['startX', 'startY', 'endX', 'endY', 'prompt'];
const saves = () => invoke.mock.calls.filter(([command]) => String(command).startsWith('save_metadata'));
const maskData = (edit: Adjustments) => subMasksOf(edit).map((sub) => sub.parameters?.maskDataBase64 ?? null);
/** What the editor shows, once it is saved, with whether the saved edit has the same masks. */
const shown = () => [maskData(editor().adjustments), sameAdjustmentValue(editor().adjustments.masks, disk.masks)];

const withMask =
  (id: string, type = 'ai-sky') =>
  (prev: Adjustments) =>
    ({
      ...prev,
      masks: [...prev.masks, { id: `mask-${id}`, name: id, subMasks: [{ id, type, parameters: {} }] }],
    }) as unknown as Adjustments;
const add = (id: string, type?: string) => act(async () => actions.setAdjustments(withMask(id, type)));
const askSky = (id: string) => act(async () => void ai.handleGenerateAiSkyMask(id));
const answer = (id: string) => act(async () => answers[id]());
const undo = async () => {
  await act(async () => editor().undo());
  await wait();
};

beforeEach(async () => {
  vi.useFakeTimers();
  resetTauriMock();
  disk = { ...INITIAL_ADJUSTMENTS };
  answers = {};
  // Like `reconcile_ai_results`: an empty mask of the same request keeps the result that is saved.
  const save = (args?: Record<string, unknown>) => {
    const edit = structuredClone(args!.adjustments as Adjustments);
    for (const sub of subMasksOf(edit)) {
      const saved = subMasksOf(disk).find(({ id }) => id === sub.id);
      const isSame = REQUEST.every((key) => sub.parameters?.[key] === saved?.parameters?.[key]);
      if (!sub.parameters?.maskDataBase64 && saved?.parameters?.maskDataBase64 && isSame)
        sub.parameters = saved.parameters;
    }
    disk = edit;
    return { history: args!.history ?? null, adjustments: edit, historyWarning: null };
  };
  const model = (args?: Record<string, unknown>) =>
    new Promise((resolve) => {
      const id = args!.taskId as string;
      answers[id] = () => resolve({ maskDataBase64: `result-${id}` });
    });
  for (const command of [Invokes.GenerateAiSkyMask, Invokes.GenerateAiSubjectMask]) mockCommand(command, model);
  mockCommand('precompute_ai_subject_mask', () => undefined);
  mockCommand(Invokes.ReadEditHistory, () => ({ history: null, warning: null, writable: true }));
  mockCommand(Invokes.HistoryList, () => []);
  mockCommand(Invokes.ApplyAdjustments, () => new ArrayBuffer(8));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, save);
  mockCommand(Invokes.SaveMetadataAndEditHistory, save);
  useSettingsStore.setState({ appSettings: { useWgpuRenderer: false } as AppSettings });

  const loaded = { ...INITIAL_ADJUSTMENTS };
  markEditorDraftLoaded(A, loaded);
  editor().setEditor({
    selectedImage: { path: A, isReady: true, loadGeneration: 1, width: 600, height: 400 } as SelectedImage,
    adjustments: loaded,
  });
  editor().resetHistory(loaded, A);
  await loadSavedHistory(A);
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  const previous = { current: null };
  function Harness() {
    actions = useEditorActions();
    ai = useAiMasking();
    useSavedHistorySync();
    useTauriListeners({ refreshAllFolderTrees: () => {}, refreshImageList: () => {}, prevAdjustmentsRef: previous });
    useImageProcessing(createRef(), previous, refs);
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  await wait();
});

afterEach(async () => {
  await wait(5000);
  await act(async () => root.unmount());
  debouncedSave.cancel();
  editor().resetHistory(INITIAL_ADJUSTMENTS, null);
  stores.forEach((reset) => reset());
  vi.useRealTimers();
});

it.each([
  ['at once', 0],
  ['after the empty mask was saved', 3000],
])('one Undo takes an AI mask away whose result came %s, and Redo brings it back finished', async (_, ms) => {
  await add('sky');
  await askSky('sky');
  await wait(ms);
  const label = ms ? editor().historyLabels[1] : 'Add mask: sky';
  const before = saves().length;
  await answer('sky');
  await wait();
  expect([shown(), editor().history.length, editor().historyLabels[1]]).toEqual([[['result-sky'], true], 2, label]);
  // The save of the empty mask is still waiting when the result comes at once: one save has both.
  expect(saves().length - before).toBe(1);
  await undo();
  expect(shown()).toEqual([[], true]);
  await act(async () => editor().redo());
  await wait();
  expect(shown()).toEqual([['result-sky'], true]);
});

it('the result of a subject goes into the step that drew its box', async () => {
  await add('subject', 'ai-subject');
  await wait();
  const box = { startX: 1, startY: 2, endX: 30, endY: 40 };
  await act(async () => {
    ai.updateSubMask('subject', { parameters: box } as Partial<SubMask>);
    void ai.handleGenerateAiMask('subject', { x: 1, y: 2 }, { x: 30, y: 40 });
  });
  await wait();
  await answer('subject');
  await wait();
  expect([shown(), editor().history.length]).toEqual([[['result-subject'], true], 3]);
  await undo();
  expect(shown()).toEqual([[null], true]);
  await undo();
  expect(shown()).toEqual([[], true]);
});

it('a quick result for a selection to erase stays one step with its box', async () => {
  const patch = { id: 'p', subMasks: [{ id: 'e', type: 'ai-subject', parameters: {} }] };
  await act(async () => actions.setAdjustments({ aiPatches: [patch] } as unknown as Partial<Adjustments>));
  await wait();
  await act(async () => {
    ai.updateSubMask('e', { parameters: { startX: 1, startY: 2, endX: 30, endY: 40 } } as Partial<SubMask>);
    void ai.handleGenerateAiMask('e', { x: 1, y: 2 }, { x: 30, y: 40 });
  });
  await wait(200);
  await answer('e');
  await wait();
  expect(editor().history).toHaveLength(3);
});

it('a result after another edit is a step of its own, and that edit keeps its step', async () => {
  await add('sky');
  await wait();
  await askSky('sky');
  await act(async () => actions.setAdjustments({ exposure: 1 }));
  await wait();
  await answer('sky');
  await wait();
  expect([shown(), editor().history.length, editor().history[2]?.exposure]).toEqual([[['result-sky'], true], 4, 1]);
  await undo();
  expect(editor().adjustments.exposure).toBe(1);
});

it('a result that comes while a slider is dragged leaves the drag one step', async () => {
  await add('sky');
  await wait();
  await askSky('sky');
  await act(async () => editor().setEditor({ isSliderDragging: true }));
  await act(async () => actions.setAdjustments({ exposure: 1 }));
  await answer('sky');
  await act(async () => actions.setAdjustments({ exposure: 2 }));
  await act(async () => editor().setEditor({ isSliderDragging: false }));
  await wait();
  expect(editor().history.map((step) => step?.exposure)).toEqual([0, 0, 2]);
});

it('results of the background jobs go into the paste that brought the masks, one after the other', async () => {
  await act(async () => actions.setAdjustments((prev) => withMask('b')(withMask('a')(prev)), 'Paste adjustments'));
  await wait();
  for (const id of ['a', 'b']) {
    const payload = { path: A, subMasks: { [id]: { maskDataBase64: `job-${id}` } }, maps: {}, noResults: [] };
    await act(() => emit('ai-job-result', payload));
    await wait();
  }
  expect([shown(), editor().historyLabels]).toEqual([
    [['job-a', 'job-b'], true],
    ['', 'Paste adjustments'],
  ]);
  await undo();
  expect(shown()).toEqual([[], true]);
});

// The backend drops a mask that was made for the other photo and finds the object again in this one.
it('a paste of a finished object mask from another photo is one step, with the result for this photo', async () => {
  useSettingsStore.setState(({ appSettings }) => ({
    appSettings: {
      ...appSettings!,
      copyPasteSettings: {
        mode: PasteMode.Merge,
        includedAdjustments: ['masks'],
        knownAdjustments: [],
        autoSync: false,
      },
    },
  }));
  const [mask] = withMask('other', 'ai-subject')(INITIAL_ADJUSTMENTS).masks;
  const withData = (data: string | null) => [
    { ...mask, subMasks: [{ ...mask.subMasks[0], parameters: { endX: 9, maskDataBase64: data } }] },
  ];
  mockCommand(Invokes.ApplyAdjustmentsToPaths, () => undefined);
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { ...structuredClone(disk), masks: withData(null) } }));
  useUIStore.setState({ activeView: 'editor' });
  editor().setEditor({ copiedAdjustments: { ...INITIAL_ADJUSTMENTS, masks: withData('other-photo') } as Adjustments });
  await act(async () => actions.handlePasteAdjustments([A]));
  await wait();
  expect([maskData(editor().adjustments), editor().historyLabels]).toEqual([[null], ['', 'Paste adjustments']]);

  const payload = { path: A, subMasks: { other: { maskDataBase64: 'here' } }, maps: {}, noResults: [] };
  await act(() => emit('ai-job-result', payload));
  await wait();
  expect([shown(), editor().historyLabels]).toEqual([
    [['here'], true],
    ['', 'Paste adjustments'],
  ]);
  await undo();
  expect(shown()).toEqual([[], true]);
  await act(async () => editor().redo());
  await wait();
  expect(shown()).toEqual([['here'], true]);
});

it('values that come for a paste after a later edit leave that edit its own step', async () => {
  useSettingsStore.setState(({ appSettings }) => ({
    appSettings: {
      ...appSettings!,
      copyPasteSettings: {
        mode: PasteMode.Merge,
        includedAdjustments: ['contrast'],
        knownAdjustments: [],
        autoSync: false,
      },
    },
  }));
  let finish = () => {};
  mockCommand(Invokes.ApplyAdjustmentsToPaths, () => new Promise<void>((resolve) => (finish = resolve)));
  mockCommand(Invokes.LoadMetadata, () => ({
    adjustments: { ...structuredClone(disk), contrast: 20, lensMaker: 'Sony' },
  }));
  useUIStore.setState({ activeView: 'editor' });
  editor().setEditor({ copiedAdjustments: { ...INITIAL_ADJUSTMENTS, contrast: 20 } });
  await act(async () => actions.handlePasteAdjustments([A]));
  await act(async () => actions.setAdjustments({ exposure: 1 }));
  await act(async () => finish());
  await wait();
  expect(editor().history.map((step) => [step?.contrast, step?.exposure, step?.lensMaker])).toEqual([
    [0, 0, null],
    [20, 0, null],
    [20, 1, null],
    [20, 1, 'Sony'],
  ]);
});
