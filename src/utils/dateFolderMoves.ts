import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { refreshAlbumTree } from './albums';
import { useLibraryStore } from '../store/useLibraryStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';
import { coversPhotos } from './editorAutosave';
import { errorText } from './errors';
import { libraryMetadataWritesSaved } from './libraryMetadataWrites';
import { whileUndoWaits } from './libraryUndo';
import { moveByDate, photosOf, planAgain, recordDateMove, type DateMove } from './rapidroom/dateFolderSteps';
import { chosenSince, holdRatings } from './rapidroom/pendingValues';

type SkippedReason =
  | { reason: 'folderNotMappable' }
  | { reason: 'pairDatesDiffer' }
  | { reason: 'nameTaken'; destination: string }
  | { reason: 'noCaptureDate' }
  | { reason: 'folderClockShift' };

export interface DateFolderMovePreview {
  moves: Array<{
    photos: string[];
    destination: string;
    captureDate: string;
    files: string[];
  }>;
  skipped: Array<{ source: string } & SkippedReason>;
  foldersToCreate: string[];
}

const fileName = (path: string) => path.slice(Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')) + 1);

export function formatDateFolderMovePreview(preview: DateFolderMovePreview): string {
  const photoCount = preview.moves.reduce((count, planned) => count + planned.photos.length, 0);
  const lines = [i18n.t('dateMoves.summary', { count: photoCount })];
  for (const planned of preview.moves) {
    lines.push('', `${planned.captureDate} → ${planned.destination}`);
    for (const file of planned.files) lines.push(`  ${file}`);
  }
  if (preview.foldersToCreate.length > 0) {
    lines.push('', i18n.t('dateMoves.foldersToCreate'), ...preview.foldersToCreate.map((folder) => `  ${folder}`));
  }
  if (preview.skipped.length > 0) {
    lines.push('', i18n.t('dateMoves.notMoved'));
    for (const skipped of preview.skipped) {
      const why = i18n.t(`dateMoves.skip.${skipped.reason}`, {
        destination: 'destination' in skipped ? skipped.destination : '',
      });
      lines.push(`  ${fileName(skipped.source)}: ${why}`);
    }
  }
  return lines.join('\n');
}

export async function requestDateFolderMove(
  paths: string[],
  refreshImageList: () => Promise<void>,
  refreshAllFolderTrees: () => Promise<void>,
): Promise<void> {
  const { rootPaths: roots } = useLibraryStore.getState();
  const now = chosenSince();
  try {
    const preview = await invoke<DateFolderMovePreview>(Invokes.PreviewDateFolderMoves, { paths, roots });
    if (preview.moves.length === 0 && preview.skipped.length === 0) {
      toast.info(i18n.t('dateMoves.noMismatches'));
      return;
    }
    const total = preview.moves.reduce((count, planned) => count + planned.photos.length, 0);
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
        title: total === 0 ? i18n.t('dateMoves.title') : i18n.t('library.renameSteps.moveByDate', { count: total }),
        message: formatDateFolderMovePreview(preview),
        messageClassName: 'max-h-96 overflow-y-auto pr-3 text-xs font-mono custom-scrollbar whitespace-pre-wrap',
        // With nothing safe to move, the dialog only explains why; confirming closes it.
        confirmText: i18n.t(total === 0 ? 'dateMoves.close' : 'dateMoves.confirm'),
        onConfirm:
          total === 0
            ? () => {}
            : async () => {
                try {
                  await libraryMetadataWritesSaved();
                  let result: DateMove = { moved: {} };
                  await whileUndoWaits(async (at) => {
                    let plan = preview;
                    const planAndMove = async () => {
                      plan = await planAgain(preview, roots, now);
                      result = await moveByDate(plan, roots);
                    };
                    await holdRatings(planAndMove(), coversPhotos(now(photosOf(preview))));
                    if (Object.keys(result.moved).length > 0) recordDateMove(plan, roots, result, at);
                    await refreshAlbumTree();
                    await refreshAllFolderTrees();
                    await refreshImageList();
                  });
                  const moved = Object.keys(result.moved).length;
                  if (result.error && moved > 0) {
                    toast.warn(i18n.t('dateMoves.partial', { moved, total, error: result.error }));
                  } else if (result.error) {
                    toast.error(i18n.t('dateMoves.failed', { error: result.error }));
                  } else {
                    toast.success(i18n.t('dateMoves.moved', { count: moved }));
                  }
                } catch (error) {
                  toast.error(i18n.t('dateMoves.failed', { error: errorText(error) }));
                }
              },
      },
    });
  } catch (error) {
    toast.error(i18n.t('dateMoves.failed', { error: String(error) }));
  }
}
