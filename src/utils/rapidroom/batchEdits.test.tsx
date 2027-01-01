// @vitest-environment jsdom
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { debouncedSave, debouncedSetHistory, useEditorActions } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { editHistory } from '../../store/videoIntegration';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import { sameAdjustmentValue } from '../editHistory';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, type Adjustments } from '../adjustments';
import type { BatchMark } from '../autoSyncBatch';
import { markEditorDraftLoaded, waitForPendingEditorSaves } from '../editorAutosave';
import {
  forgetLibraryChanges,
  nextLibraryRedo,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../libraryUndo';
import { loadSavedHistory, type SavedHistory } from '../savedHistory';
import { startBatchEdit, undoBatchEdit } from './batchEdits';
import { runWhenRead } from './pendingValues';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, options?: { count?: number; failed?: number; total?: number; error?: string }) =>
      options?.failed ? `${options.failed}/${options.total} ${options.error}` : `${key} ${options?.count ?? ''}`.trim(),
    language: 'en',
  },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    warn: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
    dismiss: vi.fn(),
    isActive: () => false,
  }),
}));

type Edits = Partial<Adjustments> | null;
interface Noted {
  other: Edits;
  written: string;
  undone: boolean;
}

const [open, other, broken] = ['/photos/open.raw', '/photos/other.raw', '/photos/broken.raw'];
const disk = new Map<string, Edits>();
const batches = new Map<number, Map<string, Noted>>();

// Behaves like rapidroom_batch_undo.rs.
const write = (path: string, next: Edits, marks: BatchMark[] = []) => {
  const before = disk.get(path) ?? null;
  disk.set(path, structuredClone(next));
  for (const { id, undone } of marks) {
    const photos = batches.get(id) ?? new Map<string, Noted>();
    batches.set(id, photos);
    const noted = photos.get(path);
    if (noted?.undone === undone) noted.written = JSON.stringify(next);
    else if (!noted && !undone && JSON.stringify(before) !== JSON.stringify(next))
      photos.set(path, { other: before, written: JSON.stringify(next), undone: false });
  }
};

const swap = (id: number, undo: boolean) => {
  const report = { restored: [] as string[], skipped: 0, failed: [] };
  for (const [path, noted] of batches.get(id) ?? []) {
    if (noted.undone === undo) continue;
    const current = disk.get(path) ?? null;
    if (JSON.stringify(current) !== noted.written) {
      report.skipped += 1;
      continue;
    }
    disk.set(path, noted.other);
    Object.assign(noted, { other: current, written: JSON.stringify(noted.other), undone: undo });
    report.restored.push(path);
  }
  return report;
};

const readHistory = (path: string, history: SavedHistory | null = null) => {
  const isCurrent = ([, photos]: [number, Map<string, Noted>]) =>
    photos.get(path)?.written === JSON.stringify(disk.get(path));
  const marks = [...batches].filter(isCurrent).map(([id, photos]) => ({ id, undone: photos.get(path)!.undone }));
  return { history: structuredClone(history), warning: null, writable: history !== null, batches: marks };
};

const actions = () => {
  let result: ReturnType<typeof useEditorActions>;
  renderToStaticMarkup(
    createElement(() => {
      result = useEditorActions();
      return null;
    }),
  );
  return result!;
};

const openPhoto = (path: string, view: 'editor' | 'library' = 'editor') => {
  const adjustments = { ...structuredClone(INITIAL_ADJUSTMENTS), ...disk.get(path) };
  useEditorStore.setState({ selectedImage: { path, isReady: true, isRaw: true } as SelectedImage });
  useEditorStore.getState().resetHistory(adjustments, path);
  markEditorDraftLoaded(path, adjustments);
  useUIStore.setState({ activeView: view });
};

let isCounted = false;
let isTooLarge = false;
const finished = async () => {
  await vi.waitFor(() => expect(isCounted).toBe(true));
  isCounted = false;
  await waitForPendingEditorSaves();
};

