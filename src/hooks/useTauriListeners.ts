import type { ImageFile, Progress } from '../types/library';
import { showEjectReport } from '../utils/rapidroom/ejectReport';
import { useEffect, useRef } from 'react';
import { listen, useRapidRoomListeners } from './useRapidRoomListeners';
import { beginAiCompletion, recordAiCompletion } from '../utils/savedHistory';
import { showInstagramExportComplete } from '../utils/instagramExportToast';
import { showStoppedImport, showTransferSummary } from '../utils/fileTransfers';

import type { HistogramData } from '../types/editor';
import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { Status } from '../types/export';
import { Invokes } from '../types/invokes';
import { ImageFlag } from '../types/library';
import type { SubMask } from '../types/masks';
import { LibraryViewMode } from '../types/settings';
import { ImageDefaults, WaveformData } from '../types/editor';
import { Adjustments, MaskContainer } from '../utils/adjustments';
import { AiJobsStatus, JobKind, JobStatus, JobUpdate, OpenedFiles, useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { isLibraryViewId, refreshLibrary } from '../store/useNavigatorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { getVideo } from '../store/useVideoStore';
import { photoEditorImage, shownContent } from '../store/videoIntegration';
import { adjustmentsFromMetadata, fetchImageDefaults } from '../utils/developDefaults';
import { markEditorDraftLoaded } from './useEditorActions';
import { KeywordPath, sameKeywords } from '../utils/keywords';
import { refreshLibrarySearch } from './useSortedLibrary';
import { findImageIndex } from '../utils/imageFlags';
import { areManyPhotosPending } from '../utils/photoWriteQueue';
import { isRenaming } from '../utils/rapidroom/pendingValues';
import { failedVersionsText } from '../utils/rapidroom/exportVersions';
import { unsavedText } from '../utils/rapidroom/unsavedPhotos';
import { errorReason } from '../utils/errors';
import { markIncomplete } from '../utils/autoSyncBatch';
import { isLibraryUndoRunning, waitForLibraryUndo } from '../utils/rapidroom/resultsWait';
import { markGenerated, refreshThumbnailsInView } from '../utils/thumbnails';

interface ModelDownloadEnd {
  name: string;
  error: string | null;
  cancelled?: boolean;
  replaceable?: boolean;
}

interface AiBaseResult {
  path: string;
  /** The edit asked for it. A compared step or a preview can ask for others. */
  forEdit: boolean;
}
type FailedAiBase = AiBaseResult & { error: string };

/** Draws the photo again. Only the edit's own result makes it save, which renews the thumbnail. */
const withReadyBase = (
  { adjustments, aiBaseRevision, selectedImage }: ReturnType<typeof useEditorStore.getState>,
  { path, forEdit }: AiBaseResult,
) =>
  selectedImage?.path === path
    ? { ...(forEdit ? { adjustments: { ...adjustments } } : {}), aiBaseRevision: aiBaseRevision + 1 }
    : {};

/** Only a failure of what the edit itself asked for switches it off. A compared step or a preview can ask for more. */
const withFailedOff = (
  { adjustments, previewOverride, selectedImage }: ReturnType<typeof useEditorStore.getState>,
  { path, forEdit }: FailedAiBase,
  field: 'aiDenoiseEnabled' | 'aiUpscaleEnabled' | 'shakeReductionEnabled',
) =>
  forEdit && !previewOverride && selectedImage?.path === path && adjustments[field]
    ? { adjustments: { ...adjustments, [field]: false } }
    : {};

const FOLDER_CHANGE_SETTLE_MS = 250;
const LIBRARY_VIEW_SETTLE_MS = 1000;
const LIBRARY_VIEW_INTERVAL_MS = 5000;
const LIBRARY_SCAN_JOB_DELAY_MS = 2000;

interface LoadedMetadata {
  tags?: string[] | null;
  stack?: ImageFile['stack'];
  flag: ImageFlag | null;
  label?: string | null;
  keywords?: Array<KeywordPath>;
  from_ai?: Array<KeywordPath>;
  needs_ai: boolean;
  capture_time_override?: string | null;
}

interface ThumbnailPayload {
  path: string;
  thumbnailPath?: string;
  previewPath?: string;
  rating?: number;
  is_edited?: boolean;
  data?: string;
  ratio?: number | null;
}

interface LibraryScanEvent {
  state: 'started' | 'progress' | 'finished';
  id: string;
  label: string | null;
  phase: 'folders' | 'photos';
  current: number;
  total: number;
}

interface LibraryScan {
  startedAt: number;
  jobId: string | null;
  timer: number | null;
  update: JobUpdate;
}

const normalizeFolderPath = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();

const isPathInside = (path: string, folder: string) => {
  const normalizedPath = normalizeFolderPath(path);
  const normalizedFolder = normalizeFolderPath(folder);
  return normalizedPath === normalizedFolder || normalizedPath.startsWith(`${normalizedFolder}/`);
};

const parseAnalyticsPacket = async (buffer: ArrayBuffer) => {
  const view = new DataView(buffer);
  let offset = 0;
  const readU32 = () => {
    const value = view.getUint32(offset, true);
    offset += 4;
    return value;
  };

  const pathLength = readU32();
  const path = new TextDecoder().decode(new Uint8Array(buffer, offset, pathLength));
  offset += pathLength;
  const loadGeneration = Number(view.getBigUint64(offset, true));
  offset += 8;
  const sdrWhite = view.getFloat32(offset, true);
  offset += 4;

  const bins = readU32();
  let histogram: { red: number[]; green: number[]; blue: number[]; luma: number[] } | null = null;
  if (bins > 0) {
    const readChannel = () => {
      const channel = new Array<number>(bins);
      for (let i = 0; i < bins; i++) {
        channel[i] = view.getFloat32(offset, true);
        offset += 4;
      }
      return channel;
    };
    histogram = { red: readChannel(), green: readChannel(), blue: readChannel(), luma: readChannel() };
  }

  const width = readU32();
  const height = readU32();
  let waveform: WaveformData | null = null;
  if (width > 0 && height > 0) {
    const readPlane = () => {
      const length = readU32();
      const plane = new Uint8ClampedArray(buffer, offset, length);
      offset += length;
      return length === width * height * 4 ? createImageBitmap(new ImageData(plane, width, height)) : null;
    };
    const [rgb, luma, parade, vectorscope] = await Promise.all([readPlane(), readPlane(), readPlane(), readPlane()]);
    waveform = { width, height, rgb, luma, parade, vectorscope };
  }

  return { path, loadGeneration, sdrWhite, histogram, waveform };
};

interface TauriListenerProps {
  refreshAllFolderTrees: () => void;
  refreshImageList: () => void;
  prevAdjustmentsRef: React.RefObject<{ path: string; adjustments: Adjustments } | null>;
}

/** A map is only for an edit that has its effect on. */
const MAP_EFFECTS = {
  lensBlurDepthMap: 'lensBlurEnabled',
  relightNormalMap: 'relightEnabled',
  fogDepthMap: 'fogEnabled',
  motionBlurDepthMap: 'motionBlurDepthEnabled',
} as const;

export function useTauriListeners({ refreshAllFolderTrees, refreshImageList, prevAdjustmentsRef }: TauriListenerProps) {
  const refs = useRef({ refreshAllFolderTrees, refreshImageList });

  useEffect(() => {
    refs.current = { refreshAllFolderTrees, refreshImageList };
  });

  const refreshOpenUneditedImage = async () => {
    const selectedImage = photoEditorImage();
    if (!selectedImage) return;
    const path = selectedImage.path;
    const [metadata, imageDefaults]: [{ adjustments: unknown }, ImageDefaults] = await Promise.all([
      invoke<{ adjustments: unknown }>(Invokes.LoadMetadata, { path }),
      fetchImageDefaults(path),
    ]);
    if (useEditorStore.getState().selectedImage?.path !== path) return;
    useEditorStore.getState().setEditor({ imageDefaults });
    if (!selectedImage.isReady) return;
    const { selectedImage: current, history, adjustments, setEditor, resetHistory } = useEditorStore.getState();
    if (current?.path !== path || history.length !== 1 || adjustments !== history[0]) return;
    const fresh = adjustmentsFromMetadata(metadata.adjustments);
    if (JSON.stringify(fresh) === JSON.stringify(adjustments)) return;
    if (prevAdjustmentsRef.current) prevAdjustmentsRef.current = { path, adjustments: fresh };
    markEditorDraftLoaded(path, fresh);
    setEditor({ adjustments: fresh });
    resetHistory(fresh);
  };
  const refreshOpenUneditedImageRef = useRef(refreshOpenUneditedImage);
  refreshOpenUneditedImageRef.current = refreshOpenUneditedImage;

  const thumbnailBuffer = useRef<Record<string, string>>({});
  const mediumThumbnailBuffer = useRef<Record<string, string>>({});
  const thumbnailRatioBuffer = useRef<Record<string, number>>({});
  const ratingBuffer = useRef<Record<string, number>>({});
  const editStatusBuffer = useRef<Record<string, boolean>>({});
  const metadataBuffer = useRef<Record<string, LoadedMetadata>>({});
  const progressBuffer = useRef<{ current: number; total: number } | null>(null);
  const flushHandle = useRef<number | null>(null);

  useEffect(() => {
    let isEffectActive = true;
    let aiTaggingJobId: string | null = null;
    let folderChangeTimer: number | null = null;
    let libraryViewTimer: number | null = null;
    let libraryViewRefreshedAt = 0;
    const modelDownloadJobIds: Record<string, string> = {};
    const libraryScans: Record<string, LibraryScan> = {};
    const changedFolders = new Set<string>();

    // A command on many photos changes their folder all the time, and each reload would slow it down:
    // one reload follows after it. During a rename, the list would show a photo under another photo's name.
    const mustWait = () => areManyPhotosPending() || isRenaming();
    const refreshChangedFolders = () => {
      folderChangeTimer = null;
      if (mustWait()) {
        folderChangeTimer = window.setTimeout(refreshChangedFolders, FOLDER_CHANGE_SETTLE_MS);
        return;
      }
      // A scan tells its own end.
      if (Object.keys(libraryScans).length === 0) refreshLibrary('counts');
      const currentPath = useLibraryStore.getState().currentFolderPath;
      const folders = [...changedFolders];
      changedFolders.clear();
      if (!currentPath || currentPath.startsWith('Album: ')) return;
      const recursive = useSettingsStore.getState().appSettings?.libraryViewMode === LibraryViewMode.Recursive;
      const current = normalizeFolderPath(currentPath);
      const affected = folders.some((folder) =>
        recursive ? isPathInside(folder, currentPath) : normalizeFolderPath(folder) === current,
      );
      if (affected) refs.current.refreshImageList();
    };

    const refreshLibraryView = () => {
      if (libraryViewTimer !== null) return;
      const wait = Math.max(LIBRARY_VIEW_SETTLE_MS, libraryViewRefreshedAt + LIBRARY_VIEW_INTERVAL_MS - Date.now());
      libraryViewTimer = window.setTimeout(() => {
        libraryViewTimer = null;
        if (mustWait()) return refreshLibraryView();
        if (!isLibraryViewId(useLibraryStore.getState().activeAlbumId)) return;
        libraryViewRefreshedAt = Date.now();
        refs.current.refreshImageList();
      }, wait);
    };

    const refreshIfInside = (target: string | null) => {
      const currentPath = useLibraryStore.getState().currentFolderPath;
      if (!target || !currentPath || currentPath.startsWith('Album: ') || !isPathInside(target, currentPath)) return;
      refs.current.refreshAllFolderTrees();
      refs.current.refreshImageList();
    };

    const refreshAfterExport = () => {
      const { destination, isOriginalFolder } = useProcessStore.getState().exportState;
      refreshIfInside(destination ?? (isOriginalFolder ? useLibraryStore.getState().currentFolderPath : null));
    };

    const refreshAfterImport = () => {
      refs.current.refreshAllFolderTrees();
      // Reload the list without leaving the Editor; an album or view is not a folder path.
      refs.current.refreshImageList();
      const { currentFolderPath, cardBrowseRoot, offlineFolder } = useLibraryStore.getState();
      if (currentFolderPath && !currentFolderPath.startsWith('Album: ') && !cardBrowseRoot && !offlineFolder) {
        invoke(Invokes.StartBackgroundIndexing, { folderPath: currentFolderPath }).catch((err) => {
          console.error('Failed to start background indexing:', err);
        });
      }
    };

    const flushThumbnailBatch = () => {
      flushHandle.current = null;
      if (!isEffectActive) return;

      const pendingThumbs = thumbnailBuffer.current;
      const pendingMediumThumbs = mediumThumbnailBuffer.current;
      const pendingThumbRatios = thumbnailRatioBuffer.current;
      const pendingRatings = ratingBuffer.current;
      const pendingEdits = editStatusBuffer.current;
      const pendingMetadata = metadataBuffer.current;
      const pendingProgress = progressBuffer.current;

      thumbnailBuffer.current = {};
      mediumThumbnailBuffer.current = {};
      thumbnailRatioBuffer.current = {};
      ratingBuffer.current = {};
      editStatusBuffer.current = {};
      metadataBuffer.current = {};
      progressBuffer.current = null;

      const hasThumbs = Object.keys(pendingThumbs).length > 0;
      if (hasThumbs || pendingProgress) {
        useProcessStore.getState().setProcess((state) => {
          const update: Partial<typeof state> = {};
          if (hasThumbs) {
            Object.assign(state.thumbnails, pendingThumbs);
            Object.assign(state.mediumThumbnails, pendingMediumThumbs);
            let ratiosChanged = false;
            for (const path in pendingThumbRatios) {
              const ratio = pendingThumbRatios[path];
              if (Math.abs((state.thumbnailRatios[path] ?? 0) - ratio) <= 0.01) continue;
              state.thumbnailRatios[path] = ratio;
              ratiosChanged = true;
            }
            if (ratiosChanged) update.thumbnailRatiosVersion = state.thumbnailRatiosVersion + 1;
          }
          if (
            pendingProgress &&
            (state.thumbnailProgress?.current !== pendingProgress.current ||
              state.thumbnailProgress?.total !== pendingProgress.total)
          ) {
            update.thumbnailProgress = pendingProgress;
          }
          return update;
        });
      }

      const ratingPaths = Object.keys(pendingRatings);
      const editPaths = Object.keys(pendingEdits);
      const metadataPaths = Object.keys(pendingMetadata);
      if (ratingPaths.length === 0 && editPaths.length === 0 && metadataPaths.length === 0) return;

      const libraryState = useLibraryStore.getState();

      let nextRatings: Record<string, number> | null = null;
      for (const path of ratingPaths) {
        const rating = pendingRatings[path];
        if ((libraryState.imageRatings[path] ?? 0) !== rating) {
          if (!nextRatings) nextRatings = { ...libraryState.imageRatings };
          nextRatings[path] = rating;
        }
      }

      let nextImageList: typeof libraryState.imageList | null = null;
      if (editPaths.length > 0 || metadataPaths.length > 0) {
        const list = libraryState.imageList;
        for (const path of new Set([...editPaths, ...metadataPaths])) {
          const i = findImageIndex(list, path);
          if (i < 0) continue;
          const img = list[i];
          const hasEdit = img.path in pendingEdits;
          const meta = pendingMetadata[img.path];
          if (!hasEdit && !meta) continue;
          const isEdited = hasEdit ? pendingEdits[img.path] : img.is_edited;
          const flag = meta ? meta.flag : img.flag;
          const tags = meta?.tags === undefined ? img.tags : meta.tags;
          const stack = meta ? meta.stack : img.stack;
          const label = meta ? (meta.label ?? null) : img.label;
          const keywords =
            meta?.keywords && !sameKeywords(meta.keywords, img.keywords ?? []) ? meta.keywords : img.keywords;
          const fromAi = meta?.from_ai && !sameKeywords(meta.from_ai, img.from_ai ?? []) ? meta.from_ai : img.from_ai;
          const needsAi = meta ? meta.needs_ai : img.needs_ai;
          const captureTimeOverride = meta ? meta.capture_time_override : img.capture_time_override;
          if (
            isEdited === img.is_edited &&
            flag === img.flag &&
            tags === img.tags &&
            stack === img.stack &&
            label === img.label &&
            keywords === img.keywords &&
            fromAi === img.from_ai &&
            needsAi === img.needs_ai &&
            captureTimeOverride === img.capture_time_override
          )
            continue;
          if (!nextImageList) nextImageList = list.slice();
          nextImageList[i] = meta
            ? {
                ...img,
                flag,
                is_edited: isEdited,
                stack,
                tags,
                label,
                keywords,
                from_ai: fromAi,
                needs_ai: needsAi,
                capture_time_override: captureTimeOverride,
              }
            : { ...img, is_edited: isEdited };
        }
      }

      if (nextRatings || nextImageList) {
        const update: Partial<typeof libraryState> = {};
        if (nextRatings) update.imageRatings = nextRatings;
        if (nextImageList) update.imageList = nextImageList;
        libraryState.setLibrary(update);
      }
    };

    const scheduleFlush = () => {
      if (flushHandle.current !== null) return;
      flushHandle.current = requestAnimationFrame(flushThumbnailBatch);
    };

    const bufferThumbnail = ({
      path,
      thumbnailPath,
      previewPath,
      rating,
      is_edited,
      data,
      ratio,
    }: ThumbnailPayload) => {
      if (thumbnailPath && previewPath) {
        thumbnailBuffer.current[path] = convertFileSrc(thumbnailPath.replace(/\\/g, '/'));
        mediumThumbnailBuffer.current[path] = convertFileSrc(previewPath.replace(/\\/g, '/'));
        if (ratio) thumbnailRatioBuffer.current[path] = ratio;
        markGenerated(path);
      } else if (data) {
        thumbnailBuffer.current[path] = data;
        mediumThumbnailBuffer.current[path] = data;
        markGenerated(path);
      }
      if (rating !== undefined) {
        ratingBuffer.current[path] = rating;
      }
      if (is_edited !== undefined) {
        editStatusBuffer.current[path] = is_edited;
      }
    };

    const listeners = [
      listen('preview-update-uncropped', (event) => {
        if (isEffectActive) useEditorStore.getState().setEditor({ uncroppedAdjustedPreviewUrl: event.payload });
      }),
      listen('open-with-files', (event) => {
        if (isEffectActive) useProcessStore.getState().setProcess({ filesToOpen: event.payload });
      }),
      listen('external-edit-session', (event) => {
        if (isEffectActive) useProcessStore.getState().setProcess({ externalEditSession: event.payload });
      }),
      listen('thumbnail-progress', (event) => {
        if (!isEffectActive) return;
        progressBuffer.current = { current: event.payload.current ?? 0, total: event.payload.total };
        scheduleFlush();
      }),
      listen('thumbnail-generation-complete', () => {
        if (!isEffectActive) return;
        progressBuffer.current = null;
        useProcessStore.getState().setProcess({ thumbnailProgress: { current: 0, total: 0 } });
      }),
      listen<ThumbnailPayload>('thumbnail-generated', (event) => {
        if (!isEffectActive) return;
        // Read before the thumbnail was made: the photo may have been rated since.
        bufferThumbnail({ ...event.payload, rating: undefined });
        scheduleFlush();
      }),
      listen<ThumbnailPayload[]>('thumbnails-cached', (event) => {
        if (!isEffectActive) return;
        event.payload.forEach((payload) => bufferThumbnail({ ...payload, rating: undefined }));
        scheduleFlush();
      }),
      listen('develop-defaults-changed', () => {
        if (!isEffectActive) return;
        refreshThumbnailsInView();
        refreshOpenUneditedImageRef
          .current()
          .catch((err) => console.error('Failed to apply new default adjustments to the open image:', err));
      }),
      listen('image-metadata-loaded', (event) => {
        if (!isEffectActive) return;
        const {
          path,
          rating,
          flag,
          is_edited,
          tags,
          stack,
          label,
          keywords,
          from_ai,
          needs_ai,
          capture_time_override,
        } = event.payload;

        ratingBuffer.current[path] = rating;
        editStatusBuffer.current[path] = is_edited;
        metadataBuffer.current[path] = {
          flag,
          label,
          tags,
          stack,
          keywords,
          from_ai,
          needs_ai,
          capture_time_override,
        };
        scheduleFlush();
      }),
      listen<{ path: string }>('library-folder-changed', (event) => {
        if (!isEffectActive) return;
        changedFolders.add(event.payload.path);
        if (folderChangeTimer === null)
          folderChangeTimer = window.setTimeout(refreshChangedFolders, FOLDER_CHANGE_SETTLE_MS);
        if (Object.keys(libraryScans).length === 0) refreshLibraryView();
        refreshLibrarySearch();
      }),
      listen<LibraryScanEvent>('library-scan', (event) => {
        if (!isEffectActive) return;
        const { state, id, label, phase, current, total } = event.payload;
        const scan = (libraryScans[id] ??= { startedAt: Date.now(), jobId: null, timer: null, update: {} });
        if (state === 'finished' || (state === 'progress' && phase === 'photos' && scan.update.stage !== 'photos'))
          refreshLibraryView();
        scan.update = { detail: label || null, stage: phase, progress: { current, total } };
        if (state === 'finished') {
          if (scan.timer !== null) window.clearTimeout(scan.timer);
          if (scan.jobId) useProcessStore.getState().removeJob(scan.jobId);
          delete libraryScans[id];
          refreshLibrarySearch();
        } else if (scan.jobId) {
          useProcessStore.getState().updateJob(scan.jobId, scan.update);
        } else if (total > 0 && scan.timer === null) {
          scan.timer = window.setTimeout(
            () => {
              scan.timer = null;
              scan.jobId = useProcessStore.getState().startJob(JobKind.LibraryScan, scan.update);
            },
            Math.max(0, LIBRARY_SCAN_JOB_DELAY_MS - (Date.now() - scan.startedAt)),
          );
        }
      }),
      listen<string>('ai-model-download-start', (event) => {
        if (isEffectActive)
          modelDownloadJobIds[event.payload] = useProcessStore
            .getState()
            .startJob(JobKind.ModelDownload, { detail: event.payload });
      }),
      listen<{ name: string; current: number; total: number }>('ai-model-download-progress', (event) => {
        const { name, current, total } = event.payload;
        const jobId = modelDownloadJobIds[name];
        if (isEffectActive && jobId) useProcessStore.getState().updateJob(jobId, { progress: { current, total } });
      }),
      listen<ModelDownloadEnd>('ai-model-download-finish', (event) => {
        if (!isEffectActive) return;
        const { name, error, cancelled, replaceable } = event.payload;
        const jobId = modelDownloadJobIds[name];
        delete modelDownloadJobIds[name];
        // Another model does the work, so there is no failure to show.
        if (jobId && error && replaceable && !cancelled) useProcessStore.getState().removeJob(jobId);
        else if (jobId)
          useProcessStore
            .getState()
            .updateJob(
              jobId,
              cancelled
                ? { status: JobStatus.Cancelled }
                : error
                  ? { status: JobStatus.Error, error }
                  : { status: JobStatus.Success },
            );
      }),
      listen<Progress>('indexing-started', (event) => {
        if (!isEffectActive) return;
        const { removeJob, startJob } = useProcessStore.getState();
        if (aiTaggingJobId) removeJob(aiTaggingJobId);
        aiTaggingJobId = startJob(JobKind.AiTagging, { progress: event.payload });
      }),
      listen<Progress>('indexing-progress', (event) => {
        if (isEffectActive && aiTaggingJobId)
          useProcessStore.getState().updateJob(aiTaggingJobId, { progress: event.payload });
      }),
      listen('indexing-cancelled', () => {
        if (isEffectActive && aiTaggingJobId) useProcessStore.getState().removeJob(aiTaggingJobId);
        aiTaggingJobId = null;
      }),
      listen('indexing-finished', () => {
        if (isEffectActive) {
          if (aiTaggingJobId) useProcessStore.getState().updateJob(aiTaggingJobId, { status: JobStatus.Success });
          aiTaggingJobId = null;
          const currentPath = useLibraryStore.getState().currentFolderPath;
          if (currentPath) {
            refs.current.refreshImageList();
          }
        }
      }),
      listen('batch-export-progress', (event: any) => {
        if (isEffectActive) useProcessStore.getState().setExportState({ progress: event.payload });
      }),
      listen('export-complete', (event) => {
        if (!isEffectActive) return;
        const payload = event.payload;
        useProcessStore.getState().setExportState({
          status: Status.Success,
          exportedCount: payload?.exported,
          skippedCount: payload?.skipped,
        });
        if (payload?.instagramOutputFolder) showInstagramExportComplete(payload.instagramOutputFolder);
        refreshAfterExport();
      }),
      listen('export-error', (event) => {
        if (!isEffectActive) return;
        const { payload } = event;
        useProcessStore.getState().setExportState({
          status: Status.Error,
          errorMessage:
            typeof payload === 'string'
              ? payload.includes('immich:')
                ? errorReason(payload)
                : payload
              : 'failedVersions' in payload
                ? failedVersionsText(payload.failedVersions, payload.total)
                : unsavedText(payload.failed, payload.total),
        });
        refreshAfterExport();
      }),
      listen('export-cancelling', () => {
        if (isEffectActive) useProcessStore.getState().setExportState({ status: Status.Cancelling });
      }),
      listen('export-cancelled', () => {
        if (!isEffectActive) return;
        useProcessStore.getState().setExportState({ status: Status.Cancelled });
        refreshAfterExport();
      }),
      listen<string>('video-frame-exported', (event) => {
        if (isEffectActive) refreshIfInside(event.payload);
      }),
      listen('import-start', (event) => {
        if (isEffectActive)
          useProcessStore.getState().setImportState((state) => ({
            errorMessage: '',
            path: '',
            bytes: undefined,
            stage: undefined,
            progress: { current: 0, total: event.payload.total },
            status: Status.Importing,
            running: (state.running ?? 0) + 1,
          }));
      }),
      listen('import-bytes', (event) => {
        if (isEffectActive) useProcessStore.getState().setImportState({ bytes: event.payload });
      }),
      listen('import-progress', (event) => {
        if (isEffectActive)
          useProcessStore.getState().setImportState({
            path: event.payload.path,
            progress: { current: event.payload.current, total: event.payload.total },
            ...(event.payload.secondCopy ? { stage: 'secondCopy' as const } : {}),
          });
      }),
      // The photos are in the library; their second copies can take much longer.
      listen('import-copied', (event) => {
        if (!isEffectActive) return;
        if (event.payload.stopped) showStoppedImport(event.payload.stopped);
        useProcessStore.getState().setImportState({ bytes: undefined, stage: 'secondCopy' });
        refreshAfterImport();
      }),
      listen('import-complete', (event) => {
        if (isEffectActive) {
          const oneOfTwo = !!event.payload.secondCopy?.missing.length;
          useProcessStore.getState().setImportState((state) => ({
            stage: oneOfTwo ? 'oneOfTwo' : undefined,
            status: event.payload.failed ? Status.Error : Status.Success,
            errorMessage: event.payload.errors.join('\n'),
            running: Math.max(0, (state.running ?? 0) - 1),
            failedRuns: (state.failedRuns ?? 0) + (event.payload.failed || oneOfTwo ? 1 : 0),
          }));
          showTransferSummary(event.payload, 'import');
          refreshAfterImport();
        }
      }),
      listen('import-eject', (event) => {
        if (isEffectActive) showEjectReport(event.payload);
      }),
      listen('import-error', (event) => {
        if (isEffectActive)
          // One file failed and the rest is still being copied: `import-complete` ends the import.
          useProcessStore.getState().setImportState({
            errorMessage: typeof event.payload === 'string' ? event.payload : 'Unknown error',
          });
      }),
      listen<{ path: string; progress: number }>('ai-denoise-progress', (event) => {
        if (!isEffectActive) return;
        const { path, progress } = event.payload;
        useEditorStore
          .getState()
          .setEditor((state) => ({ aiDenoiseProgress: { ...state.aiDenoiseProgress, [path]: progress } }));
      }),
      listen<AiBaseResult>('ai-denoise-ready', async (event) => {
        const { path } = event.payload;
        if (isLibraryUndoRunning(path)) await waitForLibraryUndo(path);
        if (!isEffectActive) return;
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiDenoiseProgress } = state.aiDenoiseProgress;
          return { aiDenoiseProgress, ...withReadyBase(state, event.payload) };
        });
      }),
      listen<FailedAiBase>('ai-denoise-error', async (event) => {
        if (isLibraryUndoRunning(event.payload.path)) await waitForLibraryUndo(event.payload.path);
        if (!isEffectActive) return;
        const { path, error } = event.payload;
        toast.error(`AI denoise failed: ${error}`);
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiDenoiseProgress } = state.aiDenoiseProgress;
          return {
            aiDenoiseProgress,
            ...withFailedOff(state, event.payload, 'aiDenoiseEnabled'),
          };
        });
      }),
      listen<{ path: string; progress: number }>('ai-upscale-progress', (event) => {
        if (!isEffectActive) return;
        const { path, progress } = event.payload;
        useEditorStore
          .getState()
          .setEditor((state) => ({ aiUpscaleProgress: { ...state.aiUpscaleProgress, [path]: progress } }));
      }),
      listen<AiBaseResult>('ai-upscale-ready', async (event) => {
        const { path } = event.payload;
        if (isLibraryUndoRunning(path)) await waitForLibraryUndo(path);
        if (!isEffectActive) return;
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiUpscaleProgress } = state.aiUpscaleProgress;
          return { aiUpscaleProgress, ...withReadyBase(state, event.payload) };
        });
      }),
      listen<FailedAiBase>('ai-upscale-error', async (event) => {
        if (isLibraryUndoRunning(event.payload.path)) await waitForLibraryUndo(event.payload.path);
        if (!isEffectActive) return;
        const { path, error } = event.payload;
        toast.error(`RapidRes failed: ${error}`);
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiUpscaleProgress } = state.aiUpscaleProgress;
          return {
            aiUpscaleProgress,
            ...withFailedOff(state, event.payload, 'aiUpscaleEnabled'),
          };
        });
      }),
      listen<{ path: string; progress: number }>('ai-shake-reduction-progress', (event) => {
        if (!isEffectActive) return;
        const { path, progress } = event.payload;
        useEditorStore.getState().setEditor((state) => ({
          aiShakeReductionProgress: { ...state.aiShakeReductionProgress, [path]: progress },
        }));
      }),
      listen<AiBaseResult>('ai-shake-reduction-ready', async (event) => {
        const { path } = event.payload;
        if (isLibraryUndoRunning(path)) await waitForLibraryUndo(path);
        if (!isEffectActive) return;
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiShakeReductionProgress } = state.aiShakeReductionProgress;
          return { aiShakeReductionProgress, ...withReadyBase(state, event.payload) };
        });
      }),
      listen<FailedAiBase>('ai-shake-reduction-error', async (event) => {
        if (isLibraryUndoRunning(event.payload.path)) await waitForLibraryUndo(event.payload.path);
        if (!isEffectActive) return;
        const { path, error } = event.payload;
        toast.error(`Shake Reduction failed: ${error}`);
        useEditorStore.getState().setEditor((state) => {
          const { [path]: _, ...aiShakeReductionProgress } = state.aiShakeReductionProgress;
          return {
            aiShakeReductionProgress,
            ...withFailedOff(state, event.payload, 'shakeReductionEnabled'),
          };
        });
      }),
      listen<AiJobsStatus>('ai-jobs-status', (event) => {
        if (!isEffectActive) return;
        const { aiJobs, setProcess } = useProcessStore.getState();
        const selectedPath = useEditorStore.getState().selectedImage?.path;
        event.payload.failed
          .filter((job) => job.path === selectedPath && !aiJobs.failed.some((prev) => prev.path === job.path))
          .forEach((job) => toast.error(`AI Processing Failed: ${job.error}`));
        setProcess({ aiJobs: event.payload });
      }),
      listen<{ added: string[]; removed: string[]; resolved: boolean }>('ai-jobs-pending', (event) => {
        if (!isEffectActive) return;
        const { added, removed, resolved } = event.payload;
        useProcessStore.getState().setProcess((state) => {
          const aiPendingPaths = { ...state.aiPendingPaths };
          added.forEach((path) => (aiPendingPaths[path] = true));
          removed.forEach((path) => delete aiPendingPaths[path]);
          return { aiPendingPaths };
        });

        const removedPaths = new Set(removed);
        const { imageList, setLibrary } = useLibraryStore.getState();
        if (imageList.some((img) => removedPaths.has(img.path) && img.needs_ai === resolved)) {
          setLibrary({
            imageList: imageList.map((img) => (removedPaths.has(img.path) ? { ...img, needs_ai: !resolved } : img)),
          });
        }
      }),
      listen<{ path: string; subMasks: Record<string, any>; maps: Record<string, string>; noResults: string[] }>(
        'ai-job-result',
        async (event) => {
          const { path, subMasks, maps, noResults } = event.payload;
          const isOpen = () => isEffectActive && photoEditorImage()?.path === path;
          if (!isOpen()) return;

          noResults.forEach((noResult) => toast.error(`AI Mask: ${noResult}`));
          Object.keys(subMasks).forEach((id) => useEditorStore.getState().patchesSentToBackend.delete(id));
          const withResult = (subMask: SubMask) =>
            subMasks[subMask.id]
              ? { ...subMask, parameters: { ...subMask.parameters, ...subMasks[subMask.id] } }
              : subMask;
          if (isLibraryUndoRunning(path)) {
            await waitForLibraryUndo(path);
            if (!isOpen()) return;
            const { history, historyIndex } = useEditorStore.getState();
            markIncomplete(history.filter((_, index) => index !== historyIndex));
            const { adjustments } = useEditorStore.getState();
            // The motion blur of a mask uses the map of the photo.
            const edits = [adjustments, ...(adjustments.masks ?? []).map((mask) => mask.adjustments)];
            for (const [map, effect] of Object.entries(MAP_EFFECTS))
              if (!edits.some((edit) => edit?.[effect as keyof typeof edit])) delete maps[map];
          }
          const { masks } = useEditorStore.getState().adjustments;
          const hasMask = masks?.some((container) => container.subMasks.some(({ id }) => subMasks[id]));
          // A save of an edit that is the same would look like a later edit to the Library's redo.
          if (!hasMask && !Object.keys(maps).length) return;
          const before = beginAiCompletion();
          useEditorStore.getState().setEditor((state) => ({
            adjustments: {
              ...state.adjustments,
              ...maps,
              masks: state.adjustments.masks?.map((container: MaskContainer) => ({
                ...container,
                subMasks: container.subMasks.map(withResult),
              })),
            },
          }));
          recordAiCompletion(before, Object.keys(maps).length ? [] : Object.keys(subMasks));
        },
      ),
      listen('viewer-closed', () => {
        if (isEffectActive) {
          useUIStore.getState().setUI({ isViewerOpen: false });
        }
      }),
      listen('display-changed', () => {
        if (isEffectActive) {
          const editorState = useEditorStore.getState();
          editorState.setEditor({ displayRevision: editorState.displayRevision + 1 });
        }
      }),
      listen('wgpu-frame-ready', (event) => {
        const editorState = useEditorStore.getState();
        const selected = editorState.selectedImage;
        if (
          isEffectActive &&
          editorState.wgpuPhase === 'hidden' &&
          event.payload?.path === shownContent(selected?.path) &&
          (event.payload.path !== selected?.path || event.payload.loadGeneration === selected?.loadGeneration)
        ) {
          editorState.setEditor({ wgpuPhase: 'arming' });
        }
      }),
      listen('merge-progress', (event) => {
        if (isEffectActive) {
          useUIStore.getState().setUI((state) => {
            if (!state.mergeModalState.isOpen) return state;
            return { mergeModalState: { ...state.mergeModalState, progressMessage: event.payload } };
          });
        }
      }),
    ];

    invoke<AiJobsStatus>(Invokes.GetAiJobsStatus)
      .then((aiJobs) => {
        if (isEffectActive) useProcessStore.getState().setProcess({ aiJobs });
      })
      .catch((err) => console.error('Failed to load AI job status:', err));
    let analyticsSequence = 0;
    let latestAppliedAnalytics = 0;
    const analyticsChannel = new Channel<ArrayBuffer>();
    analyticsChannel.onmessage = async (buffer) => {
      const sequence = ++analyticsSequence;
      const { path, loadGeneration, sdrWhite, histogram, waveform } = await parseAnalyticsPacket(buffer);
      if (!isEffectActive || sequence < latestAppliedAnalytics) return;
      const selected = useEditorStore.getState().selectedImage;
      if (path !== selected?.path && path !== getVideo().session?.path) return;
      if (path === selected?.path && loadGeneration !== selected.loadGeneration) return;
      latestAppliedAnalytics = sequence;
      const update: { histogram?: HistogramData; waveform?: WaveformData; scopeWhite: number } = {
        scopeWhite: sdrWhite,
      };
      if (histogram) update.histogram = histogram;
      if (waveform) update.waveform = waveform;
      useEditorStore.getState().setEditor(update);
    };
    invoke(Invokes.SubscribeAnalytics, { channel: analyticsChannel }).catch((err) =>
      console.error('Failed to subscribe to analytics:', err),
    );

    invoke<string[]>(Invokes.GetPendingAiPaths)
      .then((paths) => {
        if (isEffectActive) {
          useProcessStore
            .getState()
            .setProcess({ aiPendingPaths: Object.fromEntries(paths.map((path) => [path, true as const])) });
        }
      })
      .catch((err) => console.error('Failed to load pending AI jobs:', err));

    return () => {
      isEffectActive = false;
      if (folderChangeTimer !== null) window.clearTimeout(folderChangeTimer);
      if (libraryViewTimer !== null) window.clearTimeout(libraryViewTimer);
      Object.values(libraryScans).forEach((scan) => {
        if (scan.timer !== null) window.clearTimeout(scan.timer);
        if (scan.jobId) useProcessStore.getState().removeJob(scan.jobId);
      });
      if (flushHandle.current !== null) {
        cancelAnimationFrame(flushHandle.current);
        flushHandle.current = null;
      }
      thumbnailBuffer.current = {};
      mediumThumbnailBuffer.current = {};
      thumbnailRatioBuffer.current = {};
      ratingBuffer.current = {};
      editStatusBuffer.current = {};
      metadataBuffer.current = {};
      progressBuffer.current = null;
      listeners.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, []);

  useRapidRoomListeners();
}
