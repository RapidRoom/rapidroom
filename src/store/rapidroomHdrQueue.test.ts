// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import '../i18n';
import { mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { DEFAULT_MERGE_SETTINGS, type ImageFile } from '../types/library';
import { holdPhotoWrites } from '../utils/photoWriteQueue';
import { lastHdrSettings, rememberedHdrSettings } from '../utils/rapidroom/hdrSettings';
import {
  dropHdrMerges,
  mergeHdrWithLastSettings,
  queueHdrMerges,
  stopHdrMerges,
  useHdrQueue,
} from './rapidroomHdrQueue';
import { useLibraryStore } from './useLibraryStore';
import { JobKind, JobStatus, useProcessStore } from './useProcessStore';
import { useUIStore } from './useUIStore';

const mocks = vi.hoisted(() => ({
  open: vi.fn(async (): Promise<string | null> => '/out'),
  toast: { success: vi.fn(), warning: vi.fn(), error: vi.fn() },
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: mocks.open }));
vi.mock('@tauri-apps/api/path', () => ({
  dirname: async (path: string) => path.slice(0, path.lastIndexOf('/')),
}));
vi.mock('react-toastify', () => ({ toast: mocks.toast }));

const settings = DEFAULT_MERGE_SETTINGS.hdr;
const bracket = (name: string, isWritable = true) => ({
  paths: [1, 2, 3].map((number) => `/day/${name}-${number}.ARW`),
  isWritable,
});

interface Call {
  id: number;
  paths: string[];
  destinationDir: string | null;
  finish(unalignedCount?: number): void;
  fail(reason: string): void;
}
let calls: Call[];
const refresh = vi.fn(async () => {});
const job = () => Object.values(useProcessStore.getState().jobs).find(({ kind }) => kind === JobKind.HdrMerge)!;
const running = (count: number) => vi.waitFor(() => expect(calls).toHaveLength(count));
const ended = () => vi.waitFor(() => expect(job().finishedAt).not.toBeNull());

beforeEach(() => {
  calls = [];
  vi.clearAllMocks();
  localStorage.clear();
  useProcessStore.setState({ jobs: {} });
  useLibraryStore.setState({ offlineFolder: null, stackMergedResults: false, imageList: [] });
  useUIStore.setState({ libraryRefreshHandler: refresh });
  mockCommand(
    Invokes.MergeHdrInBackground,
    (args) =>
      new Promise((resolve, reject) => {
        const { id, paths, destinationDir } = args as unknown as Call;
        calls.push({
          id,
          paths,
          destinationDir,
          finish: (unalignedCount = 0) => resolve({ path: paths[0].replace('.ARW', '_Hdr.dng'), unalignedCount }),
          fail: reject,
        });
      }),
  );
  // Like the backend: everything up to this number ends.
  mockCommand(Invokes.StopBackgroundMerge, (args) =>
    calls.filter(({ id }) => id <= (args as { id: number }).id).forEach(({ fail }) => fail('The merge was cancelled.')),
  );
});

it('merges one bracket after the other and takes more meanwhile', async () => {
  await queueHdrMerges([bracket('a'), bracket('b')], settings);
  await running(1);
  expect(job()).toMatchObject({ detail: 'a-1.ARW', progress: { current: 0, total: 2 }, status: JobStatus.Running });
  await queueHdrMerges([bracket('c')], settings);
  expect(job().progress).toEqual({ current: 0, total: 3 });
  calls[0].finish();
  await running(2);
  expect(calls[1].paths).toEqual(bracket('b').paths);
  calls[1].finish();
  await running(3);
  calls[2].finish();
  await ended();
  expect(job()).toMatchObject({ status: JobStatus.Success, progress: { current: 3, total: 3 } });
  expect(refresh).toHaveBeenCalledTimes(3);
  expect(mocks.toast.success).toHaveBeenCalledWith('HDR photos merged: 3');
});

it('goes on after a failure and names it at the end', async () => {
  await queueHdrMerges([bracket('a'), bracket('b')], settings);
  await running(1);
  calls[0].fail('MERGE_DESTINATION_UNWRITABLE: No such file');
  await running(2);
  calls[1].finish(1);
  await ended();
  expect(job()).toMatchObject({
    status: JobStatus.Error,
    error: "HDR photos merged: 1\n1 image couldn't be aligned\nNot merged:\na-1.ARW: No such file",
  });
  expect(mocks.toast.error).toHaveBeenCalledWith(job().error, expect.objectContaining({ autoClose: false }));
});

it('does not start the others on a full disk', async () => {
  await queueHdrMerges([bracket('a'), bracket('b'), bracket('c')], settings);
  await running(1);
  calls[0].fail('Failed to save: No space left on device (os error 28)');
  await ended();
  expect(calls).toHaveLength(1);
  expect(job().error).toContain('Brackets left unmerged: 2');
});

it('skips the running one and a waiting one', async () => {
  await queueHdrMerges([bracket('a'), bracket('b'), bracket('c')], settings);
  await running(1);
  const [a, b] = useHdrQueue.getState().merges;
  stopHdrMerges(b.key);
  stopHdrMerges(a.key);
  await running(2);
  expect(calls[1].paths).toEqual(bracket('c').paths);
  calls[1].finish();
  await ended();
  expect(job().status).toBe(JobStatus.Success);
  expect(mocks.toast.error).not.toHaveBeenCalled();
});

it('stops all, also when the app closes', async () => {
  await queueHdrMerges([bracket('a'), bracket('b')], settings);
  await running(1);
  await dropHdrMerges();
  await ended();
  expect(calls).toHaveLength(1);
  expect(job().status).toBe(JobStatus.Cancelled);
  expect(mocks.toast.success).not.toHaveBeenCalled();
});

it('lets a rename through and starts again with the new names', async () => {
  await queueHdrMerges([bracket('a')], settings);
  await running(1);
  const hold = holdPhotoWrites((path) => path.startsWith('/day/a'));
  await hold.settled;
  hold.release((path) => path.replace('/day/a', '/day/z'));
  await running(2);
  expect(calls[1].paths).toEqual(bracket('z').paths);
  calls[1].finish();
  await ended();
  expect(job().status).toBe(JobStatus.Success);
});

it('does not merge the rest of a bracket when one of its photos was deleted', async () => {
  await queueHdrMerges([bracket('a')], settings);
  await running(1);
  const hold = holdPhotoWrites((path) => path === '/day/a-2.ARW');
  await hold.settled;
  hold.release(() => null);
  await ended();
  expect(calls).toHaveLength(1);
  expect(job().error).toContain('A photo of this bracket was deleted.');
});

it('waits with the next one while the merge window is open', async () => {
  const { mergeModalState } = useUIStore.getState();
  useUIStore.setState({ mergeModalState: { ...mergeModalState, isOpen: true } });
  await queueHdrMerges([bracket('a')], settings);
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(calls).toHaveLength(0);
  useUIStore.setState({ mergeModalState: { ...mergeModalState, isOpen: false } });
  await running(1);
  calls[0].finish();
  await ended();
});

it('asks once where to save what lies in a folder without write access', async () => {
  await queueHdrMerges([bracket('a'), bracket('b', false), bracket('c', false)], settings);
  for (const count of [1, 2, 3]) {
    await running(count);
    calls[count - 1].finish();
  }
  await ended();
  expect(mocks.open).toHaveBeenCalledTimes(1);
  expect(calls.map(({ destinationDir }) => destinationDir)).toEqual([null, '/out', '/out']);
  mocks.open.mockResolvedValueOnce(null);
  expect(await queueHdrMerges([bracket('d', false)], settings)).toBe(false);
  expect(calls).toHaveLength(3);
});

it('merges with the last settings, and leaves the crop of the window as it is', async () => {
  mockCommand(Invokes.ReadBracketFacts, () => [{ merged: null, isWritable: true }]);
  await queueHdrMerges([bracket('a')], { autoCrop: false, deghost: 'high' });
  await running(1);
  calls[0].finish();
  await ended();
  expect(lastHdrSettings()).toEqual({ autoCrop: false, deghost: 'high' });
  expect(rememberedHdrSettings()).toEqual({ autoCrop: true, deghost: 'high' });
  await mergeHdrWithLastSettings(bracket('b').paths);
  await running(2);
  expect(useHdrQueue.getState().merges[0].settings).toEqual({ autoCrop: false, deghost: 'high' });
  calls[1].finish();
  await vi.waitFor(() => expect(useHdrQueue.getState().merges).toHaveLength(0));
  // One photo, or more than the engine takes.
  await mergeHdrWithLastSettings(['/day/a-1.ARW']);
  await mergeHdrWithLastSettings(Array.from({ length: 10 }, (_, index) => `/day/${index}.ARW`));
  expect(calls).toHaveLength(2);
});

it('lists only the first failures when a drive is gone', async () => {
  await queueHdrMerges(
    Array.from({ length: 10 }, (_, index) => bracket(`s${index}`)),
    settings,
  );
  for (let count = 1; count <= 10; count++) {
    await running(count);
    calls[count - 1].fail('Could not write to the merge destination');
  }
  await ended();
  expect(job().error!.split('\n')).toHaveLength(10);
  expect(job().error).toMatch(/s7-1\.ARW: .*\n\(\+2 more\)$/);
});

it('shows the job as running again when a bracket comes after "stop all"', async () => {
  mockCommand(Invokes.StopBackgroundMerge, () => {});
  await queueHdrMerges([bracket('a')], settings);
  await running(1);
  useProcessStore.getState().updateJob(job().id, { status: JobStatus.Cancelling });
  stopHdrMerges();
  expect(job().status).toBe(JobStatus.Cancelling);
  await queueHdrMerges([bracket('b')], settings);
  expect(job().status).toBe(JobStatus.Running);
  calls[0].fail('The merge was cancelled.');
  await running(2);
  calls[1].finish();
  await ended();
});

it('calls it cancelled when it was stopped before the first merge', async () => {
  const { mergeModalState } = useUIStore.getState();
  useUIStore.setState({ mergeModalState: { ...mergeModalState, isOpen: true } });
  await queueHdrMerges([bracket('a')], settings);
  stopHdrMerges();
  useUIStore.setState({ mergeModalState: { ...mergeModalState, isOpen: false } });
  await ended();
  expect(calls).toHaveLength(0);
  expect(job().status).toBe(JobStatus.Cancelled);
});

it('does not merge a selection with a video', async () => {
  mockCommand(Invokes.ReadBracketFacts, () => [{ merged: null, isWritable: true }]);
  const clip = { path: '/day/clip.mp4', is_video: true } as ImageFile;
  useLibraryStore.setState({ imageList: [clip] });
  await mergeHdrWithLastSettings(['/day/a-1.ARW', clip.path]);
  expect(useHdrQueue.getState().merges).toHaveLength(0);
});
