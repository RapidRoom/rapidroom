// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { copyFilesInto } from '../libraryOps';
import { nextLibraryUndo, undoLibraryChange, useLibraryHistory } from '../libraryUndo';

vi.mock('i18next', () => ({ default: { t: (key: string) => key, language: 'en' } }));
vi.mock('react-toastify', () => {
  const toast = Object.assign(vi.fn(), {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
    dismiss: vi.fn(),
    isActive: () => false,
  });
  return { toast };
});

const summary = (created: string[], failed = 0) => ({
  completed: created.length,
  renamed: 0,
  identicalSkipped: 0,
  failed,
  errors: [],
  created,
});

const deleted = () =>
  invoke.mock.calls.filter(([command]) => command === Invokes.DeleteFilesFromDisk).map(([, args]) => args?.paths);

beforeEach(() => {
  resetTauriMock();
  invoke.mockClear();
  useLibraryHistory.setState({ past: [], future: [] });
  mockCommand(Invokes.DeleteFilesFromDisk, () => ({
    trashed: 1,
    notTrashed: [],
    unfinishedRequests: [],
    trashError: null,
    network: false,
  }));
});

it('undo of a copy trashes only the photos the copy created', async () => {
  mockCommand(Invokes.CopyFiles, () => summary(['/b/DSC1-2.ARW']));
  await copyFilesInto(['/a/DSC1.ARW', '/a/DSC2.ARW'], '/b');
  await undoLibraryChange();
  expect(deleted()).toEqual([['/b/DSC1-2.ARW']]);
});

it('a copy that created nothing leaves nothing to undo', async () => {
  for (const failed of [0, 1]) {
    mockCommand(Invokes.CopyFiles, () => summary([], failed));
    await copyFilesInto(['/a/DSC1.ARW'], '/b');
    expect(nextLibraryUndo()).toBeNull();
  }
});
