// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { emit, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import type { AppSettings } from '../../types/settings';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import type { BatchMark } from '../../utils/autoSyncBatch';
import { markEditorDraftLoaded } from '../../utils/editorAutosave';
import { forgetLibraryChanges, redoLibraryChange, undoLibraryChange } from '../../utils/libraryUndo';
import { loadSavedHistory, useSavedHistoryStore, type SavedHistory } from '../../utils/savedHistory';
import { useAiMasking } from '../useAiMasking';
import { debouncedSave, debouncedSetHistory, useEditorActions } from '../useEditorActions';
import { useImageProcessing } from '../useImageProcessing';
import { useSavedHistorySync } from '../useRapidRoomHistory';
import { useTauriListeners } from '../useTauriListeners';

vi.mock('../../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

interface Noted {
  other: Adjustments;
  written: string;
  undone: boolean;
}

const [A, B, C] = ['/photos/A.ARW', '/photos/B.ARW', '/photos/C.ARW'];
const stores = [useEditorStore, useSettingsStore, useSavedHistoryStore, useUIStore, useLibraryStore].map((store) => {
  const initial = store.getState();
  return () => (store.setState as (state: unknown, replace: true) => void)(initial, true);
});

let root: Root;
let actions: ReturnType<typeof useEditorActions>;
let ai: ReturnType<typeof useAiMasking>;
let disk: Record<string, Adjustments>;
let histories: Record<string, SavedHistory | null>;
let batches: Map<number, Map<string, Noted>>;
let answer: (() => void) | undefined;
/** Until the undo has written the photos, and from then until it is over. */
let swapMs: [number, number];

const editor = useEditorStore.getState;
const wait = (ms = 2000) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const subMasksOf = (edit?: Adjustments | null) => (edit?.masks ?? []).flatMap((mask) => mask.subMasks);
const look = (edit?: Adjustments | null) => [
  edit?.contrast ?? 0,
  subMasksOf(edit).map((sub) => sub.parameters?.maskDataBase64 ?? 'empty'),
];
/** What the Editor shows, what the photo's file has, and the current step of its saved History. */
const everywhere = () => {
  const saved = histories[A];
  const current = saved?.steps.find((step) => step.id === saved.currentStepId)?.adjustments;
  return [look(editor().adjustments), look(disk[A]), look(current)];
};
const all = (contrast: number, masks: string[] = []) => Array(3).fill([contrast, masks]);

const mask = () => [{ id: 'm', name: 'Sky', subMasks: [{ id: 'sky', type: 'ai-sky', parameters: {} }] }];
const addMask = async () => {
  await act(async () => actions.setAdjustments({ masks: mask() } as unknown as Partial<Adjustments>));
  await act(async () => void ai.handleGenerateAiSkyMask('sky'));
  await wait();
};
const paste = async (masks?: object[], contrast = 20) => {
  useEditorStore.setState({ copiedAdjustments: { contrast, ...(masks && { masks }) } as Partial<Adjustments> });
  await act(async () => actions.handlePasteAdjustments([A, B]));
  await wait();
};
/** The background job writes its result into the file by itself and then tells the Editor. */
const finishJob = () => {
  const edit = structuredClone(disk[A]);
  const subs = subMasksOf(edit).filter((sub) => !sub.parameters?.maskDataBase64);
  const before = JSON.stringify(disk[A]);
  subs.forEach((sub) => (sub.parameters = { maskDataBase64: 'job' }));
  disk[A] = edit;
  for (const photos of batches.values()) {
    const noted = photos.get(A);
    if (noted?.written === before) noted.written = JSON.stringify(edit);
  }
  const saved = histories[A];
  if (saved && subs.length) {
    const at = saved.steps.findIndex(({ id }) => id === saved.currentStepId);
    saved.steps = [...saved.steps.slice(0, at + 1), { ...saved.steps[at], id: 'job', adjustments: edit }];
    saved.currentStepId = 'job';
  }
  const subMasks = Object.fromEntries(subs.map(({ id }) => [id, { maskDataBase64: 'job' }]));
  void emit('ai-job-result', { path: A, subMasks, maps: {}, noResults: [] });
};

beforeEach(async () => {
  vi.useFakeTimers();
  resetTauriMock();
  disk = { [A]: { ...INITIAL_ADJUSTMENTS }, [B]: { ...INITIAL_ADJUSTMENTS }, [C]: { ...INITIAL_ADJUSTMENTS } };
  histories = {};
  batches = new Map();
  answer = undefined;
  swapMs = [40, 40];
  // Like `reconcile_ai_results`: an empty mask keeps the result that is saved.
  const reconciled = (edit: Adjustments, saved: Adjustments) => {
    const next = structuredClone(edit);
    for (const sub of subMasksOf(next)) {
      const result = subMasksOf(saved).find(({ id }) => id === sub.id)?.parameters?.maskDataBase64;
      if (result && !sub.parameters?.maskDataBase64) sub.parameters = { maskDataBase64: result };
    }
    return next;
  };
  // Like rapidroom_batch_undo.rs.
  const write = (path: string, edit: Adjustments, marks: BatchMark[] = []) => {
    const before = disk[path];
    const next = reconciled(edit, before);
    const written = JSON.stringify(next);
    disk[path] = next;
    if (JSON.stringify(before) === written) return;
    for (const { id, undone } of marks) {
      const photos = batches.get(id) ?? new Map<string, Noted>();
      batches.set(id, photos);
      const noted = photos.get(path);
      if (noted?.undone === undone) noted.written = written;
      else if (!noted && !undone) photos.set(path, { other: before, written, undone });
    }
  };
  const save = async (args?: Record<string, unknown>) => {
    await sleep(10);
    const path = String(args!.path);
    write(path, args!.adjustments as Adjustments, args!.batches as BatchMark[]);
    if (args!.history) histories[path] = structuredClone(args!.history as SavedHistory);
    return { history: args!.history ?? null, adjustments: disk[path], historyWarning: null };
  };
  mockCommand(
    Invokes.GenerateAiSkyMask,
    () => new Promise((resolve) => (answer = () => resolve({ maskDataBase64: 'asked' }))),
  );
  mockCommand(Invokes.ApplyAdjustmentsToPaths, async (args) => {
    await sleep(20);
    for (const path of args!.paths as string[])
      write(path, { ...disk[path], ...(args!.adjustments as Adjustments) }, args!.batches as BatchMark[]);
    return { succeeded: args!.paths, failed: [] };
  });
  mockCommand('count_batch_edits', (args) => ({ count: batches.get(args!.id as number)?.size ?? 0 }));
  mockCommand('swap_batch_edits', async (args) => {
    const { ids, undo } = args as { ids: number[]; undo: boolean };
    const report = { restored: [] as string[], skipped: 0, failed: [] };
    await sleep(swapMs[0]);
    for (const [path, noted] of batches.get(ids[0])!) {
      const current = disk[path];
      if (noted.undone === undo) continue;
      if (JSON.stringify(current) !== noted.written) {
        report.skipped += 1;
        continue;
      }
      disk[path] = noted.other;
      Object.assign(noted, { other: current, written: JSON.stringify(noted.other), undone: undo });
      report.restored.push(path);
      const saved = histories[path];
      const at = saved?.steps.findIndex((step) => step.id === saved.currentStepId) ?? -1;
      const steps = undo ? saved?.steps.slice(0, at).reverse() : saved?.steps.slice(at + 1);
      const step = steps?.find(
        ({ adjustments }) => JSON.stringify(look(adjustments)) === JSON.stringify(look(disk[path])),
      );
      if (saved && step) saved.currentStepId = step.id;
      else if (saved) {
        const id = `library-${saved.steps.length}-${undo}`;
        saved.steps = [...saved.steps.slice(0, at + 1), { ...saved.steps[at], id, adjustments: disk[path] }];
        saved.currentStepId = id;
      }
    }
    await sleep(swapMs[1]);
    return report;
  });
  mockCommand(Invokes.LoadMetadata, async (args) => {
    await sleep(5);
    return { adjustments: structuredClone(disk[args!.path as string]) };
  });
  mockCommand(Invokes.ReadEditHistory, (args) => {
    const path = args!.path as string;
    const marks = [...batches].flatMap(([id, photos]) => {
      const noted = photos.get(path);
      return noted?.written === JSON.stringify(disk[path]) ? [{ id, undone: noted.undone }] : [];
    });
    return { history: structuredClone(histories[path] ?? null), warning: null, writable: true, batches: marks };
  });
  mockCommand(Invokes.HistoryList, () => []);
  mockCommand('load_applied_preset', () => null);
  mockCommand('save_applied_preset', () => null);
  mockCommand(Invokes.ApplyAdjustments, () => new ArrayBuffer(8));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, save);
  mockCommand(Invokes.SaveMetadataAndEditHistory, save);
  useSettingsStore.setState({ appSettings: { useWgpuRenderer: false } as AppSettings });
  useUIStore.setState({ activeView: 'library' });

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
  answer?.();
  await wait(30_000);
  await act(async () => root.unmount());
  debouncedSave.cancel();
  debouncedSetHistory.cancel();
  forgetLibraryChanges();
  editor().resetHistory(INITIAL_ADJUSTMENTS, null);
  stores.forEach((reset) => reset());
  vi.useRealTimers();
});

