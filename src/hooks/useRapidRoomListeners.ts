import type { EjectReport } from '../utils/rapidroom/ejectReport';
import { useEffect } from 'react';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useSearchIndexJob } from './useSearchIndexJob';
import { useSavedHistorySync } from './useRapidRoomHistory';
import { showHistoryWarning } from '../utils/savedHistory';
import { showRenameNotices } from '../utils/rapidroom/renameNotices';
import { showDamagedFiles } from '../utils/rapidroom/damagedFiles';
import { refreshAlbumTree } from '../utils/albums';
import { listen as tauriListen, type Event, type UnlistenFn } from '@tauri-apps/api/event';
import type { Progress, StackMember, ImageFlag } from '../types/library';
import type { ExportClampedPhoto } from '../utils/rapidroom/exportGpuLimit';
import type { FailedVersion } from '../utils/rapidroom/exportVersions';
import type { UnsavedPhoto } from '../utils/rapidroom/unsavedPhotos';
import type { TransferSummary } from '../utils/fileTransfers';
import type { ExternalEditSession, OpenedFiles } from '../store/useProcessStore';
import {
  isActiveDenoiseEvent,
  useUIStore,
  type DenoiseCompleteEvent,
  type DenoiseErrorEvent,
  type DenoiseProgressEvent,
} from '../store/useUIStore';

export interface TauriEventPayloads {
  'albums-changed': null;
  'batch-export-progress': Progress & { path?: string };
  'denoise-complete': DenoiseCompleteEvent;
  'denoise-error': DenoiseErrorEvent;
  'denoise-progress': DenoiseProgressEvent;
  'develop-defaults-changed': null;
  'external-edit-session': ExternalEditSession;
  'export-cancelled': null;
  'export-cancelling': null;
  'export-complete': {
    exported?: number;
    skipped?: number;
    instagramOutputFolder?: string | null;
    clampedExports?: ExportClampedPhoto[];
    missingProfiles?: string[];
  } | null;
  'display-changed': null;
  'edit-history-warning': { path: string; warning: string };
  'merge-progress': string;
  /** `failed` are the photos that were not exported, of `total`; `failedVersions` are files. */
  'export-error':
    string | { failed: UnsavedPhoto[]; total: number } | { failedVersions: FailedVersion[]; total: number };
  'keyword-list-unreadable': string;
  'keyword-photos-skipped': { photos: number; name: string };
  'keyword-undo-skipped': { photos: number; name: string };
  'image-metadata-loaded': {
    flag: ImageFlag | null;
    is_edited: boolean;
    path: string;
    rating: number;
    tags: string[] | null;
    label?: string | null;
    keywords?: string[][];
    from_ai?: string[][];
    stack?: StackMember | null;
    needs_ai: boolean;
    capture_time_override: string | null;
  };
  'import-bytes': { current: number; total: number };
  'import-check-progress': { checkId: number; current: number; total: number };
  'import-complete': TransferSummary;
  'import-copied': Pick<TransferSummary, 'stopped'>;
  'import-eject': EjectReport;
  'import-error': string;
  'import-progress': { current: number; path: string; total: number; secondCopy?: boolean };
  'import-start': { total: number };
  'indexing-finished': null;
  'indexing-cancelled': null;
  'indexing-error': string;
  'open-with-files': OpenedFiles;
  'own-files-damaged': null;
  'panorama-complete': { base64: string };
  'panorama-error': string;
  'panorama-progress': string;
  'preview-update-uncropped': string;
  'rename-unfinished': null;
  'thumbnail-generation-error': { path: string; reason: string };
  'thumbnail-generated': {
    data?: string;
    is_edited?: boolean;
    path: string;
    previewPath?: string;
    rating?: number;
    thumbnailPath?: string;
  };
  'thumbnail-generation-complete': boolean;
  'thumbnail-progress': Progress;
  'viewer-closed': null;
  'wgpu-frame-ready': { path: string; loadGeneration: number };
}

