import { dirname } from '@tauri-apps/api/path';
import { loadAlbumTree } from '../utils/albums';
import { useCallback, useEffect, useRef, type RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { homeDir } from '@tauri-apps/api/path';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { findImage } from '../utils/imageFlags';
import { findAlbum, findAlbumItem, selectionWith, useLibraryStore } from '../store/useLibraryStore';
import { canvasToolState, useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { useProcessStore } from '../store/useProcessStore';
import { reviewPaths } from '../store/useReviewStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { confirmProjectLeave, enterLibrary, routeLibraryOpen } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { LibraryDisplayMode, LibraryViewMode } from '../types/settings';
import { Panel } from '../types/ui';
import { ImageFile, type FolderListing, type FolderNode } from '../types/library';
import { SelectedImage, HistogramData, WaveformData } from '../types/editor';
import { Adjustments, INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { loadImage } from '../utils/backendPayload';
import { adjustmentsFromMetadata } from '../utils/developDefaults';
import { sameAdjustmentValue } from '../utils/editHistory';
import { globalImageCache } from '../utils/ImageLRUCache';
import { decodeImage } from '../utils/decodeImage';
import { hasDeferredCacheHistoryMismatch, loadSavedHistory } from '../utils/savedHistory';
import {
  debouncedSetHistory,
  flushEditorDraft,
  markEditorDraftLoaded,
  waitForPendingEditorSaves,
} from './useEditorActions';
import { isEditorDraftSaved, readSavedPhoto } from '../utils/editorAutosave';
import { waitForNewName, waitForPhotoWrites } from '../utils/photoWriteQueue';
import { notifyEmbeddedPreview } from './useImageLoader';
import { clearLibrarySelection, clearOpenEditorImage } from './useLibraryActions';
import { computeCurrentSortedLibrary } from './useSortedLibrary';
import type { ImageDimensions } from './useImageRenderSize';
import { getImmichAlbumImages, isImmichAlbumId } from '../utils/immichApi';
import { errorReason } from '../utils/errors';
import { useRapidRoomNavigation } from './useRapidRoomNavigation';
import { normalizeFolderListing } from '../utils/folderListing';
import { keepLibraryMetadataWrites } from '../utils/libraryMetadataWrites';
import { guardOfflineCommand, isOfflineBrowsing } from '../utils/offlinePolicy';
import { applySmartAlbumRules, parseSmartAlbumRules } from '../utils/smartAlbums';
import { isClassicPreset } from '../utils/rapidroom/classicPreset';
import { failedPhotoPath } from '../utils/rapidroom/failedPhoto';
import {
  addListedExif,
  invalidateListedExif,
  readListedExif,
  showListedExif,
  startListedExif,
  unchangedSince,
} from '../utils/rapidroom/listedExif';

interface CachedEditorState {
  adjustments: Adjustments;
  finalPreviewUrl: string | null;
  histogram: HistogramData | null;
  originalSize: ImageDimensions;
  selectedImage: SelectedImage;
  uncroppedPreviewUrl: string | null;
  waveform: WaveformData | null;
}

interface PreloadedLibraryData {
  currentPath?: string;
  images?: Promise<FolderListing | ImageFile[]>;
  rootPaths?: string[];
  trees?: Promise<FolderNode[]>;
}

interface LoadedImageMetadata {
  adjustments: (Adjustments & { is_null?: boolean }) | null;
}

interface LoadedImageResult {
  load_generation: number;
  height: number;
  is_embedded_preview?: boolean;
  width: number;
}

interface PreviousAdjustments {
  adjustments: Adjustments;
  path: string;
}

interface TransformWrapper {
  getZoomIntent?(): number | null;
  resetTransform(duration?: number): void;
}
import { isLibraryViewId, libraryViewFor } from '../store/useNavigatorStore';
import { addFolderToLibrary, loadFolderChildren, samePath } from '../utils/libraryOps';
import { clearThumbnailQueue as clearCatalogThumbnailQueue, loadSortValues, readSortValues } from '../utils/thumbnails';

export interface AppNavigationProps {
  clearThumbnailQueue?: () => void;
  refs: {
    transformWrapperRef: RefObject<TransformWrapper | null>;
    preloadedDataRef: RefObject<PreloadedLibraryData | null>;
    cachedEditStateRef: RefObject<CachedEditorState | null>;
    selectedImagePathRef: RefObject<string | null>;
    isBackendReadyRef: RefObject<boolean>;
    latestRenderedJobIdRef: RefObject<number>;
    previewJobIdRef: RefObject<number>;
    currentResRef: RefObject<number>;
    prevAdjustmentsRef: RefObject<PreviousAdjustments | null>;
  };
}

type LibraryState = ReturnType<typeof useLibraryStore.getState>;

let exifLoadGeneration = 0;

const EXIF_CHUNK_SIZE = 250;

// A new listing also drops photos that are gone from the selection.
const listedPhotos = (
  files: ImageFile[],
  exifByPath: LibraryState['exifByPath'],
  exifSortValues: LibraryState['exifSortValues'],
) => {
  const listed = new Set(files.map((file) => file.path));
  const editing = useEditorStore.getState().selectedImage?.path;
  if (editing) listed.add(editing);
  const keep = (path: string | null) => (path && listed.has(path) ? path : null);
  return (state: LibraryState) => {
    const selected = state.multiSelectedPaths.filter((path) => listed.has(path));
    return {
      imageList: files,
      exifByPath,
      exifSortValues,
      multiSelectedPaths: selected.length === state.multiSelectedPaths.length ? state.multiSelectedPaths : selected,
      libraryActivePath: keep(state.libraryActivePath),
      selectionAnchorPath: keep(state.selectionAnchorPath),
    };
  };
};

const loadExifForImages = async (
  listed: ImageFile[],
  listedAt: number,
  expectedFolderPath: string | null,
  sortKey: string,
  setLibrary: ReturnType<typeof useLibraryStore.getState>['setLibrary'],
  canCommit = () => useLibraryStore.getState().currentFolderPath === expectedFolderPath,
  readOnly = false,
) => {
  const files = keepLibraryMetadataWrites(listed, listedAt);
  const exifSortKeys = ['date_taken', 'folder_date', 'iso', 'shutter_speed', 'aperture', 'focal_length'];
  const isExifSortActive = exifSortKeys.includes(sortKey);
  const paths = files.map((file) => file.path);
  const generation = ++exifLoadGeneration;
  const isCurrent = () => generation === exifLoadGeneration && canCommit();

  if (!isCurrent()) return;
  const previousImages = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  const replaced = new Set(
    files
      .filter((file) => {
        const previous = previousImages.get(file.path);
        return previous && (previous.modified !== file.modified || previous.size !== file.size);
      })
      .map((file) => file.path),
  );
  invalidateListedExif([...replaced]);
  const isUnchanged = unchangedSince(paths);
  startListedExif();

  const { exifByPath: previousExif, exifSortValues: previousSortValues } = useLibraryStore.getState();
  const knownSortValues: typeof previousSortValues = {};
  const snapshotArgs = {
    folderPath: expectedFolderPath,
    recursive: useSettingsStore.getState().appSettings?.libraryViewMode === LibraryViewMode.Recursive,
    ...(isOfflineBrowsing() ? { offline: true } : {}),
  };
  const knownExif: Record<string, Record<string, string>> = {};
  for (const file of files) {
    const exif = previousExif[file.path] || file.exif;
    if (exif) knownExif[file.path] = exif;
    if (previousSortValues[file.path]) knownSortValues[file.path] = previousSortValues[file.path];
  }

  if (files.length === 0) {
    setLibrary(listedPhotos(files, knownExif, knownSortValues));
    return;
  }
  if (isExifSortActive) {
    if (!readOnly) {
      const unread = paths.filter((path) => !knownSortValues[path] || replaced.has(path));
      Object.assign(knownSortValues, await readSortValues(unread));
    }
    if (!isCurrent()) return;
    for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) {
      const chunk = paths.slice(i, i + EXIF_CHUNK_SIZE);
      try {
        Object.assign(knownExif, await readListedExif(chunk, { readOnly, ...snapshotArgs }));
      } catch (err) {
        console.error('Failed to read EXIF chunk:', err);
      }
    }

    if (!isCurrent()) return;
    // Renamed or edited during the reading: what the Library has by now counts.
    const now = useLibraryStore.getState();
    for (const path of paths.filter((path) => !isUnchanged(path))) {
      delete knownExif[path];
      delete knownSortValues[path];
      if (now.exifByPath[path]) knownExif[path] = now.exifByPath[path];
      if (now.exifSortValues[path]) knownSortValues[path] = now.exifSortValues[path];
    }
    setLibrary(listedPhotos(keepLibraryMetadataWrites(listed, listedAt), knownExif, knownSortValues));
  } else {
    setLibrary(listedPhotos(files, knownExif, knownSortValues));
    void loadSortValues(
      [...replaced].filter((path) => knownSortValues[path]),
      true,
    );

    setTimeout(() => {
      const fetchExifInChunks = async () => {
        for (let i = 0; i < paths.length; i += EXIF_CHUNK_SIZE) {
          if (!isCurrent()) return;

          const chunk = paths.slice(i, i + EXIF_CHUNK_SIZE);
          try {
            const chunkExif = await readListedExif(chunk, { readOnly, background: true, ...snapshotArgs });
            if (!isCurrent()) return;
            addListedExif(chunkExif, isCurrent);
            await new Promise((resolve) => setTimeout(resolve, 50));
          } catch (err) {
            console.error('Failed to read EXIF chunk:', err);
          }
        }
        if (isCurrent()) showListedExif();
      };
      fetchExifInChunks();
    }, 500);
  }
};

// Culling draws its own previews, so browsing it does not need the photo loaded in the editor session.
const isCullingBrowse = () =>
  useUIStore.getState().activeView === 'library' &&
  useSettingsStore.getState().appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull;

export function useAppNavigation({ clearThumbnailQueue = clearCatalogThumbnailQueue, refs }: AppNavigationProps) {
  const {
    transformWrapperRef,
    preloadedDataRef,
    cachedEditStateRef,
    selectedImagePathRef,
    isBackendReadyRef,
    latestRenderedJobIdRef,
    previewJobIdRef,
    currentResRef,
    prevAdjustmentsRef,
  } = refs;

  const goHome = useCallback(() => {
    const rapidRoomHomeState = rapidRoom.leaveHome();
    enterLibrary();
    useLibraryStore.getState().setLibrary({
      rootPaths: [],
      ...rapidRoomHomeState,
      currentFolderPath: null,
      offlineFolder: null,
      activeAlbumId: null,
      smartAlbumError: null,
      imageList: [],
      imageRatings: {},
      folderTrees: [],
      multiSelectedPaths: [],
      libraryActivePath: null,
      expandedFolders: new Set(),
    });
    useUIStore.getState().setUI({ isLibraryExportPanelVisible: false });
  }, []);

  const handleGoHome = useCallback(() => {
    return confirmProjectLeave().then((confirmed) => {
      if (confirmed) goHome();
    });
  }, [goHome]);

  const resetEditorView = useCallback(() => {
    transformWrapperRef.current?.resetTransform(0);
    useEditorStore.getState().setEditor({
      zoom: 1,
      showOriginal: false,
      previewOverride: null,
    });
  }, [refs]);

  const backToLibrary = useCallback(() => {
    rapidRoom.invalidateExternalOpens();
    const projectPath = enterLibrary();
    const { selectedImage } = useEditorStore.getState();
    const { setLibrary } = useLibraryStore.getState();
    const { setUI } = useUIStore.getState();

    if (!useEditorStore.getState().softProof && !projectPath && selectedImage?.path && cachedEditStateRef.current) {
      globalImageCache.set(selectedImage.path, cachedEditStateRef.current);
    }
    resetEditorView();

    flushEditorDraft();
    debouncedSetHistory.flush();

    const lastActivePath = projectPath ?? selectedImage?.path ?? failedPhotoPath();
    const isStillVisible =
      lastActivePath !== null && computeCurrentSortedLibrary().some((img) => img.path === lastActivePath);

    if (isStillVisible) {
      setLibrary({ libraryActivePath: lastActivePath });
    } else if (!projectPath) {
      clearLibrarySelection();
    }
    setUI({ activeView: 'library', slideDirection: 1 });
    if (isClassicPreset(useSettingsStore.getState().appSettings?.workspacePreset)) {
      useUIStore.getState().setPanel(Panel.Adjustments);
    }
  }, [refs, resetEditorView]);

  const handleOpenCommunity = useCallback(() => {
    if (useUIStore.getState().activeView === 'editor') resetEditorView();
    useUIStore.getState().setUI({ activeView: 'community' });
  }, [resetEditorView]);

  const handleBackToLibrary = useCallback(() => {
    return confirmProjectLeave().then((confirmed) => {
      if (confirmed) backToLibrary();
    });
  }, [backToLibrary]);

  const handleImageSelect = useCallback(
    async (path: string, openInEditor: boolean = true) => {
      if (isOfflineBrowsing()) {
        if (openInEditor) {
          guardOfflineCommand(Invokes.LoadImage);
        } else {
          useLibraryStore.getState().setLibrary({
            libraryActivePath: path,
            multiSelectedPaths: [path],
            selectionAnchorPath: path,
          });
        }
        return;
      }
      if (openInEditor && findImage(useLibraryStore.getState().imageList, path)?.is_offline) {
        toast.info(i18n.t('library.navigator.fileOffline'));
        return;
      }
      if (routeLibraryOpen(path, openInEditor)) return;
      rapidRoom.invalidateExternalOpens();
      const { selectedImage, resetHistory, stashHistory, setEditor } = useEditorStore.getState();
      const { setLibrary } = useLibraryStore.getState();
      const { setUI } = useUIStore.getState();
      const wasEditorVisible = useUIStore.getState().activeView === 'editor';

      if (openInEditor) {
        setUI({ activeView: 'editor' });
        if (isClassicPreset(useSettingsStore.getState().appSettings?.workspacePreset)) {
          useUIStore.getState().setPanel(Panel.Adjustments);
        }
      }

      const generation = rapidRoom.beginImageSelection(path, wasEditorVisible);

      if (selectedImage?.path === path) return;

      flushEditorDraft();
      debouncedSetHistory.flush();

      if (!useEditorStore.getState().softProof && selectedImage?.path && cachedEditStateRef.current) {
        globalImageCache.set(selectedImage.path, cachedEditStateRef.current);
      }

      // Culling draws its own previews, so a photo it browses past is not opened in the editor session.
      // That would run load_image and the editor setup for every arrow press. Opening one for editing still loads it.
      if (!openInEditor && isCullingBrowse()) {
        if (selectedImage) {
          stashHistory();
          setEditor({ wgpuPhase: 'hidden' });
          clearOpenEditorImage();
          setLibrary({ isViewLoading: false });
        }
        return;
      }

      const cachedThumb = useProcessStore.getState().thumbnails[path];
      const cachedMedium = useProcessStore.getState().mediumThumbnails[path] || cachedThumb;

      const cached = globalImageCache.get(path);
      const isFrontendCached = cached !== undefined && Boolean(cached.selectedImage?.isReady);
      const canKeepWgpuLive =
        useSettingsStore.getState().appSettings?.useWgpuRenderer !== false &&
        wasEditorVisible &&
        useEditorStore.getState().wgpuPhase === 'live';
      const isCachedInBackend = canKeepWgpuLive
        ? await invoke<boolean>('is_image_cached', { path }).catch(() => false)
        : false;

      // A cached selection can await the backend while later arrow presses overtake it.
      if (!rapidRoom.isImageSelectionCurrent(generation)) return;
      const { zoomRequest, isCurrentSelection } = rapidRoom.commitImageSelection(generation, path);

      const keepWgpuLive = canKeepWgpuLive && isCachedInBackend && useEditorStore.getState().wgpuPhase === 'live';

      if (!keepWgpuLive) {
        await decodeImage((isFrontendCached && cached?.finalPreviewUrl) || cachedMedium);
        if (!rapidRoom.isImageSelectionCurrent(generation)) return;
        setEditor({ wgpuPhase: 'hidden' });
      }

      // Flush again immediately before replacing the outgoing photo in case an edit landed
      // during the async cache check or preview decode.
      flushEditorDraft();
      debouncedSetHistory.flush();
      const outgoing = useEditorStore.getState().selectedImage;
      if (outgoing?.path && cachedEditStateRef.current) {
        globalImageCache.set(outgoing.path, {
          ...cachedEditStateRef.current,
          adjustments: useEditorStore.getState().adjustments,
        });
      }

      stashHistory();
      selectedImagePathRef.current = path;

      setEditor({
        showOriginal: false,
        activeMaskId: null,
        activeMaskContainerId: null,
        activeAiPatchContainerId: null,
        activeAiSubMaskId: null,
        ...canvasToolState(),
        activeRelightLightId: null,
        previewOverride: null,
      });

      setUI({
        isLibraryExportPanelVisible: false,
        compactEditorPanelHeightOverride: null,
      });

      if (isFrontendCached && cached) {
        setEditor({
          zoomRequest,
          selectedImage: {
            ...cached.selectedImage,
            loadGeneration: undefined,
            thumbnailUrl: cachedMedium || cached.selectedImage.thumbnailUrl,
          },
          originalSize: cached.originalSize,
          histogram: cached.histogram,
          waveform: cached.waveform,
          finalPreviewUrl: useEditorStore.getState().softProof ? null : cached.finalPreviewUrl,
          uncroppedAdjustedPreviewUrl: useEditorStore.getState().softProof ? null : cached.uncroppedPreviewUrl,
        });

        let cacheUnverified = true;
        markEditorDraftLoaded(path, cached.adjustments);
        resetHistory(cached.adjustments, path);
        void loadSavedHistory(path, { catalogBase: cached.adjustments, unverifiedCache: () => cacheUnverified });
        prevAdjustmentsRef.current = { path, adjustments: cached.adjustments };

        setLibrary({ isViewLoading: false });

        latestRenderedJobIdRef.current = previewJobIdRef.current;
        isBackendReadyRef.current = false;
        currentResRef.current = Infinity;

        loadImage<LoadedImageResult>(path)
          .then((_result) => {
            if (!isCurrentSelection()) return;
            isBackendReadyRef.current = true;
            currentResRef.current = 0;
            setEditor((state) => {
              if (state.selectedImage?.path !== path) return state;
              return {
                originalSize: { width: _result.width, height: _result.height },
                selectedImage: {
                  ...state.selectedImage,
                  loadGeneration: _result.load_generation,
                },
              };
            });
            notifyEmbeddedPreview(_result);
          })
          .catch((err: unknown) => {
            if (!isCurrentSelection() || String(err).includes('cancelled')) return;
            console.error('Background load_image failed on cache hit:', err);
            isBackendReadyRef.current = true;
            currentResRef.current = 0;
            // Open it from the file again: that shows why, and closes the photo if it still can't be read.
            // After a rename, it is opened under its new name instead.
            void waitForNewName(path).then(() => {
              if (!isCurrentSelection() || !isEditorDraftSaved(path)) return;
              setEditor((state) =>
                state.selectedImage?.path === path
                  ? { selectedImage: { ...state.selectedImage, isReady: false } }
                  : state,
              );
            });
          });

        void waitForPendingEditorSaves()
          .then(() => waitForPhotoWrites())
          .then(() =>
            isCurrentSelection()
              ? readSavedPhoto(path, () => invoke<LoadedImageMetadata>(Invokes.LoadMetadata, { path }))
              : undefined,
          )
          .then((metadata) => {
            if (!metadata || !isCurrentSelection()) return;
            const freshAdjustments = adjustmentsFromMetadata(metadata.adjustments);
            const cacheMatchesDisk = sameAdjustmentValue(cached.adjustments, freshAdjustments);
            cacheUnverified = !cacheMatchesDisk;
            if (
              !useEditorStore.getState().isSliderDragging &&
              useEditorStore.getState().adjustments === cached.adjustments &&
              // Not an edit that was saved and undone meanwhile.
              isEditorDraftSaved(path) &&
              !cacheMatchesDisk
            ) {
              markEditorDraftLoaded(path, freshAdjustments);
              resetHistory(freshAdjustments, path);
              void loadSavedHistory(path, { catalogBase: freshAdjustments });
              prevAdjustmentsRef.current = { path, adjustments: freshAdjustments };
              globalImageCache.set(path, { ...cached, adjustments: freshAdjustments });
            } else if (cacheMatchesDisk && hasDeferredCacheHistoryMismatch(path)) {
              void loadSavedHistory(path, { catalogBase: cached.adjustments });
            }
          })
          .catch((err) => console.error('Failed background metadata sync on cache hit:', err));

        return;
      }

      isBackendReadyRef.current = true;

      const imageFile = useLibraryStore.getState().imageList.find((img) => img.path === path);
      setEditor({
        zoomRequest,
        selectedImage: {
          exif: null,
          group_id: imageFile?.group_id ?? null,
          height: 0,
          isRaw: false,
          isReady: false,
          metadata: null,
          path,
          thumbnailUrl: cachedMedium,
          width: 0,
        },
        originalSize: { width: 0, height: 0 },
        histogram: null,
        waveform: null,
        uncroppedAdjustedPreviewUrl: null,
      });

      setLibrary({ isViewLoading: true });

      setEditor((state) => {
        const prev = state.finalPreviewUrl;
        if (prev?.startsWith('blob:') && !globalImageCache.isProtected(prev)) {
          setTimeout(() => {
            if (!globalImageCache.isProtected(prev)) {
              URL.revokeObjectURL(prev);
            }
          }, 250);
        }
        return { finalPreviewUrl: null };
      });

      setEditor((state) => {
        if (state.interactivePatch?.url) URL.revokeObjectURL(state.interactivePatch.url);
        return { interactivePatch: null };
      });
    },
    [refs],
  );

  // Switching from culling to another library display mode loads the active photo into the editor session,
  // as selecting it there would have.
  const inCulling = useSettingsStore((state) => state.appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull);
  const wasInCulling = useRef(inCulling);
  useEffect(() => {
    const was = wasInCulling.current;
    wasInCulling.current = inCulling;
    if (!was || inCulling || useUIStore.getState().activeView !== 'library') return;
    const { libraryActivePath } = useLibraryStore.getState();
    if (libraryActivePath && useEditorStore.getState().selectedImage?.path !== libraryActivePath) {
      void handleImageSelect(libraryActivePath, false);
    }
  }, [inCulling, handleImageSelect]);

  const handleSelectSubfolder = useCallback(
    async (
      path: string | null,
      isNewRoot = false,
      preloadedImages?: FolderListing | ImageFile[],
      expandParents = true,
      preserveEditor = false,
      skipHistory = false,
    ) => {
      if (!preserveEditor && !(await confirmProjectLeave())) return;
      const libraryGeneration = rapidRoom.invalidateLibraryAndExternal();
      const isCurrentRequest = () => rapidRoom.isCurrentLibraryContext(libraryGeneration);
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      const { pinnedFolders } = appSettings || { pinnedFolders: [] };
      const { setLibrary, sortCriteria, navHistory, navIndex } = useLibraryStore.getState();
      const { setUI } = useUIStore.getState();
      const { selectedImage, resetHistory, stashHistory, setEditor } = useEditorStore.getState();
      const libraryViewMode = appSettings?.libraryViewMode;

      if (!skipHistory && path) {
        useLibraryStore.getState().pushNavHistory({ type: 'folder', path });
      }

      const projectPath = preserveEditor ? null : enterLibrary();
      // A refresh (Retry) of a folder shown offline keeps its guards and banner until a live
      // listing has actually arrived; the snapshot rows stay on screen meanwhile.
      const previousOffline = useLibraryStore.getState().offlineFolder;
      const keptOffline = preserveEditor && previousOffline?.path === path ? previousOffline : null;

      if (!preserveEditor) {
        clearThumbnailQueue();
        setLibrary({
          isViewLoading: true,
          activeAlbumId: null,
          offlineFolder: null,
          smartAlbumError: null,
          smartAlbumGrouping: null,
          libraryScrollTop: skipHistory ? (navHistory[navIndex].scrollTop ?? 0) : 0,
        });
        useProcessStore.getState().setProcess({ thumbnails: {}, mediumThumbnails: {} });
        globalImageCache.clear();
        if (useUIStore.getState().activeView === 'editor') resetEditorView();
        setUI({ activeView: 'library' });
      } else {
        setLibrary({
          isViewLoading: true,
          activeAlbumId: null,
          offlineFolder: keptOffline,
          smartAlbumError: null,
          smartAlbumGrouping: null,
        });
      }

      try {
        const { rootPaths, expandedFolders: currentExpandedFolders } = useLibraryStore.getState();
        let newExpandedFolders = new Set(currentExpandedFolders);

        if (isNewRoot && path) {
          newExpandedFolders = new Set([path]);
          if (appSettings) {
            handleSettingsChange({ ...appSettings, lastRootPath: path });
          }
        } else if (path && expandParents) {
          const allRoots = [...(rootPaths || []), ...(pinnedFolders || [])].filter(Boolean) as string[];
          const isInsideRoot = (r: string) =>
            path === r || (path.startsWith(r) && (/[\\/]$/.test(r) || ['/', '\\'].includes(path[r.length])));
          const relevantRoot = allRoots
            .filter(isInsideRoot)
            .reduce<string | undefined>((best, r) => (!best || r.length > best.length ? r : best), undefined);

          if (relevantRoot) {
            const separator = path.includes('/') ? '/' : '\\';
            const parentSeparatorIndex = path.lastIndexOf(separator);

            if (parentSeparatorIndex > -1 && path.length > relevantRoot.length) {
              let current = path.substring(0, parentSeparatorIndex);
              while (current && current.length >= relevantRoot.length) {
                newExpandedFolders.add(current);
                const nextParentIndex = current.lastIndexOf(separator);
                if (nextParentIndex === -1 || current === relevantRoot) break;
                current = current.substring(0, nextParentIndex);
              }
            }
            newExpandedFolders.add(relevantRoot);
          }
        }

        setLibrary({
          currentFolderPath: path,
          offlineFolder: keptOffline,
          expandedFolders: newExpandedFolders,
          ...(preserveEditor ? {} : { imageList: [], multiSelectedPaths: [], libraryActivePath: null }),
        });

        const outermostOpened = isNewRoot
          ? null
          : [...newExpandedFolders]
              .filter((folder) => !currentExpandedFolders.has(folder))
              .reduce<string | null>((best, folder) => (!best || folder.length < best.length ? folder : best), null);
        if (outermostOpened) loadFolderChildren(outermostOpened).catch(console.error);

        if (!preserveEditor && !projectPath && selectedImage) {
          flushEditorDraft();
          stashHistory();
          setEditor({ selectedImage: null, finalPreviewUrl: null, uncroppedAdjustedPreviewUrl: null, histogram: null });
          setEditor({ adjustments: INITIAL_ADJUSTMENTS });
          resetHistory(INITIAL_ADJUSTMENTS, null);
        }

        const command =
          libraryViewMode === LibraryViewMode.Recursive ? Invokes.ListImagesRecursive : Invokes.ListImagesInDir;

        let listing: FolderListing;
        const listedAt = performance.now();
        if (preloadedImages) {
          listing = normalizeFolderListing(preloadedImages);
        } else {
          listing = normalizeFolderListing(
            await invoke<FolderListing | ImageFile[]>(command, { path, allowPending: true }),
          );
          if (!isCurrentRequest() || useLibraryStore.getState().currentFolderPath !== path) return;
        }
        const files = keepLibraryMetadataWrites(listing.images, listedAt);
        if (keptOffline && !listing.offline) {
          // Back online: thumbnails marked as handled from the cache must be requested again,
          // and files replaced while offline need fresh ones.
          clearThumbnailQueue();
          useProcessStore.getState().setProcess({ thumbnails: {}, mediumThumbnails: {} });
          globalImageCache.clear();
        }
        setLibrary({
          offlineFolder:
            listing.offline && path ? { path, snapshotAt: listing.snapshotAt, truncated: listing.truncated } : null,
          ...(listing.offline ? { similaritySearch: null } : {}),
        });

        const initialRatings: Record<string, number> = {};
        files.forEach((f) => {
          if (f.rating) initialRatings[f.path] = f.rating;
        });
        setLibrary({ imageRatings: initialRatings });

        await loadExifForImages(listing.images, listedAt, path, sortCriteria.key, setLibrary, isCurrentRequest);

        if (!preserveEditor && !listing.offline && isCurrentRequest() && rapidRoom.mayIndexFolder()) {
          invoke(Invokes.StartBackgroundIndexing, { folderPath: path }).catch((err) => {
            console.error('Failed to start background indexing:', err);
          });
        }
      } catch (err) {
        if (!isCurrentRequest()) return;
        console.error('Failed to load folder contents:', err);
        toast.error('Failed to load images from the selected folder.');
      } finally {
        if (isCurrentRequest() && useLibraryStore.getState().currentFolderPath === path) {
          useLibraryStore.getState().setLibrary({ isViewLoading: false });
        }
      }
    },
    [refs, resetEditorView],
  );

  const handleSelectAlbum = useCallback(
    async (
      albumId: string,
      albumName: string,
      imagePaths: string[],
      preserveEditor = false,
      skipHistory = false,
      readOnly = false,
      expectedCardRoot?: string | null,
      preserveSmartAlbumRules = false,
    ) => {
      if (!preserveEditor && !(await confirmProjectLeave())) return;
      const libraryGeneration = rapidRoom.invalidateLibraryAndExternal();
      const { setLibrary, albumTree, navHistory, navIndex } = useLibraryStore.getState();
      const { setUI } = useUIStore.getState();
      const album = findAlbumItem(albumTree, albumId);
      const isSmartAlbum = album?.type === 'smart';
      const smartRules = isSmartAlbum ? parseSmartAlbumRules(album.rules) : null;

      if (!skipHistory) {
        useLibraryStore.getState().pushNavHistory({ type: 'album', path: albumId, albumName, images: imagePaths });
      }

      if (!preserveEditor) {
        enterLibrary();
        clearThumbnailQueue();
        setLibrary({ libraryScrollTop: skipHistory ? (navHistory[navIndex].scrollTop ?? 0) : 0, imageList: [] });
        globalImageCache.clear();
        if (useUIStore.getState().activeView === 'editor') resetEditorView();
        setUI({ activeView: 'library' });
      }

      const albumFolderPath = `Album: ${albumName}`;
      const isCurrentAlbum = () =>
        rapidRoom.isCurrentLibraryContext(libraryGeneration) &&
        rapidRoom.isCurrentAlbumContext(albumFolderPath, albumId, expectedCardRoot);

      if (smartRules && !preserveSmartAlbumRules) applySmartAlbumRules(smartRules);
      setLibrary({
        isViewLoading: true,
        currentFolderPath: albumFolderPath,
        offlineFolder: null,
        activeAlbumId: albumId,
        smartAlbumError: null,
        ...(isSmartAlbum ? { imageList: [], imageRatings: {}, exifByPath: {} } : { smartAlbumGrouping: null }),
      });

      if (isSmartAlbum && !smartRules) {
        setLibrary({ isViewLoading: false, smartAlbumError: 'unsupportedVersion', smartAlbumGrouping: null });
        return false;
      }

      try {
        const view = libraryViewFor(albumId);
        const listedAt = performance.now();
        const listed: ImageFile[] = smartRules
          ? await invoke(Invokes.ListSmartAlbumImages, {
              path: smartRules.scope.path,
              recursive: smartRules.scope.recursive !== false,
            })
          : isImmichAlbumId(albumId)
            ? await getImmichAlbumImages(albumId)
            : view && !readOnly
              ? await invoke(Invokes.LibraryList, { view })
              : await invoke(Invokes.GetAlbumImages, { paths: imagePaths, readOnly });
        if (!isCurrentAlbum()) return true;
        const files = keepLibraryMetadataWrites(listed, listedAt);

        if (!smartRules && imagePaths.length > 0 && files.length === 0) {
          toast.warning(i18n.t('contextMenus.toasts.albumFilesUnreachable'));
        }

        const initialRatings: Record<string, number> = {};
        files.forEach((f) => {
          if (f.rating) initialRatings[f.path] = f.rating;
        });

        setLibrary({
          imageRatings: initialRatings,
          ...(preserveEditor ? {} : { multiSelectedPaths: [], libraryActivePath: null }),
        });

        const sortKey = useLibraryStore.getState().sortCriteria.key;
        await loadExifForImages(listed, listedAt, albumFolderPath, sortKey, setLibrary, isCurrentAlbum, readOnly);
        return true;
      } catch (err) {
        console.error('Failed to load album images:', err);
        if (smartRules) {
          if (isCurrentAlbum()) {
            setLibrary({ imageList: [], imageRatings: {}, exifByPath: {}, smartAlbumError: 'folderUnavailable' });
          }
        } else if (isImmichAlbumId(albumId)) {
          toast.error(i18n.t('immich.toasts.albumFailed', { error: errorReason(err) }));
        } else {
          toast.error(`Failed to load album: ${err}`);
        }
        return false;
      } finally {
        if (isCurrentAlbum()) {
          setLibrary({ isViewLoading: false });
        }
      }
    },
    [resetEditorView],
  );

  const getRapidRoomActions = useCallback(
    () => ({ handleImageSelect, handleSelectSubfolder, handleSelectAlbum, handleGoHome, loadExifForImages }),
    [handleImageSelect, handleSelectSubfolder, handleSelectAlbum, handleGoHome],
  );

  const rapidRoom = useRapidRoomNavigation({
    refs: { transformWrapperRef, selectedImagePathRef },
    getActions: getRapidRoomActions,
  });

  const revisit = useCallback(
    (targetIndex: number) => {
      const { navHistory, albumTree, moveNavHistory } = useLibraryStore.getState();
      const target = navHistory[targetIndex];
      if (!target) return;
      moveNavHistory(targetIndex);

      if (target.type === 'folder') {
        handleSelectSubfolder(target.path, false, undefined, true, false, true);
      } else {
        const album = findAlbumItem(albumTree, target.path);
        const images = album?.type === 'album' ? album.images : (reviewPaths(target.path) ?? target.images ?? []);
        handleSelectAlbum(target.path, album?.name ?? target.albumName!, images, false, true);
      }
    },
    [handleSelectSubfolder, handleSelectAlbum],
  );

  const handleNavBack = useCallback(async () => revisit(useLibraryStore.getState().navIndex - 1), [revisit]);

  const handleNavForward = useCallback(async () => revisit(useLibraryStore.getState().navIndex + 1), [revisit]);

  const handleOpenContainingFolder = useCallback(
    async (filePath: string) => {
      const folderPath = await dirname(filePath);
      if (!folderPath || useLibraryStore.getState().currentFolderPath === folderPath) return;
      await handleSelectSubfolder(folderPath, false, undefined, true, true);
    },
    [handleSelectSubfolder],
  );

  const handleOpenFolder = useCallback(async () => {
    const isAndroid = useSettingsStore.getState().osPlatform === 'android';

    try {
      let selectedPath = '';
      if (isAndroid) {
        selectedPath = await invoke<string>(Invokes.GetOrCreateInternalLibraryRoot);
      } else {
        const selected = await open({ directory: true, multiple: false, defaultPath: await homeDir() });
        if (typeof selected === 'string') {
          selectedPath = selected;
        }
      }

      if (selectedPath) {
        await rapidRoom.leaveCardModeIfBrowsing();
        if (!(await addFolderToLibrary(selectedPath, false))) return;
        const { appSettings, handleSettingsChange } = useSettingsStore.getState();
        const { rootPaths, setLibrary } = useLibraryStore.getState();
        if (!rootPaths.includes(selectedPath)) {
          const newRootPaths = [...rootPaths, selectedPath];
          setLibrary({ rootPaths: newRootPaths });

          if (appSettings) {
            handleSettingsChange({ ...appSettings, rootFolders: newRootPaths });
          }

          setLibrary({ isTreeLoading: true });
          try {
            const newTree = await invoke<FolderNode>(Invokes.GetFolderTree, {
              path: selectedPath,
              expandedFolders: [selectedPath],
              showImageCounts:
                appSettings?.enableFolderImageCounts || appSettings?.folderTreeSort?.key === 'imageCount',
            });
            setLibrary((state) => ({
              folderTrees: [...state.folderTrees.filter((tree) => !samePath(tree.path, selectedPath)), newTree],
            }));
          } catch (e) {
            toast.error(`Failed to load folder tree: ${e}`);
          } finally {
            setLibrary({ isTreeLoading: false });
          }
        }
        await handleSelectSubfolder(selectedPath, true);
      }
    } catch (err) {
      console.error(isAndroid ? 'Failed to open Android library root:' : 'Failed to open directory dialog:', err);
      toast.error(isAndroid ? 'Failed to open library.' : 'Failed to open folder selection dialog.');
    }
  }, [handleSelectSubfolder]);

  const handleContinueSession = () => {
    const restore = async () => {
      const { appSettings } = useSettingsStore.getState();
      const { setLibrary } = useLibraryStore.getState();

      const rootFolders = appSettings?.rootFolders?.length
        ? appSettings.rootFolders
        : appSettings?.lastRootPath
          ? [appSettings.lastRootPath]
          : [];

      if (rootFolders.length === 0) return;

      await rapidRoom.beginSessionRestore();

      const folderState = appSettings?.lastFolderState;
      const pathToSelect = folderState?.currentFolderPath || rootFolders[0];

      setLibrary({ rootPaths: rootFolders });

      if (folderState?.expandedFolders) {
        const newExpandedFolders = new Set<string>(folderState.expandedFolders);
        setLibrary({ expandedFolders: newExpandedFolders });
      } else {
        setLibrary({ expandedFolders: new Set(rootFolders) });
      }

      setLibrary({ isTreeLoading: true });
      try {
        let treesData: FolderNode[];
        const preloadedData = preloadedDataRef.current;
        if (preloadedData?.rootPaths?.join() === rootFolders.join() && preloadedData.trees) {
          treesData = await preloadedData.trees;
          preloadedData.trees = undefined;
        } else {
          const expandedArr = folderState?.expandedFolders
            ? Array.from(new Set(folderState.expandedFolders))
            : rootFolders;
          treesData = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
            paths: rootFolders,
            expandedFolders: expandedArr,
            showImageCounts: appSettings?.enableFolderImageCounts || appSettings?.folderTreeSort?.key === 'imageCount',
          });
        }
        setLibrary({ folderTrees: treesData });
      } catch (err) {
        console.error('Failed to restore folder trees:', err);
      } finally {
        setLibrary({ isTreeLoading: false });
      }

      let preloadedImages: FolderListing | ImageFile[] | undefined = undefined;
      const preloadedData = preloadedDataRef.current;
      if (preloadedData && preloadedData.currentPath === pathToSelect && preloadedData.images) {
        try {
          preloadedImages = await preloadedData.images;
          preloadedData.images = undefined;
        } catch (e) {
          console.error('Failed to retrieve preloaded images', e);
        }
      }

      if (pathToSelect && pathToSelect.startsWith('Album: ')) {
        const activeAlbumId = folderState?.activeAlbumId;
        if (activeAlbumId) {
          try {
            const albumTree = await loadAlbumTree();

            const album = findAlbumItem(albumTree, activeAlbumId);
            if (album) {
              await handleSelectAlbum(album.id, album.name, album.type === 'album' ? album.images : []);
            } else if (
              !(isImmichAlbumId(activeAlbumId) || isLibraryViewId(activeAlbumId)) ||
              !(await handleSelectAlbum(activeAlbumId, pathToSelect.slice('Album: '.length), []))
            ) {
              await handleSelectSubfolder(rootFolders[0], false, undefined, false);
            }
          } catch (e) {
            console.error('Failed to restore album session:', e);
            await handleSelectSubfolder(rootFolders[0], false, undefined, false);
          }
        } else {
          await handleSelectSubfolder(rootFolders[0], false, undefined, false);
        }
      } else {
        await handleSelectSubfolder(pathToSelect, false, preloadedImages, false);
      }
    };

    restore().catch((err) => {
      console.error('Failed to restore session:', err);
      toast.error('Failed to restore session. A folder may have been moved or deleted.');
      handleGoHome();
      useLibraryStore.getState().setLibrary({ isTreeLoading: false });
    });
  };

  return {
    handleGoHome,
    handleBackToLibrary,
    handleOpenCommunity,
    handleImageSelect,
    handleOpenImage: rapidRoom.handleOpenImage,
    handleSelectSubfolder,
    handleSelectAlbum,
    handleOpenFolder,
    handleOpenContainingFolder,
    handleNavBack,
    handleNavForward,
    handleBrowseCard: rapidRoom.handleBrowseCard,
    handleContinueSession,
    externalOpenGenerationRef: rapidRoom.externalOpenGenerationRef,
  };
}
