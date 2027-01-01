// RapidRoom-only navigation glue: Card mode entry and teardown, external /
// multi-file opens and the generation guards that keep out-of-order async
// opens and selections from committing stale library state.
//
// Extracted from useAppNavigation.ts (glue plan #512, item 15) so upstream's
// hot navigation hook only keeps one-line calls here. Behaviour is unchanged.
import { useCallback, useRef, type RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { dirname, resolve } from '@tauri-apps/api/path';
import { open } from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { Invokes } from '../types/invokes';
import { LibraryViewMode } from '../types/settings';
import type { FolderListing, FolderNode, ImageFile } from '../types/library';
import { CARD_OPENED_ALBUM_ID, isPathInCardRoot } from '../utils/cardMode';
import { normalizeFolderListing } from '../utils/folderListing';
import { keepLibraryMetadataWrites } from '../utils/libraryMetadataWrites';

interface RapidRoomTransformWrapper {
  getZoomIntent?(): number | null;
  resetTransform(duration?: number): void;
}

type LibraryState = ReturnType<typeof useLibraryStore.getState>;
type SetLibrary = LibraryState['setLibrary'];

type RapidRoomLoadExifFn = (
  listed: ImageFile[],
  listedAt: number,
  expectedFolderPath: string | null,
  sortKey: string,
  setLibrary: SetLibrary,
  canCommit?: () => boolean,
  readOnly?: boolean,
) => Promise<void>;

type RapidRoomSelectSubfolderFn = (
  path: string | null,
  isNewRoot?: boolean,
  preloadedImages?: FolderListing | ImageFile[],
  expandParents?: boolean,
  preserveEditor?: boolean,
  skipHistory?: boolean,
) => Promise<void>;

type RapidRoomSelectAlbumFn = (
  albumId: string,
  albumName: string,
  imagePaths: string[],
  preserveEditor?: boolean,
  skipHistory?: boolean,
  readOnly?: boolean,
  expectedCardRoot?: string | null,
) => Promise<boolean | undefined>;

interface RapidRoomNavigationActions {
  handleImageSelect: (path: string, openInEditor?: boolean) => Promise<void>;
  handleSelectSubfolder: RapidRoomSelectSubfolderFn;
  handleSelectAlbum: RapidRoomSelectAlbumFn;
  handleGoHome: () => void;
  loadExifForImages: RapidRoomLoadExifFn;
}

export interface UseRapidRoomNavigationParams {
  refs: {
    transformWrapperRef: RefObject<RapidRoomTransformWrapper | null>;
    selectedImagePathRef: RefObject<string | null>;
  };
  getActions: () => RapidRoomNavigationActions;
}

let requestedPhoto: string | null = null;
let isRequestedInEditor = false;
/** The photo clicked last. The editor shows it once its preview is decoded. */
export const requestedImagePath = () => requestedPhoto;
/** Whether the editor was on the screen when that photo was chosen, and not the Library. */
export const wasRequestedInEditor = () => isRequestedInEditor;

export const mergeExifChunkIntoLibrary = (state: LibraryState, chunkExif: Record<string, Record<string, string>>) => ({
  exifByPath: { ...state.exifByPath, ...chunkExif },
});

export function useRapidRoomNavigation({ refs, getActions }: UseRapidRoomNavigationParams) {
  const { transformWrapperRef, selectedImagePathRef } = refs;

  const externalOpenGenerationRef = useRef(0);
  const libraryContextGenerationRef = useRef(0);
  const imageSelectionGenerationRef = useRef(0);
  const committedImageGenerationRef = useRef(0);

  const invalidateExternalOpens = useCallback(() => {
    externalOpenGenerationRef.current += 1;
  }, []);

  const invalidateLibraryAndExternal = useCallback(() => {
    libraryContextGenerationRef.current += 1;
    externalOpenGenerationRef.current += 1;
    return libraryContextGenerationRef.current;
  }, []);

  const isCurrentLibraryContext = useCallback(
    (generation: number) => generation === libraryContextGenerationRef.current,
    [],
  );

  // goHome: bump both guards, leave Card mode and add the Card reset to the
  // library state the caller is about to write.
  const leaveHome = useCallback(() => {
    libraryContextGenerationRef.current += 1;
    externalOpenGenerationRef.current += 1;
    void invoke(Invokes.SetCardBrowseRoot, { path: null });
    return { cardBrowseRoot: null };
  }, []);

  // Keyboard navigation follows the requested photo even while its cache lookup awaits.
  const beginImageSelection = useCallback((path: string, inEditor = false) => {
    const generation = ++imageSelectionGenerationRef.current;
    requestedPhoto = path;
    isRequestedInEditor = inEditor;
    const { setLibrary, multiSelectedPaths } = useLibraryStore.getState();
    const newMultiSelectedPaths = multiSelectedPaths.includes(path) ? multiSelectedPaths : [path];
    setLibrary({
      multiSelectedPaths: newMultiSelectedPaths,
      libraryActivePath: path,
      selectionAnchorPath: path,
    });
    return generation;
  }, []);

  const isImageSelectionCurrent = useCallback(
    (generation: number) => generation === imageSelectionGenerationRef.current,
    [],
  );

  // A cached selection can await the backend while later arrow presses overtake it.
  const commitImageSelection = useCallback(
    (generation: number, path: string) => {
      const pendingZoom = useEditorStore.getState().zoomRequest;
      const currentPath = useEditorStore.getState().selectedImage?.path;
      const percent =
        pendingZoom && pendingZoom.imagePath === currentPath
          ? pendingZoom.percent
          : (transformWrapperRef.current?.getZoomIntent?.() ?? null);
      const zoomRequest = { imagePath: path, percent, resetPosition: true };
      committedImageGenerationRef.current = generation;
      const isCurrentSelection = () =>
        committedImageGenerationRef.current === generation && selectedImagePathRef.current === path;
      return { zoomRequest, isCurrentSelection };
    },
    [transformWrapperRef, selectedImagePathRef],
  );

  const mayIndexFolder = useCallback(() => !useLibraryStore.getState().cardBrowseRoot, []);

  const isCurrentAlbumContext = useCallback(
    (albumFolderPath: string, albumId: string, expectedCardRoot?: string | null) => {
      const { currentFolderPath, activeAlbumId, cardBrowseRoot } = useLibraryStore.getState();
      return (
        currentFolderPath === albumFolderPath &&
        activeAlbumId === albumId &&
        (expectedCardRoot === undefined || cardBrowseRoot === expectedCardRoot)
      );
    },
    [],
  );

  // OS/CLI and MCP opens can arrive before Continue Session has loaded any library.
  // Internal clicks/arrows keep their existing album, recursive view and selection semantics.
  const handleOpenImage = useCallback(
    async (inputPath: string, openInEditor = true) => {
      const { handleImageSelect, loadExifForImages } = getActions();
      const generation = ++externalOpenGenerationRef.current;
      const current = () => generation === externalOpenGenerationRef.current;
      const [inputBase, vcId] = inputPath.split('?vc=');
      if (useSettingsStore.getState().osPlatform === 'android') {
        await handleImageSelect(inputPath, openInEditor);
        return;
      }
      const basePath = await resolve(inputBase);
      if (!current()) return;
      const path = vcId === undefined ? basePath : `${basePath}?vc=${vcId}`;
      const library = useLibraryStore.getState();
      if (library.cardBrowseRoot && !isPathInCardRoot(basePath, library.cardBrowseRoot)) {
        throw new Error('Leave read-only card browsing before opening a photo outside the card.');
      }
      if (library.imageList.some((image) => image.path.split('?vc=')[0] === basePath)) {
        await handleImageSelect(path, openInEditor);
        return;
      }
      const folder = await dirname(basePath);
      if (!current()) return;
      const settings = useSettingsStore.getState().appSettings;
      const command =
        settings?.libraryViewMode === LibraryViewMode.Recursive ? Invokes.ListImagesRecursive : Invokes.ListImagesInDir;
      const listedAt = performance.now();
      const listing = normalizeFolderListing(
        await invoke<FolderListing | ImageFile[]>(command, { path: folder, allowPending: true }),
      );
      if (!current()) return;
      const state = useLibraryStore.getState();
      const needsRoot = !state.rootPaths.some((root) => isPathInCardRoot(folder, root));
      let tree: FolderNode | null = null;
      if (needsRoot) {
        tree = await invoke<FolderNode>(Invokes.GetFolderTree, {
          path: folder,
          expandedFolders: [folder],
          showImageCounts: settings?.enableFolderImageCounts || settings?.folderTreeSort?.key === 'imageCount',
        }).catch(() => null);
        if (!current()) return;
      }
      let committed = false;
      let handedOff = false;
      let contextGeneration = 0;
      const canCommit = () =>
        (!committed || useLibraryStore.getState().currentFolderPath === folder) &&
        (current() || (handedOff && contextGeneration === libraryContextGenerationRef.current));
      const commitLibrary: SetLibrary = (updater) => {
        if (!canCommit()) return;
        if (committed) {
          useLibraryStore.getState().setLibrary(updater);
          return;
        }
        // Commit folder context and its EXIF-sorted filmstrip together, never a half-loaded old request.
        committed = true;
        contextGeneration = ++libraryContextGenerationRef.current;
        useLibraryStore.getState().setLibrary((state) => ({
          currentFolderPath: folder,
          offlineFolder: listing.offline
            ? { path: folder, snapshotAt: listing.snapshotAt, truncated: listing.truncated }
            : null,
          activeAlbumId: null,
          rootPaths: needsRoot ? [...state.rootPaths, folder] : state.rootPaths,
          folderTrees: tree ? [...state.folderTrees, tree] : state.folderTrees,
          expandedFolders: new Set([...state.expandedFolders, folder]),
          imageRatings: Object.fromEntries(
            keepLibraryMetadataWrites(listing.images, listedAt)
              .filter((file) => file.rating !== undefined)
              .map((file) => [file.path, file.rating]),
          ),
          libraryScrollTop: 0,
          ...(typeof updater === 'function' ? updater(state) : updater),
        }));
      };
      // Session context only: an external open does not add a permanent configured root.
      await loadExifForImages(
        listing.images,
        listedAt,
        folder,
        useLibraryStore.getState().sortCriteria.key,
        commitLibrary,
        canCommit,
      );
      if (!current() || useLibraryStore.getState().currentFolderPath !== folder) return;
      // Delayed metadata may continue for this context after selection increments the image generation.
      handedOff = true;
      await handleImageSelect(path, openInEditor);
    },
    [getActions],
  );

  const cardTeardownState = () =>
    useLibraryStore.getState().activeAlbumId === CARD_OPENED_ALBUM_ID
      ? { currentFolderPath: null, activeAlbumId: null, imageList: [], multiSelectedPaths: [], libraryActivePath: null }
      : {};

  // Card mode replaced the library roots with the card, so put the saved roots back.
  const leaveCardMode = useCallback(async () => {
    externalOpenGenerationRef.current += 1;
    const { appSettings } = useSettingsStore.getState();
    const rootFolders: string[] = appSettings?.rootFolders ?? [];
    await invoke(Invokes.SetCardBrowseRoot, { path: null });
    let folderTrees: FolderNode[] = [];
    if (rootFolders.length > 0) {
      folderTrees = await invoke<FolderNode[]>(Invokes.GetPinnedFolderTrees, {
        paths: rootFolders,
        expandedFolders: rootFolders,
        showImageCounts: appSettings?.enableFolderImageCounts || appSettings?.folderTreeSort?.key === 'imageCount',
      }).catch(() => []);
    }
    useLibraryStore.getState().setLibrary({
      ...cardTeardownState(),
      cardBrowseRoot: null,
      rootPaths: rootFolders,
      folderTrees,
      expandedFolders: new Set(rootFolders),
    });
  }, []);

  const leaveCardModeIfBrowsing = useCallback(async () => {
    if (useLibraryStore.getState().cardBrowseRoot) {
      await leaveCardMode();
    }
  }, [leaveCardMode]);

  const handleBrowseCard = useCallback(async () => {
    const { handleSelectSubfolder } = getActions();
    const { osPlatform, appSettings } = useSettingsStore.getState();
    if (osPlatform === 'android') return;

    try {
      const selected = await open({ directory: true, multiple: false });
      if (typeof selected !== 'string' || !selected) return;

      externalOpenGenerationRef.current += 1;
      await invoke(Invokes.SetCardBrowseRoot, { path: selected });
      const newTree = await invoke<FolderNode>(Invokes.GetFolderTree, {
        path: selected,
        expandedFolders: [selected],
        showImageCounts: appSettings?.enableFolderImageCounts || appSettings?.folderTreeSort?.key === 'imageCount',
      });

      useLibraryStore.getState().setLibrary({
        rootPaths: [selected],
        cardBrowseRoot: selected,
        folderTrees: [newTree],
        expandedFolders: new Set([selected]),
      });
      await handleSelectSubfolder(selected, false);
      toast.success(i18n.t('library.cardMode.opened'));
    } catch (err) {
      await invoke(Invokes.SetCardBrowseRoot, { path: null }).catch(() => undefined);
      useLibraryStore.getState().setLibrary({ cardBrowseRoot: null });
      toast.error(i18n.t('library.cardMode.browseFailed', { error: String(err) }));
    }
  }, [getActions]);

  const beginSessionRestore = useCallback(async () => {
    externalOpenGenerationRef.current += 1;
    await invoke(Invokes.SetCardBrowseRoot, { path: null });
    useLibraryStore.getState().setLibrary({ ...cardTeardownState(), cardBrowseRoot: null });
  }, []);

  return {
    externalOpenGenerationRef,
    leaveHome,
    invalidateExternalOpens,
    invalidateLibraryAndExternal,
    isCurrentLibraryContext,
    beginImageSelection,
    isImageSelectionCurrent,
    commitImageSelection,
    mayIndexFolder,
    isCurrentAlbumContext,
    handleOpenImage,
    leaveCardModeIfBrowsing,
    handleBrowseCard,
    beginSessionRestore,
  };
}
