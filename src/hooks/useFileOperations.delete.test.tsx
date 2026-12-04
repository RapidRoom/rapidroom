// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { resetAlbumSyncState } from '../utils/albums';
import type { DeleteOutcome } from '../utils/permanentDelete';
import { useFileOperations } from './useFileOperations';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

vi.mock('i18next', () => ({
  default: { t: (key: string) => key },
}));

vi.mock('react-toastify', () => ({
  toast: { error: vi.fn(), info: vi.fn(), success: vi.fn(), warning: vi.fn() },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement | undefined;

const trashRefused = (overrides: Partial<DeleteOutcome> = {}): DeleteOutcome => ({
  trashed: 0,
  notTrashed: ['/nas/IMG_1.ARW', '/nas/IMG_1.ARW.rrdata'],
  unfinishedRequests: ['/nas/IMG_1.ARW'],
  trashError: 'no trash on this share',
  network: true,
  ...overrides,
});

beforeEach(() => {
  resetTauriMock();
  resetAlbumSyncState();
  vi.mocked(toast.info).mockClear();
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 0 }));
  mockCommand('delete_files_permanently', () => undefined);
  useLibraryStore.setState({
    albumTree: [],
    imageList: [],
    libraryActivePath: '/nas/IMG_1.ARW',
    multiSelectedPaths: ['/nas/IMG_1.ARW'],
  });
  useUIStore.setState({ confirmModalState: { isOpen: false } });
});

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount());
    root = undefined;
  }
  container?.remove();
  container = undefined;
});

function mountFileOps() {
  let fileOps!: ReturnType<typeof useFileOperations>;
  function Harness() {
    fileOps = useFileOperations(
      vi.fn(async () => {}),
      vi.fn(async () => {}),
      vi.fn(),
      vi.fn(),
      [],
    );
    return null;
  }
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  act(() => root?.render(<Harness />));
  return () => fileOps;
}

const permanentCalls = () => vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === 'delete_files_permanently');

describe('delete falls back to a permanent delete only after a yes (#645)', () => {
  it('asks before deleting what the trash refused, and deletes only that after a yes', async () => {
    mockCommand('delete_files_from_disk', () => trashRefused({ trashed: 3 }));
    const getFileOps = mountFileOps();

    const deleting = act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));
    await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));

    const modal = useUIStore.getState().confirmModalState;
    expect(modal.message).toContain('permanentDelete.files.network');
    expect(modal.message).toContain('permanentDelete.partial');
    expect(permanentCalls()).toHaveLength(0);

    await act(async () => {
      modal.onConfirm?.();
      useUIStore.setState({ confirmModalState: { isOpen: false } });
    });
    await deleting;

    expect(permanentCalls()).toEqual([
      [
        'delete_files_permanently',
        { files: ['/nas/IMG_1.ARW', '/nas/IMG_1.ARW.rrdata'], requests: ['/nas/IMG_1.ARW'] },
      ],
    ]);
  });

  it('keeps the files when the dialog is dismissed', async () => {
    mockCommand('delete_files_from_disk', () => trashRefused());
    const getFileOps = mountFileOps();

    const deleting = act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));
    await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));
    await act(async () => useUIStore.setState({ confirmModalState: { isOpen: false } }));
    await deleting;

    expect(permanentCalls()).toHaveLength(0);
    expect(toast.info).toHaveBeenCalledWith('permanentDelete.kept');
    expect(useLibraryStore.getState().multiSelectedPaths).toEqual(['/nas/IMG_1.ARW']);
  });

  it('uses the local wording when the trash failed on a local disk', async () => {
    mockCommand('delete_files_from_disk', () => trashRefused({ network: false }));
    const getFileOps = mountFileOps();

    const deleting = act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));
    await vi.waitFor(() => expect(useUIStore.getState().confirmModalState.isOpen).toBe(true));
    expect(useUIStore.getState().confirmModalState.message).toContain('permanentDelete.files.local');
    await act(async () => useUIStore.setState({ confirmModalState: { isOpen: false } }));
    await deleting;
  });

  it('does not ask when the trash took everything', async () => {
    mockCommand('delete_files_from_disk', () => ({
      trashed: 2,
      notTrashed: [],
      unfinishedRequests: [],
      trashError: null,
      network: false,
    }));
    const getFileOps = mountFileOps();

    await act(async () => getFileOps().executeDelete(['/nas/IMG_1.ARW']));

    expect(useUIStore.getState().confirmModalState.isOpen).toBe(false);
    expect(permanentCalls()).toHaveLength(0);
  });
});

describe('the network check cannot hold up the delete dialog (#645)', () => {
  it('opens the dialog without the network note when the check hangs', async () => {
    vi.useFakeTimers();
    try {
      mockCommand('paths_on_network_share', () => new Promise(() => {}));
      const getFileOps = mountFileOps();

      await act(async () => {
        getFileOps().handleDeleteSelected();
        await vi.advanceTimersByTimeAsync(1000);
      });
      expect(useUIStore.getState().confirmModalState.isOpen).toBe(false);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(600);
      });
      const modal = useUIStore.getState().confirmModalState;
      expect(modal.isOpen).toBe(true);
      expect(modal.message).not.toContain('permanentDelete.networkNote');
    } finally {
      vi.useRealTimers();
    }
  });
});
