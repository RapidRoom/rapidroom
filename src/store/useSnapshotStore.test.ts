import { beforeEach, expect, it } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { startSwap } from '../test/renames';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { debouncedSave } from '../utils/editorAutosave';
import {
  createSnapshot,
  deleteSnapshot,
  renameSnapshot,
  snapshotToVirtualCopy,
  updateSnapshot,
} from './useSnapshotStore';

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
