import { afterEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import { clearPersistedHistory, useEditorStore } from '../store/useEditorStore';
import { batchesOf, markBatchEdit } from './autoSyncBatch';
import {
  createHistorySnapshot,
  beginAiCompletion,
  editorDraftWrite,
  historyForFile,
  loadSavedHistory,
  recordAiCompletion,
  restoreHistorySnapshot,
  serializeHistory,
  useSavedHistoryStore,
  type SavedHistory,
} from './savedHistory';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const initialEditorState = useEditorStore.getState();
const initialSavedState = useSavedHistoryStore.getState();

afterEach(() => {
  vi.mocked(invoke).mockReset();
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  useEditorStore.setState(initialEditorState, true);
  useSavedHistoryStore.setState(initialSavedState, true);
});

async function openPhoto(path: string, adjustments: Adjustments, saved: SavedHistory | null) {
  useEditorStore.getState().setEditor({ selectedImage: { path, isReady: true } as SelectedImage, adjustments });
  useEditorStore.getState().resetHistory(adjustments, path);
  vi.mocked(invoke).mockResolvedValueOnce({ history: saved, warning: null, writable: true });
  await loadSavedHistory(path);
}

function edit(adjustments: Adjustments) {
  useEditorStore.getState().pushHistory(adjustments);
  useEditorStore.getState().setEditor({ adjustments });
}

const serialize = (adjustments: Adjustments) =>
  serializeHistory(useEditorStore.getState(), useSavedHistoryStore.getState(), adjustments)!;

describe('portable saved History', () => {
  it('round-trips exact-path history, stable IDs and snapshots across restart and branches', async () => {
    const path = '/photos/a.NEF?vc=0f8fad';
    await openPhoto(path, INITIAL_ADJUSTMENTS, null);
    const first = { ...INITIAL_ADJUSTMENTS, exposure: 0.3 };
    edit(first);
    createHistorySnapshot('Before contrast');
    const second = { ...first, contrast: 12 };
    edit(second);
    const saved = serialize(second);
    expect(saved.steps.map((step) => step.label)).toEqual(['Initial state', 'Exposure 0 → +0.3', 'Contrast 0 → +12']);
    expect(saved.steps[2].display).toEqual({ name: 'Contrast', delta: '+12', value: '12' });
    expect(serialize(second).steps.map((step) => step.id)).toEqual(saved.steps.map((step) => step.id));

    // Restart: a fresh editor reads the file back.
    useEditorStore.setState(initialEditorState, true);
    await openPhoto(path, second, JSON.parse(JSON.stringify(saved)));
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('read_edit_history', { path });
    expect(useEditorStore.getState().history).toHaveLength(3);
    expect(useEditorStore.getState().historyIndex).toBe(2);
    expect(useSavedHistoryStore.getState().snapshots[0].adjustments).toEqual(first);

    // Branch from the earlier step: later steps are replaced, earlier IDs are kept.
    useEditorStore.getState().undo();
    const branch = { ...first, contrast: -10 };
    edit(branch);
    const branched = serialize(branch);
    expect(branched.steps.map((step) => step.id)).not.toContain(saved.steps[2].id);
    expect(branched.steps[0].id).toBe(saved.steps[0].id);

    // Restoring a snapshot adds an editable step and leaves the snapshot unchanged.
    restoreHistorySnapshot(branched.snapshots[0].id);
    expect(useEditorStore.getState().adjustments).toEqual(first);
    expect(useEditorStore.getState().history).toHaveLength(4);
    expect(useEditorStore.getState().historyDetails[3]?.label).toBe('Snapshot: Before contrast');
    expect(useSavedHistoryStore.getState().snapshots[0].adjustments).toEqual(first);
  });

  it('ignores a history whose current step does not match the photo and never writes while loading', async () => {
    const path = '/photos/b.NEF';
    const saved: SavedHistory = {
      version: 1,
      currentStepId: 'b',
      steps: [
        {
          id: 'a',
          label: 'Initial state',
          actor: 'system',
          timestamp: 1,
          changedKeys: [],
          adjustments: INITIAL_ADJUSTMENTS,
        },
        {
          id: 'b',
          label: 'Exposure',
          actor: 'user',
          timestamp: 2,
          changedKeys: ['exposure'],
          adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2 },
        },
      ],
      compactedSteps: 3,
      snapshots: [{ id: 's', name: 'Keep me', createdAt: 3, adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2 } }],
    };
    // The sidecar was edited elsewhere after this history was written.
    const current = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    await openPhoto(path, current, saved);
    expect(useEditorStore.getState().history).toHaveLength(1);
    expect(vi.mocked(invoke)).toHaveBeenCalledTimes(1);

    // Its steps are stale, but its named snapshots survive the next save.
    expect(useSavedHistoryStore.getState().snapshots).toEqual(saved.snapshots);
    expect(useSavedHistoryStore.getState().compacted).toBe(0);
    const next = { ...current, contrast: 5 };
    edit(next);
    vi.mocked(invoke).mockResolvedValueOnce({ history: null, adjustments: next, historyWarning: null });
    await editorDraftWrite(path, next)();
    const request = vi.mocked(invoke).mock.lastCall?.[1] as { history: SavedHistory };
    expect(vi.mocked(invoke).mock.lastCall?.[0]).toBe('save_metadata_and_edit_history');
    expect(request.history.snapshots).toEqual(saved.snapshots);
    expect(request.history.compactedSteps).toBe(0);
    expect(request.history.steps.map((step) => step.id)).not.toContain('a');
  });

  it('saves the sidecar alone when the History file is unreadable or newer', async () => {
    const path = '/photos/c.NEF';
    useEditorStore.getState().setEditor({ selectedImage: { path, isReady: true } as SelectedImage });
    useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, path);
    vi.mocked(invoke).mockResolvedValueOnce({
      history: null,
      warning: 'History version is not supported',
      writable: false,
    });
    await loadSavedHistory(path);
    expect(useSavedHistoryStore.getState().warning).toBe('History version is not supported');
    const next = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    edit(next);
    vi.mocked(invoke).mockResolvedValueOnce(undefined);
    await editorDraftWrite(path, next)();
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('save_metadata_and_update_thumbnail', {
      path,
      adjustments: next,
    });
  });

  it('keeps compacted count and step IDs when restoring a stashed multi-step history whose step IDs match disk', async () => {
    const path = '/photos/cached-history.NEF';
    const first = { ...INITIAL_ADJUSTMENTS, exposure: 0.5 };
    const saved: SavedHistory = {
      version: 1,
      currentStepId: 'step-2',
      compactedSteps: 4,
      steps: [
        {
          id: 'step-1',
          label: 'Initial state',
          actor: 'system',
          timestamp: 1,
          changedKeys: [],
          adjustments: INITIAL_ADJUSTMENTS,
        },
        {
          id: 'step-2',
          label: 'Exposure 0 → +0.5',
          actor: 'user',
          timestamp: 2,
          changedKeys: ['exposure'],
          adjustments: first,
        },
      ],
      snapshots: [{ id: 'snap-1', name: 'Base', createdAt: 3, adjustments: INITIAL_ADJUSTMENTS }],
    };

    await openPhoto(path, first, saved);
    useEditorStore.getState().stashHistory();
    // Simulate switching away to another photo.
    await openPhoto('/photos/other.NEF', INITIAL_ADJUSTMENTS, null);

    // Return to the original photo: resetHistory restores the stashed 2-step history before loadSavedHistory runs.
    useEditorStore
      .getState()
      .setEditor({ selectedImage: { path, isReady: true } as SelectedImage, adjustments: first });
    useEditorStore.getState().resetHistory(first, path);
    expect(useEditorStore.getState().history).toHaveLength(2);
    vi.mocked(invoke).mockResolvedValueOnce({ history: saved, warning: null, writable: true });
    await loadSavedHistory(path);

    expect(useSavedHistoryStore.getState()).toMatchObject({
      path,
      writable: true,
      compacted: 4,
      stepIds: ['step-1', 'step-2'],
      snapshots: saved.snapshots,
    });

    // If the file on disk has unrelated step IDs and cannot be reconciled with the multi-step
    // local history, keep History read-only so a full write never drops the earlier disk steps.
    const diverged: SavedHistory = {
      ...saved,
      currentStepId: 'other-2',
      steps: [
        { ...saved.steps[0], id: 'other-1' },
        { ...saved.steps[1], id: 'other-2' },
      ],
    };
    vi.mocked(invoke).mockResolvedValueOnce({ history: diverged, warning: null, writable: true });
    await loadSavedHistory(path);
    expect(useSavedHistoryStore.getState()).toMatchObject({
      path,
      writable: false,
      compacted: 0,
      stepIds: [],
      snapshots: saved.snapshots,
    });
    const nextEdit = { ...first, contrast: 11 };
    edit(nextEdit);
    vi.mocked(invoke).mockResolvedValueOnce(undefined);
    await editorDraftWrite(path, nextEdit)();
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('save_metadata_and_update_thumbnail', {
      path,
      adjustments: nextEdit,
    });
  });

  it('keeps saving a History whose file dropped steps in the middle, and counts each of them once', async () => {
    const path = '/photos/masked.NEF';
    let file: SavedHistory | null = null;
    vi.mocked(invoke).mockImplementation(async (command, args) => {
      if (command === 'read_edit_history') return { history: file, warning: null, writable: true };
      expect(command).toBe('save_metadata_and_edit_history');
      const { history } = args as { history: SavedHistory };
      // The backend makes room: the second step goes at every save.
      const steps = history.steps.filter((_, index) => index !== 1);
      file = { ...history, steps, compactedSteps: history.compactedSteps + 1 };
      return { adjustments: null, history: file, historyWarning: null };
    });
    const open = async (adjustments: Adjustments) => {
      useEditorStore.getState().setEditor({ selectedImage: { path, isReady: true } as SelectedImage, adjustments });
      useEditorStore.getState().resetHistory(adjustments, path);
      await loadSavedHistory(path);
    };
    const save = async (contrast: number) => {
      const next = { ...INITIAL_ADJUSTMENTS, contrast };
      edit(next);
      await editorDraftWrite(path, next)();
      return next;
    };
    await open(INITIAL_ADJUSTMENTS);
    await save(1);
    await save(2);
    const last = await save(3);
    expect(file).toMatchObject({ compactedSteps: 1, steps: { length: 3 } });

    // Another photo and back: the steps are still in memory.
    useEditorStore.getState().stashHistory();
    await open(last);
    expect(useEditorStore.getState().history).toHaveLength(4);
    expect(useSavedHistoryStore.getState()).toMatchObject({ writable: true, warning: null, compacted: 0 });
    await save(4);
    expect(file).toMatchObject({ compactedSteps: 1, steps: { length: 4 } });
  });

  it('merges earlier disk steps when the user edits before loadSavedHistory resolves', async () => {
    const path = '/photos/quick-edit-during-load.NEF';
    const diskBase = { ...INITIAL_ADJUSTMENTS };
    const diskCurrent = { ...INITIAL_ADJUSTMENTS, exposure: 0.6 };
    const saved: SavedHistory = {
      version: 1,
      currentStepId: 'disk-2',
      compactedSteps: 3,
      steps: [
        {
          id: 'disk-1',
          label: 'Initial state',
          actor: 'system',
          timestamp: 1,
          changedKeys: [],
          adjustments: diskBase,
        },
        {
          id: 'disk-2',
          label: 'Exposure',
          actor: 'user',
          timestamp: 2,
          changedKeys: ['exposure'],
          adjustments: diskCurrent,
        },
      ],
      snapshots: [{ id: 'snap-1', name: 'Disk snap', createdAt: 3, adjustments: diskCurrent }],
    };

    // Cached photo opens with one local step matching diskCurrent, and loadSavedHistory starts.
    useEditorStore
      .getState()
      .setEditor({ selectedImage: { path, isReady: true } as SelectedImage, adjustments: diskCurrent });
    useEditorStore.getState().resetHistory(diskCurrent, path);
    let resolveRead!: (read: unknown) => void;
    vi.mocked(invoke).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveRead = resolve;
        }),
    );
    const loading = loadSavedHistory(path);

    // User makes a quick edit before read_edit_history resolves.
    const quickEdit = { ...diskCurrent, contrast: 18 };
    edit(quickEdit);
    expect(useEditorStore.getState().history).toHaveLength(2);

    resolveRead({ history: saved, warning: null, writable: true });
    await loading;

    // Disk steps [disk-1, disk-2] were merged ahead of quickEdit instead of being dropped.
    expect(useSavedHistoryStore.getState()).toMatchObject({
      path,
      writable: true,
      compacted: 3,
      stepIds: ['disk-1', 'disk-2'],
      snapshots: saved.snapshots,
    });
    expect(useEditorStore.getState().history).toHaveLength(3);
    expect(useEditorStore.getState().historyIndex).toBe(2);
    expect(
      useEditorStore
        .getState()
        .historyDetails.slice(0, 2)
        .map((d) => d?.id),
    ).toEqual(['disk-1', 'disk-2']);

    vi.mocked(invoke).mockResolvedValueOnce({ history: null, adjustments: quickEdit, historyWarning: null });
    await editorDraftWrite(path, quickEdit)();
    const req = vi.mocked(invoke).mock.lastCall?.[1] as { history: SavedHistory };
    expect(vi.mocked(invoke).mock.lastCall?.[0]).toBe('save_metadata_and_edit_history');
    expect(req.history.compactedSteps).toBe(3);
    expect(req.history.steps.slice(0, 2).map((s) => s.id)).toEqual(['disk-1', 'disk-2']);
    expect(req.history.steps).toHaveLength(3);
  });

  it('does not write another photo adjustments when switching photos during HistoryClear', async () => {
    const firstPath = '/photos/clear-a.NEF';
    const secondPath = '/photos/clear-b.NEF';
    await openPhoto(firstPath, INITIAL_ADJUSTMENTS, null);
    let finishClear!: () => void;
    const cleared = new Promise<void>((resolve) => {
      finishClear = resolve;
    });
    vi.mocked(invoke).mockImplementationOnce(() => cleared);

    const clearing = clearPersistedHistory(firstPath);
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('history_clear', { path: firstPath }));
    const second = { ...INITIAL_ADJUSTMENTS, exposure: 2 };
    await openPhoto(secondPath, second, null);
    finishClear();
    await clearing;

    expect(useEditorStore.getState().selectedImage?.path).toBe(secondPath);
    expect(useEditorStore.getState().adjustments).toBe(second);
    expect(invoke).not.toHaveBeenCalledWith('save_metadata_and_update_thumbnail', {
      path: firstPath,
      adjustments: second,
    });
    expect(invoke).not.toHaveBeenCalledWith(
      'save_metadata_and_edit_history',
      expect.objectContaining({ path: firstPath }),
    );
  });

  it('keeps an unverified one-step stale cache read-only instead of overwriting newer disk steps', async () => {
    const path = '/photos/stale-cache-one-step.NEF';
    const staleCached = { ...INITIAL_ADJUSTMENTS, exposure: 0.2 };
    const newerDisk = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };
    const saved: SavedHistory = {
      version: 1,
      currentStepId: 'd2',
      compactedSteps: 1,
      steps: [
        {
          id: 'd1',
          label: 'Initial state',
          actor: 'system',
          timestamp: 1,
          changedKeys: [],
          adjustments: INITIAL_ADJUSTMENTS,
        },
        {
          id: 'd2',
          label: 'Exposure',
          actor: 'user',
          timestamp: 2,
          changedKeys: ['exposure'],
          adjustments: newerDisk,
        },
      ],
      snapshots: [{ id: 'snap-1', name: 'Disk snap', createdAt: 3, adjustments: newerDisk }],
    };

    useEditorStore
      .getState()
      .setEditor({ selectedImage: { path, isReady: true } as SelectedImage, adjustments: staleCached });
    useEditorStore.getState().resetHistory(staleCached, path);
    vi.mocked(invoke).mockResolvedValueOnce({ history: saved, warning: null, writable: true });
    await loadSavedHistory(path, { unverifiedCache: true });

    expect(useSavedHistoryStore.getState()).toMatchObject({
      path,
      writable: false,
      stepIds: [],
      snapshots: saved.snapshots,
    });
    expect(useSavedHistoryStore.getState().warning).toBeTruthy();

    const quickEdit = { ...staleCached, contrast: 14 };
    edit(quickEdit);
    vi.mocked(invoke).mockResolvedValueOnce(undefined);
    await editorDraftWrite(path, quickEdit)();
    expect(vi.mocked(invoke)).toHaveBeenLastCalledWith('save_metadata_and_update_thumbnail', {
      path,
      adjustments: quickEdit,
    });
  });
});

