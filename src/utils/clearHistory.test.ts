import { toast } from 'react-toastify';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { clearPersistedHistory, loadedRecipePath, useEditorStore } from '../store/useEditorStore';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import { debouncedSave, holdEditorSaves, markEditorDraftLoaded, readSavedPhoto } from './editorAutosave';
import { followWritten } from './rapidroom/batchEdits';
import { loadSavedHistory, useSavedHistoryStore, type SavedHistory } from './savedHistory';

const A = '/photos/a.NEF';
const B = '/photos/b.NEF';
const wait = (ms = 20) => new Promise((resolve) => setTimeout(resolve, ms));
const edit = (exposure: number): Adjustments => ({ ...INITIAL_ADJUSTMENTS, exposure });

const original = useEditorStore.getState();
const savedOriginal = useSavedHistoryStore.getState();
/** What the photos' files hold, by name. */
const files = new Map<string, { adjustments: Adjustments; history: SavedHistory | null }>();
const stepsIn = (path: string) => files.get(path)?.history?.steps.map(({ label }) => label);
const store = () => useEditorStore.getState();

const history = (...exposures: number[]): SavedHistory => ({
  version: 1,
  currentStepId: `s${exposures.at(-1)}`,
  compactedSteps: 0,
  steps: exposures.map((exposure) => ({
    id: `s${exposure}`,
    label: `Exposure ${exposure}`,
    actor: 'user',
    timestamp: 1,
    changedKeys: [],
    adjustments: edit(exposure),
  })),
  snapshots: [{ id: 'named', name: 'Keep me', createdAt: 1, adjustments: edit(1) }],
});

const show = (path: string, isReady: boolean) =>
  store().setEditor({ selectedImage: { path, isReady } as SelectedImage });
/** Like the image loader: the photo is chosen at once, its file is read once nothing is written to it. */
const open = async (path: string) => {
  store().stashHistory();
  show(path, false);
  const { adjustments } = await readSavedPhoto(path, async () => files.get(path)!);
  markEditorDraftLoaded(path, adjustments);
  store().setEditor({ adjustments });
  store().resetHistory(adjustments, path);
  await loadSavedHistory(path);
  show(path, true);
};
const change = (exposure: number) => {
  const next = edit(exposure);
  store().setEditor({ adjustments: next });
  store().pushHistory(next, `Exposure ${exposure}`);
  debouncedSave(store().selectedImage!.path, next);
};
const swapFiles = () => {
  const [a, b] = [files.get(A)!, files.get(B)!];
  files.set(A, b).set(B, a);
};
const swapped = (path: string) => (path === A ? B : path === B ? A : path);

beforeEach(async () => {
  debouncedSave.cancel();
  useEditorStore.setState(original, true);
  store().resetHistory(INITIAL_ADJUSTMENTS, null);
  useSavedHistoryStore.setState(savedOriginal, true);
  files.clear();
  files.set(A, { adjustments: edit(3), history: history(1, 2, 3) });
  files.set(B, { adjustments: edit(6), history: history(4, 5, 6) });
  invoke.mockClear();
  mockCommand('history_list', () => []);
  mockCommand('history_clear', () => null);
  mockCommand('load_metadata', (args) => ({ adjustments: files.get(args!.path as string)!.adjustments }));
  mockCommand('read_edit_history', (args) => ({
    history: structuredClone(files.get(args!.path as string)!.history),
    warning: null,
    writable: true,
  }));
  mockCommand('save_metadata_and_edit_history', (args) => {
    const { path, adjustments, history } = structuredClone(args) as {
      path: string;
      adjustments: Adjustments;
      history: SavedHistory;
    };
    files.set(path, { adjustments, history });
    return { history, adjustments, historyWarning: null };
  });
  mockCommand('save_metadata_and_update_thumbnail', (args) => {
    const { path, adjustments } = args as { path: string; adjustments: Adjustments };
    files.set(path, { adjustments, history: files.get(path)!.history });
  });
});