/** Before the undo, while it waits for a save, before and after it writes the photos, and after it. */
const ARRIVALS = [0, 5, 30, 60, 79, 90, 400, 1500];
const during = async (arrives: number, step: () => unknown, result: () => void) => {
  await act(async () => {
    void step();
    await vi.advanceTimersByTimeAsync(arrives);
    result();
  });
  await wait();
};
const undo = () => undoLibraryChange();
const redo = async () => {
  await act(async () => void redoLibraryChange());
  await wait();
};

describe.each(ARRIVALS)('an AI result that arrives %s ms after an Undo of a paste began', (ms) => {
  it('stays with a mask that is older than the paste', async () => {
    await addMask();
    await paste();
    await during(ms, undo, () => answer!());
    expect(everywhere()).toEqual(all(0, ['asked']));
    expect(disk[B].contrast).toBe(0);
  });

  it('goes to the undone mask, and neither brings the paste back', async () => {
    await paste();
    await addMask();
    await act(async () => editor().undo());
    await wait();
    await during(ms, undo, () => answer!());
    expect(everywhere()).toEqual(all(0));
    expect([look(editor().history.at(-1)), disk[B].contrast]).toEqual([[20, ['asked']], 0]);
  });

  it('is there again after Redo when it belongs to a mask that was pasted', async () => {
    await paste(mask());
    await during(ms, undo, finishJob);
    expect(everywhere()).toEqual(all(0));
    await redo();
    // The job no longer finds the mask once the undo has written the file. The backend then asks for it again.
    expect(everywhere()).toEqual(all(20, [ms < 40 ? 'job' : 'empty']));
    expect(look(disk[B])[0]).toBe(20);
  });
});