const paste = (paths: string[]) => {
  actions().handlePasteAdjustments(paths);
  return finished();
};

beforeEach(() => {
  resetTauriMock();
  vi.clearAllMocks();
  disk.clear();
  batches.clear();
  isCounted = false;
  useLibraryHistory.setState({ past: [], future: [] });
  useLibraryStore.setState({ multiSelectedPaths: [], libraryActivePath: null });
  useSettingsStore.setState({ appSettings: {} as never });
  useUIStore.setState({ activeView: 'library' });
  useEditorStore.setState({ selectedImage: null, copiedAdjustments: { contrast: 20 } });
  disk.set(open, { exposure: 1 });
  disk.set(other, null);
  disk.set(broken, { exposure: 3 });
  mockCommand('apply_adjustments_to_paths', (args) => {
    const paths = args?.paths as string[];
    const succeeded = paths.filter((path) => path !== broken);
    for (const path of succeeded)
      write(path, { ...disk.get(path), ...(args?.adjustments as Edits) }, args?.batches as BatchMark[]);
    const failed = paths.filter((path) => path === broken).map((path) => ({ path, error: 'read-only' }));
    return { succeeded, failed };
  });
  mockCommand('reset_adjustments_for_paths', (args) => {
    for (const path of args?.paths as string[]) write(path, {}, args?.batches as BatchMark[]);
  });
  mockCommand('get_default_raw_lens_adjustments', () => ({}));
  mockCommand('get_default_adjustments', () => ({ adjustments: {}, camera: null, source: 'factory' }));
  mockCommand('save_metadata_and_update_thumbnail', (args) =>
    write(String(args?.path), args?.adjustments as Edits, args?.batches as BatchMark[]),
  );
  mockCommand('load_metadata', (args) => ({ adjustments: disk.get(String(args?.path)) ?? null }));
  mockCommand('load_applied_preset', () => null);
  mockCommand('save_applied_preset', () => null);
  mockCommand('read_edit_history', (args) => readHistory(String(args?.path)));
  mockCommand('count_batch_edits', (args) => {
    isCounted = true;
    return { count: batches.get(Number(args?.id))?.size ?? 0, isTooLarge };
  });
  mockCommand('swap_batch_edits', (args) => swap((args?.ids as number[])[0], Boolean(args?.undo)));
});

afterEach(() => {
  debouncedSave.cancel();
  debouncedSetHistory.cancel();
});

it('one Library step takes a paste back and applies it again, without the photo that failed', async () => {
  await paste([open, other, broken]);
  expect(disk.get(open)).toMatchObject({ exposure: 1, contrast: 20 });
  expect(useLibraryHistory.getState().past).toHaveLength(1);
  expect(nextLibraryUndo()?.label).toBe('library.batchEdits.paste 2');

  await undoLibraryChange();
  expect(Object.fromEntries(disk)).toEqual({ [open]: { exposure: 1 }, [other]: null, [broken]: { exposure: 3 } });
  expect(nextLibraryUndo()).toBeNull();

  await redoLibraryChange();
  expect(disk.get(open)).toMatchObject({ exposure: 1, contrast: 20 });
  expect(disk.get(other)).toMatchObject({ contrast: 20 });
  expect(disk.get(broken)).toEqual({ exposure: 3 });
});

it('names the photo that an undo could not change', async () => {
  await paste([open, other]);
  vi.mocked(toast.error).mockClear();
  mockCommand('swap_batch_edits', () => ({
    restored: [open],
    skipped: 0,
    failed: [{ path: other, error: `The edits in ${other}.rrdata could not be read` }],
  }));
  await undoLibraryChange();
  expect(toast.error).toHaveBeenCalledExactlyOnceWith('1/2 The edits in other.raw.rrdata could not be read');
});