describe('Clear History', () => {
  it('leaves one step, in the Editor and in the file', async () => {
    await open(A);
    expect(store().history).toHaveLength(3);
    change(3.5);
    await clearPersistedHistory(A);
    expect(store().history).toHaveLength(1);
    expect(stepsIn(A)).toHaveLength(1);
    expect(files.get(A)!.adjustments.exposure).toBe(3.5);
    // Nothing more to read or to write than before.
    const names = invoke.mock.calls.map(([name]) => name).filter((name) => name !== 'history_list');
    expect(names).toEqual([
      'read_edit_history',
      'save_metadata_and_edit_history',
      'history_clear',
      'save_metadata_and_edit_history',
    ]);
  });

  it('is not taken back by an edit that waited for a rename of the open photo', async () => {
    await open(A);
    const release = await holdEditorSaves(store().selectedImage, [A, B]);
    change(3.5);
    const cleared = clearPersistedHistory(A);
    await wait();
    swapFiles();
    // The rename opens the photo under its new name, and does not wait for its file.
    const opened = open(B);
    release(swapped, [A, B]);
    await Promise.all([cleared, opened]);
    expect(stepsIn(B)).toHaveLength(1);
    expect(files.get(B)!.adjustments.exposure).toBe(3.5);
    expect(files.get(B)!.history!.snapshots).toHaveLength(1);
    expect(store().history).toHaveLength(1);
    expect(store().adjustments.exposure).toBe(3.5);
    // The other photo keeps everything.
    expect(stepsIn(A)).toEqual(['Exposure 4', 'Exposure 5', 'Exposure 6']);
    // And it stays so for the next edit.
    change(4);
    await debouncedSave.flush();
    expect(stepsIn(B)).toHaveLength(2);
  });

  it.each(['before', 'after'])('is not taken back by an edit made %s it when the photo is left', async (when) => {
    await open(A);
    const release = await holdEditorSaves(store().selectedImage, [A]);
    if (when === 'before') change(3.5);
    const cleared = clearPersistedHistory(A);
    await wait();
    if (when === 'after') change(3.5);
    debouncedSave.flush();
    await open(B);
    release((path) => path);
    await cleared;
    expect(stepsIn(A)).toHaveLength(1);
    expect(files.get(A)!.adjustments.exposure).toBe(3.5);
    expect(stepsIn(B)).toHaveLength(3);
    expect(store().history).toHaveLength(3);
    await open(A);
    expect(store().history).toHaveLength(1);
  });

  it('never takes the values of the photo before for those of one that is still opening', async () => {
    await open(A);
    const release = await holdEditorSaves(store().selectedImage, [A]);
    const cleared = clearPersistedHistory(A);
    await wait();
    await open(B);
    const opened = open(A);
    const shownAsA = new Set<number>();
    const stop = useEditorStore.subscribe(({ adjustments }) => {
      if (loadedRecipePath() === A) shownAsA.add(adjustments.exposure);
    });
    release((path) => path);
    await Promise.all([cleared, opened]);
    stop();
    expect([...shownAsA]).toEqual([3]);
    expect(files.get(A)!.adjustments.exposure).toBe(3);
    expect([stepsIn(A)?.length, store().history.length]).toEqual([1, 1]);
  });

  it('also clears one that the Editor only reads, and keeps the next steps again', async () => {
    await open(A);
    useSavedHistoryStore.setState({ writable: false });
    await clearPersistedHistory(A);
    expect([stepsIn(A)?.length, store().history.length]).toEqual([1, 1]);
    change(4);
    await debouncedSave.flush();
    expect(stepsIn(A)).toEqual(['Exposure 3', 'Exposure 4']);
  });

  it.each([
    ['belongs to an older edit', { adjustments: edit(9), history: history(1, 2) }, true],
    ['can not be written', { adjustments: edit(2), history: history(1, 2) }, false],
    ['has one step', { adjustments: edit(2), history: history(2) }, true],
  ])('writes nothing to the file of a photo that is not open when its History %s', async (_, file, writable) => {
    await open(B);
    files.set(A, file);
    mockCommand('read_edit_history', () => ({ history: structuredClone(file.history), warning: null, writable }));
    await clearPersistedHistory(A);
    expect(invoke).toHaveBeenCalledWith('history_clear', { path: A });
    expect(invoke).not.toHaveBeenCalledWith('save_metadata_and_edit_history', expect.anything());
  });

  it('says so when the file of a photo that is not open kept its History', async () => {
    const error = vi.spyOn(toast, 'error').mockReturnValue('');
    await open(B);
    mockCommand('save_metadata_and_edit_history', () => ({ historyWarning: 'disk full' }));
    await clearPersistedHistory(A);
    expect(error).toHaveBeenCalledOnce();
    error.mockRestore();
  });

  it('keeps what Auto writes into the file of a photo that is not open meanwhile (#1328)', async () => {
    await open(B);
    let isWritten = false;
    mockCommand('load_metadata', (args) => {
      const path = args!.path as string;
      const { adjustments } = files.get(path)!;
      if (path === A && !isWritten) {
        isWritten = true;
        files.set(A, { ...files.get(A)!, adjustments: { ...adjustments, contrast: 30 } });
        followWritten([A]);
      }
      return { adjustments };
    });
    await clearPersistedHistory(A);
    const { adjustments, history } = files.get(A)!;
    expect([stepsIn(A)?.length, adjustments.exposure, adjustments.contrast]).toEqual([1, 3, 30]);
    expect(history!.steps[0].adjustments.contrast).toBe(30);
  });
});