export function listen<T extends keyof TauriEventPayloads>(
  eventName: T,
  handler: (event: Event<TauriEventPayloads[T]>) => void,
): Promise<UnlistenFn>;
export function listen<P>(eventName: string, handler: (event: Event<P>) => void): Promise<UnlistenFn>;
export function listen<P>(eventName: string, handler: (event: Event<P>) => void): Promise<UnlistenFn> {
  return tauriListen<P>(eventName, handler);
}

export function useRapidRoomListeners() {
  useSavedHistorySync();
  useSearchIndexJob();
  useEffect(() => {
    let isEffectActive = true;
    let keywordListReported = false;
    let indexingErrorReported = false;
    let thumbnailErrorReported = false;

    const listeners = [
      listen('albums-changed', () => {
        if (isEffectActive) void refreshAlbumTree();
      }),
      listen('export-complete', (event) => {
        const names = event.payload?.missingProfiles;
        if (isEffectActive && names?.length)
          toast.warning(i18n.t('adjustments.basic.profile.missingInExport', { names: names.join(', ') }), {
            autoClose: false,
          });
      }),
      listen('edit-history-warning', (event) => {
        if (isEffectActive) showHistoryWarning(event.payload.path, event.payload.warning);
      }),
      listen('keyword-list-unreadable', (event) => {
        // Sent with every reload of the keyword panel.
        if (!isEffectActive || keywordListReported) return;
        keywordListReported = true;
        toast.error(i18n.t('library.keywordListUnreadable', { file: event.payload }), { autoClose: false });
      }),
      listen('keyword-photos-skipped', (event) => {
        const { photos, name } = event.payload;
        if (isEffectActive)
          toast.warning(i18n.t('library.keywordPhotosSkipped', { photos, name }), { autoClose: false });
      }),
      listen('keyword-undo-skipped', (event) => {
        const { photos, name } = event.payload;
        if (isEffectActive) toast.warning(i18n.t('library.keywordUndoSkipped', { photos, name }), { autoClose: false });
      }),
      listen('rename-unfinished', () => void showRenameNotices()),
      listen('own-files-damaged', () => void showDamagedFiles()),
      listen('indexing-error', (event) => {
        if (!isEffectActive || indexingErrorReported) return;
        indexingErrorReported = true;
        toast.error(i18n.t('library.aiTaggingFolderUnreadable', { error: event.payload }), { autoClose: false });
      }),
      // Sent for every photo whose thumbnail can't be stored.
      listen('thumbnail-generation-error', (event) => {
        if (!isEffectActive || thumbnailErrorReported) return;
        thumbnailErrorReported = true;
        toast.error(i18n.t('library.thumbnailCacheFailed', { error: event.payload.reason }), { autoClose: false });
      }),
      listen('denoise-progress', (event) => {
        if (isEffectActive && isActiveDenoiseEvent(event.payload))
          useUIStore.getState().setUI((state) => ({
            denoiseModalState: { ...state.denoiseModalState, progressMessage: event.payload.message },
          }));
      }),
      listen('denoise-complete', (event) => {
        if (
          isEffectActive &&
          useUIStore.getState().denoiseModalState.targetPaths.length === 1 &&
          isActiveDenoiseEvent(event.payload)
        ) {
          useUIStore.getState().setUI((state) => ({
            denoiseModalState: {
              ...state.denoiseModalState,
              isProcessing: false,
              previewBase64: event.payload.denoised,
              originalBase64: event.payload.original ?? null,
              progressMessage: null,
            },
          }));
        }
      }),
      listen('denoise-error', (event) => {
        if (isEffectActive && isActiveDenoiseEvent(event.payload)) {
          useUIStore.getState().setUI((state) => ({
            denoiseModalState: {
              ...state.denoiseModalState,
              isProcessing: state.denoiseModalState.targetPaths.length > 1,
              error: String(event.payload.message),
              progressMessage: null,
            },
          }));
        }
      }),
    ];
    // The app looks at interrupted renames before this window listens.
    void showRenameNotices();
    void showDamagedFiles();

    return () => {
      isEffectActive = false;
      listeners.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, []);
}
