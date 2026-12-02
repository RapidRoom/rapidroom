import { afterEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import { useEditorStore } from '../store/useEditorStore';
import {
  createHistorySnapshot,
  editorDraftWrite,
  loadSavedHistory,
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
});