it('counts the photos that an undo left out or that only got their stars back', async () => {
  await paste([open, other]);
  vi.mocked(toast.error).mockClear();
  const failed = [{ path: other, error: 'damaged' }];
  mockCommand('swap_batch_edits', () => ({ restored: [open], valuesOnly: 3, skipped: 1, failed }));
  await undoLibraryChange();
  expect(toast.error).toHaveBeenCalledExactlyOnceWith('1/6 other.raw: damaged');
});

it('a batch that changed nothing records no step', async () => {
  disk.set(other, { contrast: 20 });
  mockCommand('apply_adjustments_to_paths', (args) => ({ succeeded: args?.paths, failed: [] }));
  await paste([other]);
  expect(nextLibraryUndo()).toBeNull();
});

it('one undo in the Editor takes back the open photo and the others, and redo repeats both', async () => {
  openPhoto(open);
  const before = useEditorStore.getState().adjustments;
  await paste([open, other]);
  expect(useEditorStore.getState().adjustments.contrast).toBe(20);
  expect(useEditorStore.getState().history).toHaveLength(2);

  editHistory().undo();
  await vi.waitFor(() => expect(nextLibraryRedo()).not.toBeNull());
  await waitForPendingEditorSaves();
  expect(useEditorStore.getState().adjustments).toBe(before);
  expect([disk.get(open), disk.get(other)]).toEqual([{ exposure: 1 }, null]);
  expect(editHistory().canUndo).toBe(false);

  editHistory().redo();
  await vi.waitFor(() => expect(nextLibraryUndo()).not.toBeNull());
  await waitForPendingEditorSaves();
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, contrast: 20 });
  expect(disk.get(open)).toMatchObject({ exposure: 1, contrast: 20 });
  expect(disk.get(other)).toMatchObject({ contrast: 20 });
  expect(editHistory().canRedo).toBe(false);
});

it('undoes a later slider edit of the open photo first and then the paste', async () => {
  openPhoto(open);
  await paste([open, other]);
  await new Promise((resolve) => setTimeout(resolve, 5));
  actions().setAdjustments({ exposure: 2 }, 'Exposure');
  debouncedSave(open, useEditorStore.getState().adjustments);
  await debouncedSave.flush();

  editHistory().undo();
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, contrast: 20 });
  expect(disk.get(other)).toMatchObject({ contrast: 20 });
  editHistory().undo();
  await vi.waitFor(() => expect(nextLibraryRedo()).not.toBeNull());
  expect(disk.get(open)).toEqual({ exposure: 1 });
  expect(disk.get(other)).toBeNull();
  expect(toast.info).not.toHaveBeenCalled();
});

it('leaves a photo that was edited after the paste alone and says so', async () => {
  openPhoto(open);
  await paste([open, other]);
  actions().setAdjustments({ exposure: 2 }, 'Exposure');
  const edited = useEditorStore.getState().adjustments;
  await undoLibraryChange();
  expect(useEditorStore.getState().adjustments).toBe(edited);
  expect(disk.get(open)).toMatchObject({ exposure: 2, contrast: 20 });
  expect(disk.get(other)).toBeNull();
  expect(toast.info).toHaveBeenCalledWith('library.batchEdits.skipped 1');
});

it('reads a photo again that was opened after the paste', async () => {
  await paste([open, other]);
  openPhoto(open);
  expect(useEditorStore.getState().adjustments.contrast).toBe(20);
  await undoLibraryChange();
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, contrast: 0 });
  expect(disk.get(open)).toEqual({ exposure: 1 });
});

it('a photo opened after the paste is no later edit once its own edits are undone', async () => {
  await paste([open, other]);
  openPhoto(open);
  await loadSavedHistory(open);
  await new Promise((resolve) => setTimeout(resolve, 5));
  actions().setAdjustments({ exposure: 2 }, 'Exposure');
  debouncedSave(open, useEditorStore.getState().adjustments);
  await debouncedSave.flush();
  editHistory().undo();
  editHistory().undo();
  await vi.waitFor(() => expect(nextLibraryRedo()).not.toBeNull());
  expect(toast.info).not.toHaveBeenCalled();
  expect(disk.get(open)).toEqual({ exposure: 1 });
  expect(disk.get(other)).toBeNull();
});

