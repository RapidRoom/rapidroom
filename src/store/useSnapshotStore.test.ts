// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { invoke, mockCommand } from '../test/tauriMock';
import { startRename, startSwap } from '../test/renames';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { debouncedSave } from '../utils/editorAutosave';
import {
  canRedoLibraryChange,
  forgetLibraryChanges,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
  whileUndoWaits,
} from '../utils/libraryUndo';
import { holdPhotoWrites, queuePhotoWrite } from '../utils/photoWriteQueue';
import { debouncedSetHistory, historyTimeline, useEditorStore } from './useEditorStore';
import {
  createSnapshot,
  deleteSnapshot,
  renameSnapshot,
  snapshotToVirtualCopy,
  updateSnapshot,
  useSnapshotStore,
} from './useSnapshotStore';
import { useUIStore } from './useUIStore';

const edit = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
const sent = () =>
  invoke.mock.calls.filter(([name]) => name !== 'snapshot_list').map(([name, args]) => [name, args?.path]);
const tick = (ms = 20) => new Promise((resolve) => setTimeout(resolve, ms));

beforeEach(() => {
  invoke.mockClear();
  for (const name of ['snapshot_create', 'snapshot_update', 'snapshot_rename', 'snapshot_delete'])
    mockCommand(name, () => ({ id: 's' }));
  mockCommand('snapshot_to_virtual_copy', () => '/b.NEF?vc=1');
  mockCommand('snapshot_list', () => []);
});

it.each([
  ['a new', () => createSnapshot('/a.NEF'), 'snapshot_create'],
  ['an updated', () => updateSnapshot('/a.NEF', 's'), 'snapshot_update'],
])('%s snapshot has the edit that was not saved yet', async (_, take, command) => {
  const saved: string[] = [];
  mockCommand('save_metadata_and_update_thumbnail', async () => {
    await tick();
    saved.push('edit');
  });
  mockCommand(command, () => {
    saved.push('snapshot');
    return { id: 's' };
  });
  debouncedSave('/a.NEF', edit);
  await take();
  expect(saved).toEqual(['edit', 'snapshot']);
});

it.each([
  ['snapshot_create', () => createSnapshot('/a.NEF', { adjustments: edit })],
  ['snapshot_update', () => updateSnapshot('/a.NEF', 's')],
  ['snapshot_rename', () => renameSnapshot('/a.NEF', 's', 'New')],
  ['snapshot_delete', () => deleteSnapshot('/a.NEF', 's')],
  ['snapshot_to_virtual_copy', () => snapshotToVirtualCopy('/a.NEF', 's')],
])('%s during a rename goes to the photo, not to the one that gets its name', async (command, run) => {
  const end = startSwap('/a.NEF', '/b.NEF');
  const done = run();
  await tick();
  end();
  await done;
  expect(sent()).toEqual([[command, '/b.NEF']]);
  // The list of the photo as it is called now.
  expect(invoke).toHaveBeenLastCalledWith('snapshot_list', { path: '/b.NEF' });
});

it('a rename waits for a snapshot that is being made', async () => {
  let answer = (_: unknown) => {};
  mockCommand('snapshot_list', () => new Promise((resolve) => (answer = resolve)));
  const done = createSnapshot('/a.NEF');
  const { holdPhotoWrites } = await import('../utils/photoWriteQueue');
  const hold = holdPhotoWrites((path) => path === '/a.NEF', ['/a.NEF']);
  let isSettled = false;
  void hold.settled.then(() => (isSettled = true));
  await tick();
  expect(isSettled).toBe(false);
  mockCommand('snapshot_list', () => []);
  answer([]);
  await hold.settled;
  expect(sent()).toEqual([['snapshot_create', '/a.NEF']]);
  hold.release((path) => path);
  await done;
});