it('waits for all steps when Ctrl+Z was pressed twice', async () => {
  await addMask();
  await paste();
  await paste(undefined, 30);
  const twice = () => [undo(), undo()];
  await during(30, twice, () => answer!());
  expect(everywhere()).toEqual(all(0, ['asked']));
  expect(disk[B].contrast).toBe(0);
});

describe.each([20, 60, 120])('a result %s ms after two quick Undos, the first one of other photos', (ms) => {
  const pasteHereThenOnOthers = async () => {
    await addMask();
    useEditorStore.setState({ copiedAdjustments: { contrast: 20 } as Partial<Adjustments> });
    await act(async () => actions.handlePasteAdjustments([A, B]));
    await wait();
    useEditorStore.setState({ copiedAdjustments: { contrast: 30 } as Partial<Adjustments> });
    await act(async () => actions.handlePasteAdjustments([B, C]));
    await wait();
  };

  it.each([
    ['asked for', 'asked', () => answer!()],
    ['of a background job', 'job', finishJob],
  ])('waits for the second one: a mask %s', async (_, data, result) => {
    await pasteHereThenOnOthers();
    await during(ms, () => [undo(), undo()], result);
    expect(everywhere()).toEqual(all(0, [data]));
    expect([disk[B].contrast, disk[C].contrast]).toEqual([0, 0]);
  });
});