it('takes back a reset of the open photo together with the others', async () => {
  disk.set(other, { exposure: 2 });
  openPhoto(open, 'library');
  actions().handleResetAdjustments([open, other]);
  await finished();
  expect(useEditorStore.getState().adjustments.exposure).toBe(0);
  expect(disk.get(open)).toMatchObject({ exposure: 0 });
  await undoLibraryChange();
  expect(useEditorStore.getState().adjustments.exposure).toBe(1);
  expect([disk.get(open), disk.get(other)]).toEqual([{ exposure: 1 }, { exposure: 2 }]);
});

it('an edit of only the photo open in the Editor stays an Editor step', () => {
  openPhoto(open);
  actions().handlePasteAdjustments([open]);
  expect(nextLibraryUndo()).toBeNull();
  editHistory().undo();
  expect(useEditorStore.getState().adjustments.contrast).toBe(0);
});

it('says that a batch dropped from memory cannot be undone, and leaves the older step alone', async () => {
  await paste([open]);
  const older = nextLibraryUndo();
  useEditorStore.setState({ copiedAdjustments: { contrast: 40 } });
  await paste([open]);
  mockCommand('swap_batch_edits', () => null);
  await undoLibraryChange();
  expect(toast.error).toHaveBeenCalledWith('library.batchEdits.gone');
  expect(disk.get(open)).toMatchObject({ contrast: 40 });
  expect(nextLibraryUndo()).toBe(older);
  expect(nextLibraryRedo()).toBeNull();
});

it('says right after the command that a batch is too large to keep in memory', async () => {
  isTooLarge = true;
  await paste([open]);
  isTooLarge = false;
  await vi.waitFor(() => expect(toast.warn).toHaveBeenCalledTimes(1));
  expect(vi.mocked(toast.warn).mock.calls[0][0]).toBe('library.batchEdits.tooLarge');
  await undoLibraryChange();
  expect(disk.get(open)?.contrast ?? 0).toBe(0);
});

it('stays one step in the Editor when an older rating is written after the paste', async () => {
  const image = { path: other, is_pending: true, keywords: [], rating: 0 } as unknown as ImageFile;
  let answer = (_: unknown) => {};
  mockCommand(Invokes.ReadPendingValues, () => new Promise((resolve) => (answer = resolve)));
  useLibraryStore.setState({ imageList: [image], imageRatings: {} });
  openPhoto(open);
  const rate = vi.fn(() =>
    recordLibraryChange({ label: 'rating', undo: () => Promise.resolve(), redo: () => Promise.resolve() }),
  );
  expect(runWhenRead([other], rate)).toBe(true);
  await new Promise((resolve) => setTimeout(resolve, 5));
  await paste([open, other]);
  answer([{ ...image, is_pending: undefined }]);
  await vi.waitFor(() => expect(rate).toHaveBeenCalled());

  editHistory().undo();
  await vi.waitFor(() => expect(nextLibraryRedo()).not.toBeNull());
  expect([disk.get(open), disk.get(other)]).toEqual([{ exposure: 1 }, null]);
  expect(nextLibraryUndo()?.label).toBe('rating');
  useLibraryStore.setState({ imageList: [] });
});

it('the Undo button of a Style does nothing once a rename has given its paths to other photos', async () => {
  const step = startBatchEdit('style', [other], false)!;
  write(other, { contrast: 20 }, [{ id: step.id, undone: false }]);
  await step.finish(Promise.resolve());
  forgetLibraryChanges();
  await undoBatchEdit(step);
  expect(disk.get(other)).toEqual({ contrast: 20 });
  expect(toast.error).toHaveBeenCalledWith('library.batchEdits.gone');
});

