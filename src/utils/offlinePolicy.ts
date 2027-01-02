import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useLibraryStore } from '../store/useLibraryStore';
import { Invokes } from '../types/invokes';

// Commands the UI refuses with a message while the current folder is shown from its offline
// snapshot. Handlers call guardOfflineCommand before invoking them. The backend refuses the
// file-writing ones on its own (src-tauri/src/library/offline.rs, BLOCKED_COMMANDS), so a
// call site missed here fails with the same reason instead of writing.
const OFFLINE_BLOCKED_COMMANDS = [
  Invokes.LoadImage,
  Invokes.LoadMetadata,
  Invokes.GetDefaultAdjustments,
  Invokes.GeneratePreviewForPath,
  Invokes.GenerateUncroppedPreview,
  Invokes.ExportImages,
  Invokes.ExportImageVersions,
  Invokes.CopyPictureToClipboard,
  Invokes.EstimateExportSizes,
  Invokes.LoadWatermarkPreview,
  Invokes.SaveMetadataAndUpdateThumbnail,
  Invokes.SaveMetadataAndEditHistory,
  Invokes.ApplyAdjustments,
  Invokes.ApplyAdjustmentsToPaths,
  Invokes.ApplyAutoAdjustmentsToPaths,
  Invokes.ApplyAutoStraightenToPaths,
  Invokes.HealDustInPaths,
  Invokes.ResetAdjustmentsForPaths,
  Invokes.SetRatingForPaths,
  Invokes.SetFlagForPaths,
  Invokes.SetColorLabelForPaths,
  Invokes.AddTagForPaths,
  Invokes.AddKeywordsForPaths,
  Invokes.RemoveKeywordsForPaths,
  Invokes.SetMetaForPaths,
  Invokes.SetLocationForPaths,
  Invokes.PlacePhotos,
  Invokes.RestorePlaces,
  Invokes.RestoreLocations,
  Invokes.SetCaptureTimeOverride,
  Invokes.MovePhotosToDateFolders,
  Invokes.UpdateExifFields,
  Invokes.WriteJpegMetadataForPaths,
  Invokes.ImportFiles,
  Invokes.CopyFiles,
  Invokes.CopyFolder,
  Invokes.MoveFiles,
  Invokes.MoveFolder,
  Invokes.RenameFiles,
  Invokes.UndoLastRename,
  Invokes.RenameFolder,
  Invokes.CreateFolder,
  Invokes.DeleteFolder,
  Invokes.DeleteFolderPermanently,
  Invokes.DuplicateFile,
  Invokes.CreateVirtualCopy,
  Invokes.HistoryClear,
  Invokes.SnapshotCreate,
  Invokes.SnapshotDelete,
  Invokes.SnapshotFromStep,
  Invokes.SnapshotRename,
  Invokes.SnapshotToVirtualCopy,
  Invokes.SnapshotUpdate,
  Invokes.EditInApp,
  Invokes.QueueAiJobs,
  Invokes.StartBackgroundIndexing,
  Invokes.SearchImagesByText,
  Invokes.FindSimilarImages,
  Invokes.StartMerge,
  Invokes.SaveMerge,
  Invokes.MergeHdrInBackground,
  Invokes.SaveCollage,
  Invokes.CullImages,
  Invokes.BatchDenoiseImages,
  Invokes.CreateDenoiseJob,
  Invokes.ApplyDenoising,
  Invokes.EditPhotoStack,
  Invokes.ApplyPhotoStacks,
  Invokes.ShowInFinder,
  'remove_tag_for_paths',
  'delete_files_from_disk',
  'delete_files_with_associated',
  'delete_files_permanently',
] as const;

const BLOCKED = new Set<string>(OFFLINE_BLOCKED_COMMANDS);

export const isOfflineBrowsing = () => useLibraryStore.getState().offlineFolder !== null;

const offlineCommandReason = (command: string, offline = isOfflineBrowsing()) =>
  offline && BLOCKED.has(command) ? i18n.t('library.offline.actionUnavailable') : null;

export const guardOfflineCommand = (command: string) => {
  const reason = offlineCommandReason(command);
  if (reason) toast.warning(reason);
  return reason === null;
};

export const offlineReason = () => i18n.t('library.offline.actionUnavailable');

const OFFLINE_BLOCKED_APP_ACTIONS = new Set([
  'open_develop',
  'open_image',
  'toggle_denoise_mark',
  'delete_selected',
  'delete_rejected',
  'toggle_fullscreen',
  'rate_0',
  'rate_1',
  'rate_2',
  'rate_3',
  'rate_4',
  'rate_5',
  'flag_pick',
  'flag_reject',
  'toggle_pick',
  'toggle_reject',
  'unflag',
  'color_label_none',
  'color_label_red',
  'color_label_yellow',
  'color_label_green',
  'color_label_blue',
  'color_label_purple',
  'save_preset_xmp',
  'export_instagram',
  'toggle_export',
  'copy_picture',
  'new_video_project',
  'merge_hdr_last_settings',
  'undo',
  'redo',
  'copy_adjustments',
  'paste_adjustments',
  'rotate_left',
  'rotate_right',
  'toggle_crop',
  'auto_straighten',
  'toggle_black_white',
  'reset_adjustments',
  'auto_adjustments',
]);

export const guardOfflineAppAction = (id: string) =>
  !isOfflineBrowsing() || !OFFLINE_BLOCKED_APP_ACTIONS.has(id) || guardOfflineCommand(Invokes.LoadImage);