it('an AI result that arrives in the open photo belongs to the paste that asked for it', async () => {
  const path = '/photos/pasted.NEF';
  const mark = { id: 7, undone: false };
  const arrive = (exposure: number) => {
    const before = beginAiCompletion();
    useEditorStore.getState().setEditor({ adjustments: { ...before, exposure } });
    recordAiCompletion(before);
    return batchesOf(useEditorStore.getState().adjustments, path).batches;
  };
  const pasted = { ...INITIAL_ADJUSTMENTS, contrast: 5 };
  markBatchEdit(pasted, mark);
  await openPhoto(path, pasted, null);
  expect(arrive(1)).toEqual([mark]);
  expect(arrive(2)).toEqual([mark]);
  edit({ ...useEditorStore.getState().adjustments, contrast: 9 });
  expect(arrive(3)).toBeUndefined();
});

describe('the 50 steps that a file holds', () => {
  const history = (count: number, current: number) =>
    ({
      version: 1,
      currentStepId: `${current}`,
      compactedSteps: 2,
      steps: Array.from({ length: count }, (_, id) => ({ id: `${id}` })),
      snapshots: [],
    }) as unknown as SavedHistory;
  const kept = (count: number, current: number) => {
    const { steps, compactedSteps } = historyForFile(history(count, current));
    return { first: steps[0].id, from: steps[1].id, to: steps.at(-1)!.id, count: steps.length, compactedSteps };
  };

  it('are the initial state and the newest ones', () => {
    expect(historyForFile(history(50, 49)).steps).toHaveLength(50);
    expect(kept(201, 200)).toEqual({ first: '0', from: '152', to: '200', count: 50, compactedSteps: 153 });
  });

  it('go on both sides of the current step after many undone ones', () => {
    expect(kept(201, 100)).toEqual({ first: '0', from: '76', to: '124', count: 50, compactedSteps: 153 });
    expect(kept(201, 0)).toEqual({ first: '0', from: '1', to: '49', count: 50, compactedSteps: 153 });
  });
});