it('waits 10 seconds at most for an Undo that waits behind one of other photos that hangs', async () => {
  await addMask();
  await paste();
  useEditorStore.setState({ copiedAdjustments: { contrast: 30 } as Partial<Adjustments> });
  await act(async () => actions.handlePasteAdjustments([B, C]));
  await wait();
  swapMs = [30_000, 0];
  await during(
    30,
    () => [undo(), undo()],
    () => answer!(),
  );
  expect(look(editor().adjustments)).toEqual([20, ['empty']]);
  await wait(10_000);
  expect(look(editor().adjustments)).toEqual([20, ['asked']]);
  // The next test begins with nothing running.
  await wait(30_000);
});

it('waits as long as the undo takes', async () => {
  swapMs = [20, 14_000];
  await addMask();
  await paste();
  await during(12_000, undo, () => answer!());
  await wait(4000);
  expect(everywhere()).toEqual(all(0, ['asked']));
});

it('a depth map does not come back with an effect that the undo took away', async () => {
  await paste();
  await during(30, undo, () => {
    void emit('ai-job-result', { path: A, subMasks: {}, maps: { fogDepthMap: 'map' }, noResults: [] });
  });
  expect([editor().adjustments.fogDepthMap, editor().historyIndex, editor().history.length]).toEqual([null, 0, 2]);
});

it('keeps the depth map that only the motion blur of a mask needs', async () => {
  const masks = mask().map((container) => ({ ...container, adjustments: { motionBlurDepthEnabled: true } }));
  await act(async () => actions.setAdjustments({ masks } as unknown as Partial<Adjustments>));
  await wait();
  await paste();
  await during(60, undo, () => {
    void emit('ai-job-result', { path: A, subMasks: {}, maps: { motionBlurDepthMap: 'map' }, noResults: [] });
  });
  expect([editor().adjustments.contrast, editor().adjustments.motionBlurDepthMap]).toEqual([0, 'map']);
});

it.each([
  ['ai-denoise-ready', { path: A, forEdit: true }],
  ['ai-denoise-error', { path: A, error: 'x', forEdit: true }],
  ['ai-upscale-ready', { path: A, forEdit: true }],
  ['ai-upscale-error', { path: A, error: 'x', forEdit: true }],
  ['ai-shake-reduction-ready', { path: A, forEdit: true }],
  ['ai-shake-reduction-error', { path: A, error: 'x', forEdit: true }],
])('%s does not bring the paste back', async (name, payload) => {
  await paste();
  await during(30, undo, () => void emit(name, payload));
  expect(everywhere()).toEqual(all(0));
  expect(disk[B].contrast).toBe(0);
});

it('does not wait for an undo of other photos that hangs', async () => {
  useEditorStore.setState({ copiedAdjustments: { contrast: 20 } as Partial<Adjustments> });
  await act(async () => actions.handlePasteAdjustments([B, C]));
  await wait();
  swapMs = [600_000, 0];
  await act(async () => void undo());
  await wait();
  await addMask();
  await act(async () => answer!());
  await wait();
  expect(look(editor().adjustments)).toEqual([0, ['asked']]);
});
