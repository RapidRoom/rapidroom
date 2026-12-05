import { beforeEach, describe, expect, it, vi } from 'vitest';
import { formatDateFolderMovePreview, requestDateFolderMove } from './dateFolderMoves';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';

const { invoke, refreshAlbumTree } = vi.hoisted(() => ({ invoke: vi.fn(), refreshAlbumTree: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('i18next', () => ({ default: { t: (key: string) => key } }));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn(), info: vi.fn(), success: vi.fn() } }));
vi.mock('./albums', () => ({ refreshAlbumTree }));

const preview = {
  moves: [
    {
      source: '/lib/2026-01-01/a.ARW',
      destination: '/lib/2026-01-02/a_1.ARW',
      captureDate: '2026-01-02',
      files: [
        { source: '/lib/2026-01-01/a.ARW.rrdata', destination: '/lib/2026-01-02/a_1.ARW.rrdata' },
        { source: '/lib/2026-01-01/a.xmp', destination: '/lib/2026-01-02/a_1.xmp' },
        { source: '/lib/2026-01-01/a.ARW', destination: '/lib/2026-01-02/a_1.ARW' },
      ],
    },
  ],
  foldersToCreate: ['/lib/2026-01-02'],
};

beforeEach(() => {
  invoke.mockReset();
  refreshAlbumTree.mockReset();
  useLibraryStore.setState({ rootPaths: ['/lib'] });
  useUIStore.setState({ confirmModalState: { isOpen: false } });
});

describe('date-folder move confirmation (#745)', () => {
  it('lists every photo, sidecar and new folder', () => {
    const text = formatDateFolderMovePreview(preview);
    for (const planned of preview.moves) {
      expect(text).toContain(`${planned.source} → ${planned.destination}`);
      for (const file of planned.files) expect(text).toContain(`${file.source} → ${file.destination}`);
    }
    expect(text).toContain('/lib/2026-01-02');
  });

  it('does not execute until the user confirms, then sends the exact preview', async () => {
    invoke.mockResolvedValueOnce(preview).mockResolvedValueOnce({
      moved: { '/lib/2026-01-01/a.ARW': '/lib/2026-01-02/a_1.ARW' },
    });
    const refreshImages = vi.fn().mockResolvedValue(undefined);
    const refreshFolders = vi.fn().mockResolvedValue(undefined);
    await requestDateFolderMove(['/lib/2026-01-01/a.ARW'], refreshImages, refreshFolders);
    expect(invoke).toHaveBeenCalledOnce();
    expect(invoke).toHaveBeenCalledWith(Invokes.PreviewDateFolderMoves, {
      paths: ['/lib/2026-01-01/a.ARW'],
      rootPath: '/lib',
    });
    const confirmation = useUIStore.getState().confirmModalState;
    expect(confirmation.isOpen).toBe(true);
    expect(confirmation.message).toContain('a.ARW.rrdata');
    await confirmation.onConfirm?.();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith(Invokes.MovePhotosToDateFolders, {
      preview,
      rootPath: '/lib',
      createFolders: true,
      confirmed: true,
    });
    expect(refreshAlbumTree).toHaveBeenCalledOnce();
    expect(refreshImages).toHaveBeenCalledOnce();
    expect(refreshFolders).toHaveBeenCalledOnce();
  });
});
