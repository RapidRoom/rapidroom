import { afterEach, describe, expect, it } from 'vitest';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import { invoke, mockCommand } from '../test/tauriMock';
import { startRename, startSwap } from '../test/renames';
import { debouncedSave } from '../utils/editorAutosave';
import { holdPhotoWrites } from '../utils/photoWriteQueue';
import { clearPersistedHistory, useEditorStore } from './useEditorStore';

const initialEditorState = useEditorStore.getState();

afterEach(() => {
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  useEditorStore.setState(initialEditorState, true);
});

function openPhoto(path: string, adjustments: Adjustments) {
  useEditorStore.getState().setEditor({ selectedImage: { path } as SelectedImage });
  useEditorStore.getState().resetHistory(adjustments, path);
}

describe('per-photo edit history', () => {
  it('does not save a stack under a different photo while that photo is loading', () => {
    const edited = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    openPhoto('/photos/loaded.NEF', INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(edited, 'Loaded edit');
    useEditorStore.getState().stashHistory();

    useEditorStore.getState().setEditor({ selectedImage: { path: '/photos/loading.NEF' } as SelectedImage });
    useEditorStore.getState().stashHistory();

    openPhoto('/photos/loading.NEF', edited);
    expect(useEditorStore.getState().history).toEqual([edited]);
    expect(useEditorStore.getState().historyIndex).toBe(0);
    useEditorStore.getState().stashHistory();

    openPhoto('/photos/loaded.NEF', edited);
    expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Loaded edit');
  });

  it('keeps virtual copies under separate exact-path keys', () => {
    const originalPath = '/photos/a.NEF';
    const copyPath = '/photos/a.NEF?vc=copy';
    const originalEdit = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    const copyEdit = { ...INITIAL_ADJUSTMENTS, exposure: -1 };

    openPhoto(originalPath, INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(originalEdit, 'Original edit');
    useEditorStore.getState().stashHistory();
    openPhoto(copyPath, INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(copyEdit, 'Copy edit');
    useEditorStore.getState().stashHistory();

    openPhoto(originalPath, originalEdit);
    expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Original edit');
    openPhoto(copyPath, copyEdit);
    expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Copy edit');
  });

  it('goes along with the photo when another one gets its name', () => {
    const [a, b] = ['/photos/a.NEF', '/photos/b.NEF'];
    const edit = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    openPhoto(a, INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(edit, 'Edit of a');
    useEditorStore.getState().stashHistory();
    startSwap(a, b)();

    // The same recipe, but never edited step by step.
    openPhoto(a, edit);
    expect(useEditorStore.getState().history).toEqual([edit]);
    useEditorStore.getState().stashHistory();
    openPhoto(b, edit);
    expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Edit of a');
  });

  it('goes along with a photo that was closed in the Library, and is gone with one that is deleted while open', () => {
    const [a, b] = ['/photos/a.NEF', '/photos/b.NEF'];
    const edit = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    openPhoto(a, INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(edit, 'Edit of a');
    useEditorStore.getState().setEditor({ selectedImage: null });
    startSwap(a, b)();

    // Opening a photo puts the steps of the one before away.
    useEditorStore.getState().stashHistory();
    openPhoto(a, edit);
    expect(useEditorStore.getState().history).toEqual([edit]);
    useEditorStore.getState().stashHistory();
    openPhoto(b, edit);
    expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Edit of a');

    startRename({ [b]: null })();
    useEditorStore.getState().stashHistory();
    openPhoto(b, edit);
    expect(useEditorStore.getState().history).toEqual([edit]);
  });

  it('goes along with the open photo when the Editor opens it again only after another one got its name', () => {
    const [a, b] = ['/photos/a.NEF', '/photos/b.NEF'];
    const edit = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    const swapped = (path: string) => (path === a ? b : path === b ? a : path);
    openPhoto(a, INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(edit, 'Edit of a');
    const { giveNames, release } = holdPhotoWrites((path) => [a, b].includes(path), [a, b]);
    giveNames(swapped, [a, b]);
    useEditorStore.getState().stashHistory();
    openPhoto(b, edit);
    release((path) => path, [a, b]);
    expect(useEditorStore.getState().historyDetails[1]?.label).toBe('Edit of a');
    useEditorStore.getState().stashHistory();
    openPhoto(a, edit);
    expect(useEditorStore.getState().history).toEqual([edit]);
  });

  it('is gone with the photo when that is deleted', () => {
    const path = '/photos/a.NEF';
    const edit = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    openPhoto(path, INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(edit, 'Edit');
    useEditorStore.getState().stashHistory();
    startRename({ [path]: null })();
    openPhoto(path, edit);
    expect(useEditorStore.getState().history).toEqual([edit]);
  });

  it('keeps the 20 most recently used photos and evicts the oldest', () => {
    const edited = (exposure: number) => ({ ...INITIAL_ADJUSTMENTS, exposure });
    for (let index = 0; index < 20; index += 1) {
      openPhoto(`/photos/lru-${index}.NEF`, INITIAL_ADJUSTMENTS);
      useEditorStore.getState().pushHistory(edited(index + 1), `Edit ${index}`);
      useEditorStore.getState().stashHistory();
    }

    openPhoto('/photos/lru-0.NEF', edited(1));
    expect(useEditorStore.getState().history).toHaveLength(2);
    useEditorStore.getState().stashHistory();
    openPhoto('/photos/lru-20.NEF', INITIAL_ADJUSTMENTS);
    useEditorStore.getState().pushHistory(edited(21), 'Edit 20');
    useEditorStore.getState().stashHistory();

    openPhoto('/photos/lru-0.NEF', edited(1));
    expect(useEditorStore.getState().history).toHaveLength(2);
    useEditorStore.getState().stashHistory();
    openPhoto('/photos/lru-1.NEF', edited(2));
    expect(useEditorStore.getState().history).toEqual([edited(2)]);
    expect(useEditorStore.getState().historyIndex).toBe(0);
  });
});

describe('Clear History during a rename', () => {
  const clear = async (end: () => void) => {
    invoke.mockClear();
    mockCommand('save_metadata_and_update_thumbnail', () => null);
    mockCommand('history_clear', () => null);
    mockCommand('read_edit_history', () => ({ history: null, warning: null, writable: true }));
    debouncedSave('/photos/a.NEF', { ...INITIAL_ADJUSTMENTS, exposure: 1 });
    const done = clearPersistedHistory('/photos/a.NEF');
    await new Promise((resolve) => setTimeout(resolve, 20));
    end();
    await done;
    return invoke.mock.calls.filter(([name]) => name !== 'history_list').map(([name, args]) => [name, args?.path]);
  };

  it('clears that of the photo, not of the one that gets its name', async () => {
    expect(await clear(startSwap('/photos/a.NEF', '/photos/b.NEF'))).toEqual([
      ['save_metadata_and_update_thumbnail', '/photos/b.NEF'],
      ['history_clear', '/photos/b.NEF'],
      // Not open: its file tells whether there is more to clear.
      ['read_edit_history', '/photos/b.NEF'],
    ]);
  });

  it('clears nothing when the photo is deleted', async () => {
    expect(await clear(startRename({ '/photos/a.NEF': null }))).toEqual([]);
  });
});
