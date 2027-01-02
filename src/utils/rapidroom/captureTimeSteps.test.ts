// @vitest-environment jsdom
// #1329: the date of a photo and the time shift of a folder can be taken back.
import { beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { noteGonePhotos, noteNewPhotos } from '../filterExitUndo';
import {
  forgetLibraryChanges,
  nextLibraryUndo,
  recordLibraryChange,
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
} from '../libraryUndo';
import { setFolderShift, setPhotoDate } from './captureTimeSteps';

vi.mock('i18next', () => ({
  default: {
    t: (key: string, values: Record<string, unknown> = {}) => [key, ...Object.values(values)].join(' '),
    language: 'en',
  },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: () => false, error: vi.fn(), info: vi.fn(), warning: vi.fn() }),
}));

type Time = { path: string; from: string | null; to: string | null };
const RAW = '/p/a.ARW';
const JPG = '/p/a.JPG';
const [OLD, NEW, NEWER] = ['2026-01-01T10:00:00', '2026-02-02T10:00:00', '2026-03-03T10:00:00'];
let disk: Record<string, string | null>;
let unreadable: string[];
let gate: Promise<void>;
const earlier = vi.fn(async () => {});
const shown = () => useLibraryStore.getState().imageList.map((image) => image.capture_time_override);
const shifts = () => useSettingsStore.getState().appSettings?.folderCaptureTimeShiftMinutes;

beforeEach(() => {
  resetTauriMock();
  forgetLibraryChanges();
  vi.clearAllMocks();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  // The halves of a pair can have different dates, for example from before they were a pair.
  disk = { [RAW]: OLD, [JPG]: null };
  unreadable = [];
  gate = Promise.resolve();
  noteNewPhotos([RAW, JPG]);
  mockCommand(Invokes.SetCaptureTimeOverride, async (args) => {
    await gate;
    const before = [disk[RAW], disk[JPG]];
    const value = args!.captureTimeOverride as string | null;
    disk = { [RAW]: value, [JPG]: value };
    return { value, paths: [RAW, JPG], before };
  });
  mockCommand(Invokes.RestoreCaptureTimes, (args) => {
    const answer = { restored: [] as string[], changed: [] as string[], gone: [], unsaved: [] as unknown[] };
    for (const { path, from, to } of args!.times as Time[]) {
      if (unreadable.includes(path)) answer.unsaved.push({ path, reason: 'Permission denied' });
      else if (disk[path] !== from && disk[path] !== to) answer.changed.push(path);
      else {
        disk[path] = to;
        answer.restored.push(path);
      }
    }
    return answer;
  });
  mockCommand(Invokes.SaveSettings, () => undefined);
  useUIStore.setState({ activeView: 'library' });
  useLibraryStore.setState({
    imageList: [RAW, `${RAW}?vc=1`, JPG].map(
      (path) => ({ path, capture_time_override: disk[path.split('?')[0]] }) as unknown as ImageFile,
    ),
    multiSelectedPaths: [],
  });
  useSettingsStore.setState({
    appSettings: {
      language: 'en',
      folderCaptureTimeShiftMinutes: { '/other': 30, '/trip': 60 },
    } as unknown as AppSettings,
  });
  recordLibraryChange({ label: 'earlier', undo: earlier, redo: async () => {} }, Date.now() - 1000);
});

it.each([NEW, null])(
  'undo of the date %s gives each half of a pair its own date back, with the copies',
  async (date) => {
    await setPhotoDate(RAW, date);
    expect(shown()).toEqual([date, date, date]);
    await undoLibraryChange();
    expect(disk).toEqual({ [RAW]: OLD, [JPG]: null });
    expect(shown()).toEqual([OLD, OLD, null]);
    await redoLibraryChange();
    expect(disk).toEqual({ [RAW]: date, [JPG]: date });
    expect(shown()).toEqual([date, date, date]);
    expect(earlier).not.toHaveBeenCalled();
  },
);

it('a date that changed since stays and is named; one that fails is named and can be tried again', async () => {
  await setPhotoDate(RAW, NEW);
  disk[JPG] = NEWER;
  unreadable = [RAW];
  const step = nextLibraryUndo();
  await undoLibraryChange();
  expect(disk).toEqual({ [RAW]: NEW, [JPG]: NEWER });
  expect(vi.mocked(toast.info).mock.calls[0][0]).toBe('library.navigator.undo.newerStays a.JPG');
  expect(vi.mocked(toast.error).mock.calls[0][0]).toContain('a.ARW: Permission denied');
  expect(nextLibraryUndo()).toBe(step);

  unreadable = [];
  await undoLibraryChange();
  expect(disk).toEqual({ [RAW]: OLD, [JPG]: NEWER });
  expect(shown()).toEqual([OLD, OLD, NEW]);
});

it('the same date again is no step; a deleted photo passes on to the step before', async () => {
  await setPhotoDate(RAW, NEW);
  await setPhotoDate(RAW, NEW);
  expect(useLibraryHistory.getState().past).toHaveLength(2);
  noteGonePhotos([RAW, JPG]);
  useLibraryStore.setState({ imageList: [] });
  await undoLibraryChange();
  expect(earlier).toHaveBeenCalledTimes(1);
  expect(invoke).not.toHaveBeenCalledWith(Invokes.RestoreCaptureTimes, { times: [expect.anything()] });
});

it('Ctrl+Z while the date is still being saved takes the date back, not the step before', async () => {
  let open = () => {};
  gate = new Promise((resolve) => (open = resolve));
  const done = setPhotoDate(RAW, NEW);
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith(Invokes.SetCaptureTimeOverride, expect.anything()));
  const undone = undoLibraryChange();
  open();
  await Promise.all([done, undone]);
  expect(disk).toEqual({ [RAW]: OLD, [JPG]: null });
  expect(earlier).not.toHaveBeenCalled();
});

it('undo of a folder shift changes only that folder, and not the other settings', async () => {
  await setFolderShift('/trip', 1140);
  await setFolderShift('/trip', 0);
  expect(shifts()).toEqual({ '/other': 30 });
  const { appSettings } = useSettingsStore.getState();
  useSettingsStore.setState({
    appSettings: { ...appSettings!, language: 'ja', folderCaptureTimeShiftMinutes: { '/other': 45 } },
  });
  await undoLibraryChange();
  expect(shifts()).toEqual({ '/other': 45, '/trip': 1140 });
  await undoLibraryChange();
  expect(shifts()).toEqual({ '/other': 45, '/trip': 60 });
  await redoLibraryChange();
  expect(shifts()).toEqual({ '/other': 45, '/trip': 1140 });
  expect(useSettingsStore.getState().appSettings?.language).toBe('ja');
  expect(earlier).not.toHaveBeenCalled();
});

it('a folder shift that changed since stays and is named', async () => {
  await setFolderShift('/trip', 1140);
  useSettingsStore.setState({
    appSettings: { folderCaptureTimeShiftMinutes: { '/trip': 90 } } as unknown as AppSettings,
  });
  await undoLibraryChange();
  expect(shifts()).toEqual({ '/trip': 90 });
  expect(vi.mocked(toast.info).mock.calls[0][0]).toBe('library.navigator.undo.newerStays trip');
});