const pause = () => new Promise((resolve) => setTimeout(resolve, 5));
const rate = async (label: string) => {
  await pause();
  recordLibraryChange({ label, undo: () => Promise.resolve(), redo: () => Promise.resolve() });
};
const slide = async (exposure: number) => {
  await pause();
  actions().setAdjustments({ exposure }, 'Exposure');
  debouncedSave(open, useEditorStore.getState().adjustments);
  await debouncedSave.flush();
  await waitForPendingEditorSaves();
};

const state = () => {
  const { exposure, contrast } = useEditorStore.getState().adjustments;
  return [exposure, contrast, nextLibraryUndo()?.label ?? null];
};
const walk = async (direction: 'undo' | 'redo', states: unknown[][]) => {
  for (const expected of states) {
    const [exposure] = state();
    await pause();
    editHistory()[direction]();
    await vi.waitFor(() => expect(state()).toEqual(expected));
    if (exposure !== expected[0]) {
      debouncedSave(open, useEditorStore.getState().adjustments);
      await debouncedSave.flush();
      await waitForPendingEditorSaves();
    }
    await pause();
  }
};

it('redo reaches slider steps that followed a paste into the open photo', async () => {
  openPhoto(open);
  await paste([open, other]);
  await slide(2);
  await slide(3);
  const paste2 = 'library.batchEdits.paste 2';
  const states = [
    [3, 20, paste2],
    [2, 20, paste2],
    [1, 20, paste2],
    [1, 0, null],
  ];
  expect(state()).toEqual(states[0]);
  for (let round = 0; round < 2; round += 1) {
    await walk('undo', states.slice(1));
    await walk('redo', states.slice(0, -1).reverse());
    expect(editHistory().canRedo).toBe(false);
  }
});

it('redo reaches slider steps that followed a paste in the Library, in their order', async () => {
  const step = (id: string, adjustments: Edits) => ({
    id,
    label: id,
    actor: 'user' as const,
    timestamp: 1,
    changedKeys: [],
    adjustments: adjustments as Adjustments,
  });
  let file: SavedHistory | null = null;
  // Behaves like step_history_locked in rapidroom_history.rs.
  const follow = () => {
    const current = normalizeLoadedAdjustments(disk.get(open) as Adjustments);
    const holds = (saved: SavedHistory['steps'][number]) =>
      sameAdjustmentValue(normalizeLoadedAdjustments(saved.adjustments), current);
    file!.currentStepId = file!.steps.find(holds)!.id;
  };
  mockCommand('read_edit_history', () => readHistory(open, file));
  mockCommand('save_metadata_and_edit_history', (args) => {
    write(open, args?.adjustments as Edits, args?.batches as BatchMark[]);
    file = structuredClone(args?.history as SavedHistory);
    return { history: null, adjustments: args?.adjustments, historyWarning: null };
  });
  mockCommand('swap_batch_edits', (args) => {
    const report = swap((args?.ids as number[])[0], Boolean(args?.undo));
    follow();
    return report;
  });
  const unpasted = { ...structuredClone(INITIAL_ADJUSTMENTS), exposure: 1 };
  disk.set(open, unpasted);
  await paste([open, other]);
  const original = step('original', unpasted);
  const pasted = step('pasted', disk.get(open)!);
  file = { version: 1, currentStepId: 'pasted', compactedSteps: 0, steps: [original, pasted], snapshots: [] };
  openPhoto(open);
  await loadSavedHistory(open);
  await slide(2);
  await rate('rating');
  await slide(3);

  const paste2 = 'library.batchEdits.paste 2';
  const states = [
    [3, 20, 'rating'],
    [2, 20, 'rating'],
    [2, 20, paste2],
    [1, 20, paste2],
    [1, 0, null],
  ];
  expect(state()).toEqual(states[0]);
  await walk('undo', states.slice(1));
  await walk('redo', states.slice(0, -1).reverse());
  expect(editHistory().canRedo).toBe(false);
});
