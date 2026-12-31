import { beforeEach, describe, expect, it, vi } from 'vitest';
import { formatDateFolderMovePreview, requestDateFolderMove, type DateFolderMovePreview } from './dateFolderMoves';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';

const { invoke, refreshAlbumTree } = vi.hoisted(() => ({ invoke: vi.fn(), refreshAlbumTree: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('i18next', () => ({ default: { t: (key: string) => key } }));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn(), info: vi.fn(), success: vi.fn() } }));
vi.mock('./albums', () => ({ refreshAlbumTree }));

const preview: DateFolderMovePreview = {
  moves: [
    {
      photos: ['/lib/2024/2024-12-31/a.ARW', '/lib/2024/2024-12-31/a.JPG'],
      destination: '/lib/2025/2025-01-01',
      captureDate: '2025-01-01',
      files: [
        '/lib/2024/2024-12-31/a.ARW',
        '/lib/2024/2024-12-31/a.ARW.rrdata',
        '/lib/2024/2024-12-31/a.xmp',
        '/lib/2024/2024-12-31/a.JPG',
      ],
    },
  ],
  skipped: [{ source: '/lib/2024-06-01 Trips/b.ARW', reason: 'nameTaken', destination: '/lib/2024-06-02 Trips/b.ARW' }],
  foldersToCreate: ['/lib/2025', '/lib/2025/2025-01-01'],
};

beforeEach(() => {
  invoke.mockReset().mockResolvedValue({});
  refreshAlbumTree.mockReset();
  useLibraryStore.setState({ rootPaths: ['/lib', '/other'] });
  useUIStore.setState({ confirmModalState: { isOpen: false } });
});

describe('date-folder move confirmation (#745)', () => {
  it('lists every file, every new folder and every photo it will not move', () => {
    const text = formatDateFolderMovePreview(preview);
    for (const file of preview.moves[0].files) expect(text).toContain(file);
    expect(text).toContain('2025-01-01 → /lib/2025/2025-01-01');
    for (const folder of preview.foldersToCreate) expect(text).toContain(folder);
    expect(text).toContain('dateMoves.notMoved');
    expect(text).toContain('b.ARW: dateMoves.skip.nameTaken');
  });

  it('does not execute until the user confirms, then sends the exact preview and all roots', async () => {
    invoke.mockResolvedValueOnce(preview).mockResolvedValueOnce({
      moved: { '/lib/2024/2024-12-31/a.ARW': '/lib/2025/2025-01-01/a.ARW' },
    });
    const refreshImages = vi.fn().mockResolvedValue(undefined);
    const refreshFolders = vi.fn().mockResolvedValue(undefined);
    await requestDateFolderMove(['/lib/2024/2024-12-31/a.ARW'], refreshImages, refreshFolders);
    expect(invoke).toHaveBeenCalledOnce();
    expect(invoke).toHaveBeenCalledWith(Invokes.PreviewDateFolderMoves, {
      paths: ['/lib/2024/2024-12-31/a.ARW'],
      roots: ['/lib', '/other'],
    });
    const confirmation = useUIStore.getState().confirmModalState;
    expect(confirmation.isOpen).toBe(true);
    expect(confirmation.title).toContain('library.renameSteps.moveByDate');
    expect(confirmation.message).toContain('a.ARW.rrdata');
    await confirmation.onConfirm?.();
    expect(
      vi.mocked(invoke).mock.calls.filter(([command]) => command === Invokes.MovePhotosToDateFolders),
    ).toHaveLength(1);
    expect(invoke).toHaveBeenNthCalledWith(2, Invokes.MovePhotosToDateFolders, {
      preview,
      roots: ['/lib', '/other'],
      confirmed: true,
    });
    expect(refreshAlbumTree).toHaveBeenCalledOnce();
    expect(refreshImages).toHaveBeenCalledOnce();
    expect(refreshFolders).toHaveBeenCalledOnce();
  });

  it('only explains when nothing can be moved safely', async () => {
    invoke.mockResolvedValueOnce({ ...preview, moves: [], foldersToCreate: [] });
    await requestDateFolderMove(['/lib/2024-06-01 Trips/b.ARW'], vi.fn(), vi.fn());
    const confirmation = useUIStore.getState().confirmModalState;
    expect(confirmation.title).toBe('dateMoves.title');
    expect(confirmation.confirmText).toBe('dateMoves.close');
    await confirmation.onConfirm?.();
    expect(invoke).toHaveBeenCalledOnce();
  });
});
