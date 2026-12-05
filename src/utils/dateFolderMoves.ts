import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { refreshAlbumTree } from './albums';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';

export interface DateFolderMovePreview {
  moves: Array<{
    source: string;
    destination: string;
    captureDate: string;
    files: Array<{ source: string; destination: string }>;
  }>;
  foldersToCreate: string[];
}

interface MoveOutcome {
  moved: Record<string, string>;
  error?: string | null;
}

const normalized = (path: string) => path.replace(/\\/g, '/').replace(/\/$/, '');

export function libraryRootForPath(path: string, roots: string[]): string | null {
  const physical = normalized(path.split('?vc=')[0]);
  return (
    roots
      .filter((root) => {
        const candidate = normalized(root);
        return physical === candidate || physical.startsWith(`${candidate}/`);
      })
      .sort((a, b) => b.length - a.length)[0] ?? null
  );
}

export function formatDateFolderMovePreview(preview: DateFolderMovePreview): string {
  const lines = [i18n.t('dateMoves.summary', { count: preview.moves.length })];
  for (const planned of preview.moves) {
    lines.push('', `${planned.source} → ${planned.destination}`);
    for (const file of planned.files) lines.push(`  ${file.source} → ${file.destination}`);
  }
  if (preview.foldersToCreate.length > 0) {
    lines.push('', i18n.t('dateMoves.foldersToCreate'), ...preview.foldersToCreate.map((folder) => `  ${folder}`));
  }
  return lines.join('\n');
}

export async function requestDateFolderMove(
  paths: string[],
  refreshImageList: () => Promise<void>,
  refreshAllFolderTrees: () => Promise<void>,
): Promise<void> {
  const { rootPaths } = useLibraryStore.getState();
  const rootPath = paths.length > 0 ? libraryRootForPath(paths[0], rootPaths) : null;
  if (!rootPath) {
    toast.info(i18n.t('dateMoves.noMismatches'));
    return;
  }
  try {
    const preview = await invoke<DateFolderMovePreview>(Invokes.PreviewDateFolderMoves, { paths, rootPath });
    if (preview.moves.length === 0) {
      toast.info(i18n.t('dateMoves.noMismatches'));
      return;
    }
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
        title: i18n.t('dateMoves.title'),
        message: formatDateFolderMovePreview(preview),
        messageClassName: 'max-h-96 overflow-y-auto text-xs font-mono custom-scrollbar',
        confirmText: i18n.t('dateMoves.confirm'),
        onConfirm: async () => {
          try {
            const result = await invoke<MoveOutcome>(Invokes.MovePhotosToDateFolders, {
              preview,
              rootPath,
              createFolders: true,
              confirmed: true,
            });
            await refreshAlbumTree();
            await refreshAllFolderTrees();
            await refreshImageList();
            if (result.error) throw result.error;
            toast.success(i18n.t('dateMoves.moved', { count: Object.keys(result.moved).length }));
          } catch (error) {
            toast.error(i18n.t('dateMoves.failed', { error: String(error) }));
          }
        },
      },
    });
  } catch (error) {
    toast.error(i18n.t('dateMoves.failed', { error: String(error) }));
  }
}