// #1329: the content that an update replaced came back with no undo.
describe('undo of an update', () => {
  type Content = { version: number; at: number; adjustments: unknown };
  let disk: { name: string; content: Content } | null;
  let clock: number;
  const labels = () => useLibraryHistory.getState().past.map(({ change }) => change.label);

  beforeEach(() => {
    forgetLibraryChanges();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    clock = 10;
    disk = { name: 'Soft', content: { version: 1, at: 1, adjustments: { exposure: 1 } } };
    useUIStore.setState({ activeView: 'library' });
    useEditorStore.setState({ selectedImage: { path: '/a.NEF' } as never });
    useSnapshotStore.setState({ path: '/a.NEF', snapshots: [{ id: 's', name: 'Soft', at: 1 } as never] });
    mockCommand('snapshot_list', () => (disk ? [{ id: 's', name: disk.name, at: disk.content.at }] : []));
    mockCommand('snapshot_update', () => {
      const before = disk!.content;
      disk!.content = { version: 1, at: ++clock, adjustments: { exposure: clock } };
      return { at: clock, before };
    });
    mockCommand('snapshot_rename', (args) => void (disk!.name = args!.name as string));
    mockCommand('snapshot_delete', () => void (disk = null));
    mockCommand('snapshot_put_back', (args) => {
      if (!disk) throw new Error('no such snapshot');
      if (disk.content.at !== args!.expectedAt) return null;
      const before = disk.content;
      disk.content = args!.content as Content;
      return before;
    });
  });

  it('brings back what it had, and Redo the new one; a new name stays', async () => {
    const first = disk!.content;
    await updateSnapshot('/a.NEF', 's');
    const second = disk!.content;
    await updateSnapshot('/a.NEF', 's');
    const third = disk!.content;
    await renameSnapshot('/a.NEF', 's', 'Warm');
    await undoLibraryChange();
    expect(disk).toEqual({ name: 'Warm', content: second });
    await undoLibraryChange();
    expect(disk).toEqual({ name: 'Warm', content: first });
    expect(useSnapshotStore.getState().snapshots[0].at).toBe(first.at);
    await redoLibraryChange();
    await redoLibraryChange();
    expect(disk).toEqual({ name: 'Warm', content: third });
  });

  it('leaves a snapshot alone that was updated since, and says so', async () => {
    const info = vi.spyOn(toast, 'info').mockReturnValue('');
    await updateSnapshot('/a.NEF', 's');
    const newer = { version: 1, at: 99, adjustments: {} };
    disk!.content = newer;
    await undoLibraryChange();
    expect(disk!.content).toBe(newer);
    expect(info).toHaveBeenCalledTimes(1);
  });

  it('a failed undo stays the next one', async () => {
    await updateSnapshot('/a.NEF', 's');
    const step = nextLibraryUndo();
    expect(step).not.toBeNull();
    mockCommand('snapshot_put_back', () => Promise.reject(new Error('offline')));
    await undoLibraryChange();
    expect(nextLibraryUndo()).toBe(step);
  });

  it('a deleted snapshot has no steps any more, also none to redo', async () => {
    await updateSnapshot('/a.NEF', 's');
    await updateSnapshot('/a.NEF', 's');
    expect(labels()).toHaveLength(2);
    await undoLibraryChange();
    await deleteSnapshot('/a.NEF', 's');
    expect(labels()).toEqual([]);
    expect(canRedoLibraryChange()).toBe(false);
  });

  // A virtual copy has the snapshots of its photo, with the same ids.
  it('a snapshot deleted on a virtual copy leaves the steps of the photo itself', async () => {
    await updateSnapshot('/a.NEF', 's');
    mockCommand('snapshot_delete', () => undefined);
    await deleteSnapshot('/a.NEF?vc=abc123', 's');
    expect(labels()).toHaveLength(1);
  });

  it('follows a rename: deleting the snapshot under the new name removes its steps', async () => {
    await updateSnapshot('/a.NEF', 's');
    startRename({ '/a.NEF': '/b.NEF' })();
    await deleteSnapshot('/b.NEF', 's');
    expect(labels()).toEqual([]);
  });

  it('an edit made right before the update comes before it', async () => {
    useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS);
    debouncedSetHistory(edit);
    mockCommand('snapshot_update', async () => {
      await new Promise((resume) => setTimeout(resume, 10));
      return { at: 2, before: disk!.content };
    });
    await updateSnapshot('/a.NEF', 's');
    const edited = historyTimeline(useEditorStore.getState()).newest;
    expect(edited).toBeGreaterThan(0);
    expect(useLibraryHistory.getState().past[0].at).toBeGreaterThanOrEqual(edited);
  });

  it('an update that waits for a save of the photo stands before a rename that begins then', async () => {
    let save = () => {};
    void queuePhotoWrite('/a.NEF', () => new Promise<void>((resolve) => (save = resolve)));
    const done = updateSnapshot('/a.NEF', 's');
    const rename = whileUndoWaits(async (at) => {
      const { settled, release } = holdPhotoWrites((path) => path === '/a.NEF', ['/a.NEF']);
      await settled;
      release((path) => (path === '/a.NEF' ? '/b.NEF' : path), ['/b.NEF']);
      recordLibraryChange({ label: 'rename', movesFiles: true, undo: async () => {}, redo: async () => {} }, at);
    });
    await new Promise((resume) => setTimeout(resume, 5));
    save();
    await Promise.all([done, rename]);
    expect(labels().indexOf('rename')).toBe(1);
  });

  it('an update asked while a rename runs stands after it, with the new name', async () => {
    let end = () => {};
    const rename = whileUndoWaits(async (at) => {
      const release = startRename({ '/a.NEF': '/b.NEF' });
      await new Promise<void>((resolve) => (end = resolve));
      release();
      recordLibraryChange({ label: 'rename', movesFiles: true, undo: async () => {}, redo: async () => {} }, at);
    });
    await new Promise((resume) => setTimeout(resume, 5));
    const done = updateSnapshot('/a.NEF', 's');
    await new Promise((resume) => setTimeout(resume, 5));
    end();
    await Promise.all([done, rename]);
    expect(labels().indexOf('rename')).toBe(0);
    expect(labels()).toHaveLength(2);
  });
});
