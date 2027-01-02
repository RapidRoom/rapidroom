import {
  OPENED_ALBUM_ID,
  QUICK_ALBUM_ID,
  albumParentId,
  isLibraryViewId,
  isPathsViewId,
  targetAlbumId,
  useNavigatorStore,
} from '../store/useNavigatorStore';
import {
  addFolderToLibrary,
  addToAlbum,
  baseName,
  copyFilesInto,
  copyFolder,
  deleteAlbums,
  isPathWithin,
  moveAlbums,
  moveFiles,
  moveFolder,
  rootContaining,
  isOfflineFolder,
  rescanFolder,
  setTargetAlbum,
  takeFromAlbum,
  removeFromAlbum,
  removeFolderFromLibrary,
  reportLibraryError,
  setAlbumIcon,
} from '../utils/libraryOps';
import { findDuplicates } from '../store/useReviewStore';
import { canMergeHdr, mergeHdrWithLastSettings } from '../store/rapidroomHdrQueue';
import { openHdrBrackets } from '../utils/rapidroom/hdrBracketRequest';
import { canGoToFolder, goToFolder, openSmartAlbumEditor } from '../store/useOrganizeStore';
import { buildBatchStyleMenu, useBatchStyleCatalog } from './rapidroom/useBatchStyleMenu';
import { buildLocationMenu } from '../utils/rapidroom/locationMenu';
import { cropMaskMenu } from '../utils/rapidroom/cropMaskMenu';
import { useJpegMetadataReports } from './useJpegMetadataReports';
import { rememberAppliedStyleStack } from '../utils/appliedPreset';
import { editStack, isStackedPhoto, stackKey, toggleStack } from '../utils/photoStacks';
import { setDenoiseMark, useDenoiseQueueStore } from '../store/useDenoiseQueueStore';
import { noneSaved, reportUnsaved, type UnsavedPhoto } from '../utils/rapidroom/unsavedPhotos';
import { openMatchLook } from '../utils/rapidroom/matchLook';
import { copySaved } from '../utils/rapidroom/copySaved';
import { coverFirst, inShownOrder } from '../utils/rapidroom/shownOrder';
import { pasteFiles } from '../utils/rapidroom/pasteFiles';
import { requestDateFolderMove } from '../utils/dateFolderMoves';
import { loadAlbumTree, refreshAlbumTree } from '../utils/albums';
import { editSmartAlbumRules, updateSmartAlbumFromCurrentView } from '../utils/smartAlbums';
import { useCallback, useMemo, useRef, type MouseEvent as ReactMouseEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import {
  Aperture,
  Check,
  GalleryThumbnails,
  Eraser,
  ClipboardPaste,
  Copy,
  CopyCheck,
  CopyPlus,
  Edit,
  FileEdit,
  FileInput,
  FileUp,
  Folder,
  FolderInput,
  FolderMinus,
  FolderPlus,
  Images,
  ImageDown,
  LayoutTemplate,
  LayersArrowDown,
  GalleryHorizontalEnd,
  Waves,
  Redo,
  RefreshCw,
  RotateCcw,
  Star,
  SquaresUnite,
  Telescope,
  Palette,
  ScanSearch,
  Tag,
  Trash2,
  Undo,
  X,
  Pin,
  PinOff,
  Users,
  Gauge,
  Layers,
  Grip,
  Maximize2,
  Focus,
  Film,
  Clapperboard,
  ListPlus,
  Timer,
  Contrast,
  Home,
  Plane,
  Mountain,
  Sun,
  Camera,
  Map,
  Heart,
  Car,
  Briefcase,
  User,
  Album as AlbumIcon,
  PencilSparkles,
  SquareTerminal,
  Database,
  FolderSearch,
  ScanLine,
  MonitorUp,
  AppWindow,
  Settings,
  ListFilter,
  CircleDot,
  Blend,
} from 'lucide-react';
import { toast } from 'react-toastify';
import { findSimilar } from '../utils/aiSearch';
import { useTranslation } from 'react-i18next';
import { describeLightroomSettings, type LightroomSettingReport } from '../utils/lightroomImportReport';
import { useContextMenu } from '../context/ContextMenuContext';
import { debouncedSetHistory, useEditorStore } from '../store/useEditorStore';
import { findAlbum, findAlbumItem, useLibraryStore } from '../store/useLibraryStore';
import { JobKind, useProcessStore } from '../store/useProcessStore';
import { openMergeModal, useUIStore } from '../store/useUIStore';
import {
  MenuEntry,
  addToProjectFile,
  canCreateFrom,
  editHistory,
  editorMenu,
  followProjectCopy,
  followProjectDelete,
  isPhotoFile,
  isProjectPath,
  editLabel,
  isVideoPath,
  mediaMenu,
  newVideoProject,
  newVideoProjectFrom,
  openTimelapseDialog,
  projectsToAddTo,
  timelapsePhotos,
  videoKind,
} from '../store/videoIntegration';
import { isRawPath } from '../store/useVideoStore';
import { exportVideoFrame } from '../store/videoExport';
import { canCopyPicture, copyPicture } from '../utils/rapidroom/copyPicture';
import { thumbnailFromFrame } from '../store/videoThumbnail';
import { useSettingsStore } from '../store/useSettingsStore';
import { createNeutralAdjustments, createResetAdjustmentsWithLensDefaults } from '../utils/rawLensDefaults';
import { hasCustomDefaults, openImageHasCustomDefaults } from '../utils/developDefaults';
import { Invokes } from '../types/invokes';
import { ImageFlag, AlbumItem, AlbumGroup, MAX_BURST_FRAMES } from '../types/library';
import { Option, OPTION_SEPARATOR, Panel } from '../types/ui';
import { EditInApp } from '../types/settings';
import { Status } from '../types/export';
import { colorLabelMenu, flagMenu, ratingMenu } from '../utils/metadataMenus';
import {
  AutoAdjustMode,
  normalizeLoadedAdjustments,
  type Adjustments,
  isLensCorrectionActive,
  LENS_CORRECTION_AUTO,
  LENS_CORRECTION_OFF,
} from '../utils/adjustments';
import TaggingSubMenu from '../components/panel/library/TaggingSubMenu';
import {
  prepareEditorDraftForXmpImport,
  markEditorDraftPersisted,
  type XmpImportSavePause,
  type XmpEditorDraft,
  adjustmentsCopySource,
  useEditorActions,
  buildAutoAdjustModeOptions,
  reloadAdjustmentsForPaths,
  debouncedSave,
} from './useEditorActions';
import { useLibraryActions } from './useLibraryActions';
import { trashOrAskPermanent, type DeleteOutcome } from '../utils/permanentDelete';
import { globalImageCache } from '../utils/ImageLRUCache';
import { findImage } from '../utils/imageFlags';
import {
  joinBatchEdit,
  nextBatchId,
  recordBatchEdit,
  sendBatchEdit,
  startBatchEdit,
  type BatchEdit,
} from '../utils/rapidroom/batchEdits';
import { sameAdjustmentValue } from '../utils/editHistory';
import { chosenForDelete } from './useFileOperations';
import { immichAlbumOf, isImmichAlbumId, isImmichPath, removeFromImmichAlbum } from '../utils/immichApi';
import { useImmichStore } from '../store/useImmichStore';
import { errorReason, errorText } from '../utils/errors';
import type { ParseKeys, TFunction } from 'i18next';
import {
  nextLibraryRedo,
  nextLibraryUndo,
  offerLibraryUndo,
  redoLibraryChange,
  undoLibraryChange,
} from '../utils/libraryUndo';
import { waitForNewName } from '../utils/photoWriteQueue';

const FILE_LABELS = {
  copy: [
    'contextMenus.thumbnail.copyImage',
    'contextMenus.videos.copy',
    'contextMenus.files.copy',
    'contextMenus.projects.copy',
  ],
  rename: [
    'contextMenus.thumbnail.renameImage',
    'contextMenus.videos.rename',
    'contextMenus.thumbnail.renameFile',
    'contextMenus.projects.rename',
  ],
  delete: [
    'contextMenus.thumbnail.deleteImage',
    'contextMenus.videos.delete',
    'contextMenus.files.delete',
    'contextMenus.projects.delete',
  ],
  export: ['contextMenus.thumbnail.exportImage', 'contextMenus.videos.export', 'contextMenus.files.export'],
  pasteAdjustments: [
    'contextMenus.thumbnail.pasteAdjustments',
    'contextMenus.videos.pasteAdjustments',
    'contextMenus.files.pasteAdjustments',
  ],
  resetAdjustments: [
    'contextMenus.thumbnail.resetAdjustments',
    'contextMenus.videos.resetAdjustments',
    'contextMenus.files.resetAdjustments',
  ],
  removeFromAlbum: [
    'contextMenus.thumbnail.removeFromAlbum',
    'contextMenus.videos.removeFromAlbum',
    'contextMenus.files.removeFromAlbum',
  ],
  copyHere: ['contextMenus.folders.copyHere', 'contextMenus.videos.copyHere', 'contextMenus.files.copyHere'],
  moveHere: ['contextMenus.folders.moveHere', 'contextMenus.videos.moveHere', 'contextMenus.files.moveHere'],
  addCopiedToAlbum: [
    'contextMenus.library.addCopiedToAlbum',
    'contextMenus.videos.addCopiedToAlbum',
    'contextMenus.files.addCopiedToAlbum',
  ],
} as const satisfies Record<string, readonly [ParseKeys, ParseKeys, ParseKeys, ParseKeys?]>;

const fileLabel = (t: TFunction, label: keyof typeof FILE_LABELS, paths: Array<string>) => {
  const [photo, video, file, project = file] = FILE_LABELS[label];
  const key = paths.every(isPhotoFile)
    ? photo
    : paths.every(isVideoPath)
      ? video
      : paths.every(isProjectPath)
        ? project
        : file;
  return t(key, { count: paths.length });
};

export const albumCreateOptions = (t: TFunction, target: string | null, parent: string | null): Option[] => [
  {
    label: t('contextMenus.albums.newAlbum'),
    icon: Images,
    onClick: () => useUIStore.getState().setUI({ albumActionTarget: target, isCreateAlbumModalOpen: true }),
  },
  {
    label: t('library.smartAlbum.newTitle'),
    icon: ListFilter,
    onClick: () => openSmartAlbumEditor({ parent }),
  },
  {
    label: t('contextMenus.albums.newGroup'),
    icon: FolderPlus,
    onClick: () => useUIStore.getState().setUI({ albumActionTarget: target, isCreateAlbumGroupModalOpen: true }),
  },
];

const findAlbumDuplicates = async (item: AlbumItem) => {
  try {
    const files = await invoke<Array<{ path: string }>>(Invokes.LibraryList, { view: { kind: 'album', id: item.id } });
    await findDuplicates({ paths: files.map((file) => file.path) }, item.name);
  } catch (err) {
    reportLibraryError(err);
  }
};

interface ImportedXmpMetadata {
  adjustments?: (Partial<Adjustments> & { is_null?: boolean }) | null;
}

interface DeleteOptions {
  includeAssociated: boolean;
}

type XmpNotTransferredItem =
  | 'whiteBalance'
  | 'profileLook'
  | 'aiDenoise'
  | 'aiMasks'
  | 'maskBrushTable'
  | 'masks'
  | 'localAdjustments'
  | 'pointColor'
  | 'unsupportedDevelopSettings'
  | 'unsupportedProcessVersion';

interface BrushTableRefusal {
  name: string;
  reason: string;
}

interface XmpMaskFailure {
  correction: string;
  component: string;
  maskType: string;
  reason: string;
}

function describeMaskFailure(failure: XmpMaskFailure): string {
  return `${failure.correction} / ${failure.component} (${failure.maskType}): ${failure.reason}`;
}

type XmpImportEdit = Pick<BatchEdit, 'id' | 'at'>;

interface ImportedXmpAdjustments extends ImportedXmpMetadata {
  notTransferred?: XmpNotTransferredItem[];
  brushTableRefusals?: BrushTableRefusal[];
  maskFailures?: XmpMaskFailure[];
  adjustmentsApplied: boolean;
  alreadyApplied: boolean;
  draftPreserved: boolean;
  settingsReport?: LightroomSettingReport;
  unchanged?: boolean;
}

interface XmpNotTransferred {
  path: string;
  items: XmpNotTransferredItem[];
  brushTableRefusals?: BrushTableRefusal[];
  maskFailures?: XmpMaskFailure[];
  settingsReport?: LightroomSettingReport;
}

interface MatchingXmpSidecarImportResult {
  matched: number;
  imported: number;
  unchanged: number;
  skipped: number;
  failed: number;
  failures: string[];
  importedPaths: string[];
  adjustmentsImportedPaths: string[];
  alreadyAppliedPaths: string[];
  preservedDraftPaths: string[];
  unchangedPaths: string[];
  notTransferred: XmpNotTransferred[];
}

interface MatchingXmpSidecarImportProgress {
  folderPath: string;
  current: number;
  total: number;
}

export interface UseAppContextMenusProps {
  handleImageSelect: (path: string) => void;
  handleBackToLibrary: () => void;
  handleRenameFiles: (paths: string[]) => void;
  handleImportClick: (path: string) => void;
  handleLibraryRefresh: () => Promise<void>;
  handleSelectAlbum: (albumId: string, albumName: string, imagePaths: string[]) => Promise<boolean | undefined>;
  refreshAllFolderTrees: () => Promise<void>;
  refreshImageList: () => Promise<void>;
  executeDelete: (paths: string[], options: DeleteOptions) => Promise<void>;
  handleDeleteRejected: () => void;
  handleTogglePinFolder: (path: string) => Promise<void>;
}

export function useAppContextMenus(latestProps: UseAppContextMenusProps) {
  useBatchStyleCatalog();
  const propsRef = useRef(latestProps);
  propsRef.current = latestProps;
  const props = useMemo<UseAppContextMenusProps>(
    () => ({
      handleImageSelect: (path) => propsRef.current.handleImageSelect(path),
      handleBackToLibrary: () => propsRef.current.handleBackToLibrary(),
      handleRenameFiles: (paths) => propsRef.current.handleRenameFiles(paths),
      handleImportClick: (path) => propsRef.current.handleImportClick(path),
      handleLibraryRefresh: () => propsRef.current.handleLibraryRefresh(),
      handleSelectAlbum: (albumId, albumName, imagePaths) =>
        propsRef.current.handleSelectAlbum(albumId, albumName, imagePaths),
      refreshAllFolderTrees: () => propsRef.current.refreshAllFolderTrees(),
      refreshImageList: () => propsRef.current.refreshImageList(),
      executeDelete: (paths, options) => propsRef.current.executeDelete(paths, options),
      handleDeleteRejected: () => propsRef.current.handleDeleteRejected(),
      handleTogglePinFolder: (path) => propsRef.current.handleTogglePinFolder(path),
    }),
    [],
  );
  const { writeMetadata, undoMetadata, undoToken } = useJpegMetadataReports(props.refreshImageList);
  const { t } = useTranslation();
  const { showContextMenu } = useContextMenu();

  const describeNotTransferred = useCallback(
    (items: XmpNotTransferredItem[], brushTableRefusals: BrushTableRefusal[] = []) => {
      const labels: Record<XmpNotTransferredItem, string> = {
        aiDenoise: t('contextMenus.xmpImportReport.notTransferredItems.aiDenoise'),
        aiMasks: t('contextMenus.xmpImportReport.notTransferredItems.aiMasks'),
        localAdjustments: t('contextMenus.xmpImportReport.notTransferredItems.localAdjustments'),
        maskBrushTable: t('contextMenus.xmpImportReport.notTransferredItems.maskBrushTable'),
        masks: t('contextMenus.xmpImportReport.notTransferredItems.masks'),
        pointColor: t('contextMenus.xmpImportReport.notTransferredItems.pointColor'),
        profileLook: t('contextMenus.xmpImportReport.notTransferredItems.profileLook'),
        unsupportedDevelopSettings: t('contextMenus.xmpImportReport.notTransferredItems.unsupportedDevelopSettings'),
        unsupportedProcessVersion: t('contextMenus.xmpImportReport.notTransferredItems.unsupportedProcessVersion'),
        whiteBalance: t('contextMenus.xmpImportReport.notTransferredItems.whiteBalance'),
      };
      return [
        items.map((item) => labels[item] ?? item).join(', '),
        ...brushTableRefusals.map(({ name, reason }) =>
          t('contextMenus.xmpImportReport.brushTableGroup', { name, reason }),
        ),
      ].join('\n');
    },
    [t],
  );

  const {
    setAdjustments,
    handleAutoAdjustments,
    handleAutoLensCorrection,
    handleAutoStraighten,
    handleAutoStraightenPaths,
    handleEnableAdjustments,
    handleResetAdjustments,
    handleCopyAdjustments,
    handlePasteAdjustments,
  } = useEditorActions();
  const { handleRate, handleSetFlag, handleSetColorLabel, handleTagsChanged, handleKeywordsChanged } =
    useLibraryActions();

  const buildFlagMenu = useCallback(
    (paths?: string[], keys = true) => flagMenu(t, (flag) => handleSetFlag(flag, paths), keys),
    [handleSetFlag, t],
  );

  const buildRatingMenu = useCallback(
    (paths?: string[], keys = true) => ratingMenu(t, (rating) => handleRate(rating, paths), keys),
    [handleRate, t],
  );

  const buildColorLabelMenu = useCallback(
    (paths?: string[], keys = true) => colorLabelMenu(t, (color) => handleSetColorLabel(color, paths), keys),
    [handleSetColorLabel, t],
  );

  const albumIcons = useMemo(
    () => [
      { label: t('contextMenus.albumIcons.default'), value: undefined, icon: Folder },
      { label: t('contextMenus.albumIcons.travel'), value: 'plane', icon: Plane },
      { label: t('contextMenus.albumIcons.nature'), value: 'mountain', icon: Mountain },
      { label: t('contextMenus.albumIcons.summer'), value: 'sun', icon: Sun },
      { label: t('contextMenus.albumIcons.photography'), value: 'camera', icon: Camera },
      { label: t('contextMenus.albumIcons.locations'), value: 'map', icon: Map },
      { label: t('contextMenus.albumIcons.favorites'), value: 'heart', icon: Heart },
      { label: t('contextMenus.albumIcons.featured'), value: 'star', icon: Star },
      { label: t('contextMenus.albumIcons.people'), value: 'users', icon: Users },
      { label: t('contextMenus.albumIcons.person'), value: 'user', icon: User },
      { label: t('contextMenus.albumIcons.automotive'), value: 'car', icon: Car },
      { label: t('contextMenus.albumIcons.portfolio'), value: 'briefcase', icon: Briefcase },
    ],
    [t],
  );

  const getCommonTags = useCallback((paths: string[]): { tag: string; isUser: boolean }[] => {
    const { imageList } = useLibraryStore.getState();
    if (paths.length === 0) return [];
    const wanted = new Set(paths);
    const imageFiles = imageList.filter((img) => wanted.has(img.path));
    if (imageFiles.length === 0) return [];

    const allTagsSets = imageFiles.map((img) => {
      const tagsWithPrefix = (img.tags || []).filter((t: string) => !t.startsWith('color:'));
      return new Set(tagsWithPrefix);
    });

    if (allTagsSets.length === 0) return [];

    const commonTagsWithPrefix = allTagsSets.reduce((intersection, currentSet) => {
      return new Set([...intersection].filter((tag) => currentSet.has(tag)));
    });

    return Array.from(commonTagsWithPrefix)
      .map((tag: string) => ({
        tag: tag.startsWith('user:') ? tag.substring(5) : tag,
        isUser: tag.startsWith('user:'),
      }))
      .sort((a, b) => a.tag.localeCompare(b.tag));
  }, []);

  const buildAddToAlbumMenu = useCallback(
    (items: AlbumItem[], pathsToAdd: string[]): Option[] => {
      return items.map((item) => {
        const customIconDef = item.icon ? albumIcons.find((i) => i.value === item.icon) : null;
        const ResolvedIcon = customIconDef?.icon || (item.type === 'group' ? Folder : AlbumIcon);

        if (item.type === 'group') {
          return {
            label: item.name,
            icon: ResolvedIcon,
            submenu:
              (item as AlbumGroup).children.length > 0
                ? buildAddToAlbumMenu((item as AlbumGroup).children, pathsToAdd)
                : [{ label: t('contextMenus.album.emptyGroup'), disabled: true }],
          };
        } else if (item.type === 'smart') {
          return {
            label: item.name,
            icon: ResolvedIcon,
            disabled: true,
            tooltip: t('library.smartAlbums.manualMembershipDisabled'),
          };
        } else {
          return {
            label: item.kind === 'quick' ? t('library.navigator.views.quick') : item.name,
            icon: ResolvedIcon,
            disabled: item.kind === 'smart' || item.id === OPENED_ALBUM_ID,
            tooltip: item.kind === 'smart' ? t('library.smartAlbums.manualMembershipDisabled') : undefined,
            onClick: () => void addToAlbum(item.id, inShownOrder(pathsToAdd), true),
          };
        }
      });
    },
    [albumIcons, t],
  );

  const libraryUndoOptions = useCallback((): Option[] => {
    const undo = nextLibraryUndo();
    const redo = nextLibraryRedo();
    const options: Option[] = [
      ...(undo
        ? [
            {
              icon: Undo,
              label: t('library.navigator.menu.undoAction', { action: undo.label }),
              shortcut: 'undo',
              onClick: () => void undoLibraryChange(undo),
            },
          ]
        : []),
      ...(redo
        ? [
            {
              icon: Redo,
              label: t('library.navigator.menu.redoAction', { action: redo.label }),
              shortcut: 'redo',
              onClick: () => void redoLibraryChange(redo),
            },
          ]
        : []),
    ];
    return options.length > 0 ? [...options, { type: OPTION_SEPARATOR }] : [];
  }, [t]);

  const applyImportedXmpMetadata = useCallback(
    (targetPath: string, metadata: ImportedXmpMetadata, edit: XmpImportEdit, pause?: XmpImportSavePause) => {
      if (!metadata.adjustments || metadata.adjustments.is_null) return;

      const normalized = normalizeLoadedAdjustments(metadata.adjustments as Adjustments);
      const editorState = useEditorStore.getState();
      if (pause?.hasNewerDraft(targetPath)) return;
      if (editorState.selectedImage?.path === targetPath) {
        debouncedSetHistory.flush();
        const isShown = sameAdjustmentValue(normalized, editorState.adjustments);
        markEditorDraftPersisted(targetPath, isShown ? editorState.adjustments : normalized);
        // The import is one more step, and the Library's Undo takes it back together with this one.
        if (!isShown)
          joinBatchEdit(edit, () => {
            editorState.setEditor({ adjustments: normalized });
            editorState.pushHistory(normalized, 'Import XMP Adjustments');
          });
      }

      const libraryState = useLibraryStore.getState();
      if (libraryState.libraryActivePath === targetPath) {
        libraryState.setLibrary({ libraryActiveAdjustments: normalized });
      }
    },
    [],
  );

  const refreshImportedXmpPaths = useCallback(
    async (importedPaths: string[], edit: XmpImportEdit, pause?: XmpImportSavePause) => {
      importedPaths.forEach((path) => globalImageCache.delete(path));

      const editorState = useEditorStore.getState();
      const libraryState = useLibraryStore.getState();
      const pathsToRefresh = new Set<string>();
      if (editorState.selectedImage?.path && importedPaths.includes(editorState.selectedImage.path)) {
        pathsToRefresh.add(editorState.selectedImage.path);
      }
      if (libraryState.libraryActivePath && importedPaths.includes(libraryState.libraryActivePath)) {
        pathsToRefresh.add(libraryState.libraryActivePath);
      }

      await Promise.all(
        [...pathsToRefresh].map(async (path) => {
          // During a rename, the file can be another photo's than the one that is open under this name.
          await waitForNewName(path);
          const metadata = await invoke<ImportedXmpMetadata>(Invokes.LoadMetadata, { path });
          applyImportedXmpMetadata(path, metadata, edit, pause);
        }),
      );
    },
    [applyImportedXmpMetadata],
  );

  const importXmpAdjustmentsForImage = useCallback(
    async (targetPath: string) => {
      let pause: XmpImportSavePause | undefined;
      let draft: XmpEditorDraft | undefined;
      let consumedPaths: string[] = [];
      const edit: XmpImportEdit = { id: nextBatchId(), at: Date.now() };
      let isImported = false;
      try {
        const prepared = await prepareEditorDraftForXmpImport(targetPath);
        pause = prepared;
        draft = prepared.draft;
        globalImageCache.delete(targetPath);
        const request = {
          path: targetPath,
          pendingAdjustments: draft?.path === targetPath ? draft.adjustments : undefined,
          unsavedDraft: draft?.path === targetPath ? draft.unsaved : undefined,
          batches: [{ id: edit.id, undone: false }],
        };

        let metadata: ImportedXmpAdjustments;
        try {
          metadata = await invoke<ImportedXmpAdjustments>(Invokes.ImportXmpAdjustmentsForImage, request);
        } catch (automaticImportError) {
          if (!String(automaticImportError).includes('No matching XMP sidecar')) {
            throw automaticImportError;
          }

          const selectedPath = await openDialog({
            filters: [{ name: t('contextMenus.dialogs.xmpSidecar'), extensions: ['xmp'] }],
            multiple: false,
            title: t('contextMenus.dialogs.importXmpAdjustmentsTitle'),
          });
          if (typeof selectedPath !== 'string') return;

          metadata = await invoke<ImportedXmpAdjustments>(Invokes.ImportXmpAdjustmentsForImage, {
            ...request,
            xmpPath: selectedPath,
          });
        }
        isImported = true;

        const newerDraft = pause.hasNewerDraft(targetPath);
        if (!newerDraft && (metadata.adjustmentsApplied || metadata.draftPreserved)) consumedPaths = [targetPath];
        if (metadata.draftPreserved && draft?.path === targetPath && !newerDraft)
          markEditorDraftPersisted(targetPath, draft.adjustments);
        if (metadata.adjustmentsApplied) applyImportedXmpMetadata(targetPath, metadata, edit, pause);
        if (!metadata.unchanged) {
          const change = await recordBatchEdit('lightroom', [targetPath], edit);
          await props.refreshImageList();
          const message = t(
            metadata.adjustmentsApplied
              ? 'contextMenus.toasts.importedXmpAdjustments'
              : 'contextMenus.xmpImportReport.metadataOnly',
          );
          if (change) offerLibraryUndo(change, message);
          else toast.success(message);
        }
        if (newerDraft) toast.info(t('contextMenus.xmpImportReport.concurrentEditsPreserved'));
        if (metadata.alreadyApplied)
          toast.info(t('contextMenus.xmpImportReport.alreadyAppliedPhoto'), { autoClose: false });
        if (metadata.adjustmentsApplied)
          toast.info(t('contextMenus.xmpImportReport.calibrationWarning'), { autoClose: false });
        if (metadata.unchanged)
          toast.info(
            metadata.brushTableRefusals?.length
              ? t('contextMenus.xmpImportReport.unchangedForImage')
              : t('contextMenus.xmpImportReport.unchanged', { total: 1 }),
          );
        const reportParts: string[] = [];
        if (metadata.settingsReport?.settings.length) {
          reportParts.push(describeLightroomSettings(metadata.settingsReport, t));
        }
        for (const failure of metadata.maskFailures ?? []) {
          toast.info(describeMaskFailure(failure), { autoClose: false });
        }
        if (metadata.notTransferred?.length) {
          reportParts.push(
            t('contextMenus.xmpImportReport.notTransferredForImage', {
              items: describeNotTransferred(metadata.notTransferred, metadata.brushTableRefusals),
            }),
          );
        }
        if (reportParts.length) {
          const reportText = reportParts.join('\n\n');
          toast.info(
            metadata.settingsReport?.settings.length
              ? t('contextMenus.xmpImportReport.settings.summary', { ...metadata.settingsReport })
              : reportParts[0],
            {
              autoClose: false,
              onClick: () =>
                useUIStore.getState().setUI({
                  confirmModalState: {
                    isOpen: true,
                    title: t('contextMenus.xmpImportReport.title'),
                    message: reportText,
                    messageClassName: 'text-xs max-h-[60vh] overflow-y-auto whitespace-pre-wrap break-words pr-2',
                    confirmText: t('contextMenus.xmpImportReport.copy'),
                    onConfirm: () => {
                      navigator.clipboard
                        .writeText(reportText)
                        .then(() => toast.success(t('contextMenus.xmpImportReport.copied')))
                        .catch((err) => toast.error(t('contextMenus.toasts.failedCopy', { err })));
                    },
                  },
                }),
            },
          );
        }
      } catch (err) {
        console.error('Failed to import XMP adjustments:', err);
        toast.error(t('contextMenus.toasts.failedImportXmpAdjustments', { err }));
        // It can fail after it has changed the photo.
        const change = isImported ? null : await recordBatchEdit('lightroom', [targetPath], edit);
        if (!change) return;
        const newerDraft = pause?.hasNewerDraft(targetPath);
        try {
          await refreshImportedXmpPaths([targetPath], edit, pause);
          // The import has saved the draft first. Saved again now, it would replace the import.
          if (!newerDraft) consumedPaths = [targetPath];
        } catch (err) {
          console.error('Failed to read the photo after its import:', err);
        }
        offerLibraryUndo(change, change.label);
      } finally {
        pause?.finish(consumedPaths);
      }
    },
    [applyImportedXmpMetadata, describeNotTransferred, props, refreshImportedXmpPaths, t],
  );

  const importMatchingXmpSidecarsInFolder = useCallback(
    async (targetPath: string) => {
      const processStore = useProcessStore.getState();
      processStore.setImportState({
        errorMessage: '',
        path: targetPath,
        progress: { current: 0, total: 0 },
        status: Status.Importing,
      });
      const progressToastId = toast.loading(t('contextMenus.toasts.importingMatchingXmpSidecars'));
      let stopListening: (() => void) | undefined;
      let pause: XmpImportSavePause | undefined;
      let draft: XmpEditorDraft | undefined;
      let consumedPaths: string[] = [];

      try {
        const prepared = await prepareEditorDraftForXmpImport();
        pause = prepared;
        draft = prepared.draft;
        stopListening = await listen<MatchingXmpSidecarImportProgress>('xmp-sidecar-import-progress', ({ payload }) => {
          if (payload.folderPath !== targetPath) return;
          useProcessStore.getState().setImportState({
            path: targetPath,
            progress: { current: payload.current, total: payload.total },
          });
        });

        const edit: XmpImportEdit = { id: nextBatchId(), at: Date.now() };
        const result = await invoke<MatchingXmpSidecarImportResult>(Invokes.ImportMatchingXmpSidecarsInFolder, {
          folderPath: targetPath,
          pendingDraft: draft,
          batches: [{ id: edit.id, undone: false }],
        });
        // First: what follows can fail, and the photos are changed already.
        const change = await recordBatchEdit('lightroom', result.importedPaths, edit);
        consumedPaths = [...result.adjustmentsImportedPaths, ...result.preservedDraftPaths].filter(
          (path) => !prepared.hasNewerDraft(path),
        );
        if (draft && result.preservedDraftPaths.includes(draft.path) && consumedPaths.includes(draft.path))
          markEditorDraftPersisted(draft.path, draft.adjustments);
        result.importedPaths.forEach((path) => globalImageCache.delete(path));
        await refreshImportedXmpPaths(result.adjustmentsImportedPaths, edit, pause);

        const { currentFolderPath, imageList } = useLibraryStore.getState();
        const imported = new Set(result.importedPaths);
        const importedVisibleImage = imageList.some((image) => imported.has(image.path));
        if (targetPath === currentFolderPath || importedVisibleImage) {
          await props.refreshImageList();
        }

        useProcessStore.getState().setImportState({
          progress: { current: result.matched, total: result.matched },
          status: result.failed > 0 && result.imported === 0 ? Status.Error : Status.Success,
        });

        if (change) {
          toast.dismiss(progressToastId);
          offerLibraryUndo(change, t('contextMenus.toasts.importedMatchingXmpSidecars', { count: result.imported }));
        } else if (result.imported > 0) {
          toast.update(progressToastId, {
            autoClose: 5000,
            isLoading: false,
            render: t('contextMenus.toasts.importedMatchingXmpSidecars', { count: result.imported }),
            type: 'success',
          });
        } else {
          toast.dismiss(progressToastId);
        }

        const relativeToImportedFolder = (path: string) =>
          path.startsWith(`${targetPath}/`) ? path.slice(targetPath.length + 1) : path;
        const reportLines = [
          ...(result.adjustmentsImportedPaths.length > 0
            ? [t('contextMenus.xmpImportReport.calibrationWarning'), '']
            : []),
          t('contextMenus.xmpImportReport.folder', { folder: targetPath }),
        ];
        if (result.alreadyAppliedPaths.length > 0) {
          reportLines.push(
            '',
            t('contextMenus.xmpImportReport.alreadyAppliedPhoto'),
            ...result.alreadyAppliedPaths.map(relativeToImportedFolder),
          );
        }
        if (result.unchangedPaths.length > 0) {
          reportLines.push(
            '',
            t('contextMenus.xmpImportReport.unchanged', { total: result.unchangedPaths.length }),
            ...result.unchangedPaths.map(relativeToImportedFolder),
          );
        }
        if (result.failures.length > 0) {
          reportLines.push(
            '',
            t('contextMenus.xmpImportReport.failed', { total: result.failures.length }),
            ...result.failures.map(relativeToImportedFolder),
          );
        }
        if (result.notTransferred.length > 0) {
          reportLines.push(
            '',
            t('contextMenus.xmpImportReport.notTransferred', { total: result.notTransferred.length }),
            ...result.notTransferred.map(({ path, items, brushTableRefusals, maskFailures, settingsReport }) =>
              [
                path.replace(/\\/g, '/').split('/').pop(),
                ...(maskFailures ?? []).map(describeMaskFailure),
                items.length ? describeNotTransferred(items, brushTableRefusals) : '',
                settingsReport?.settings.length ? describeLightroomSettings(settingsReport, t) : '',
              ]
                .filter(Boolean)
                .join('\n'),
            ),
          );
        }
        const reportText = reportLines.join('\n');
        const showImportReport = () => {
          useUIStore.getState().setUI({
            confirmModalState: {
              confirmText: t('contextMenus.xmpImportReport.copy'),
              isOpen: true,
              message: reportText,
              messageClassName: 'text-xs max-h-[60vh] overflow-y-auto whitespace-pre-wrap break-words pr-2',
              onConfirm: () => {
                navigator.clipboard
                  .writeText(reportText)
                  .then(() => toast.success(t('contextMenus.xmpImportReport.copied')))
                  .catch((err) => toast.error(t('contextMenus.toasts.failedCopy', { err })));
              },
              title: t('contextMenus.xmpImportReport.title'),
            },
          });
        };

        if (result.adjustmentsImportedPaths.length > 0) {
          toast.info(t('contextMenus.xmpImportReport.calibrationWarning'), {
            autoClose: false,
            onClick: showImportReport,
          });
        }

        if (result.unchanged > 0 || result.failed > 0 || result.alreadyAppliedPaths.length > 0) {
          const notify = result.failed > 0 ? toast.error : toast.info;
          notify(
            t('contextMenus.xmpImportReport.available', {
              failed: result.failed,
              unchanged: result.unchanged,
            }),
            { autoClose: false, onClick: showImportReport },
          );
        } else if (result.notTransferred.length > 0) {
          toast.info(
            t('contextMenus.xmpImportReport.notTransferredAvailable', { total: result.notTransferred.length }),
            { autoClose: false, onClick: showImportReport },
          );
        } else if (result.imported === 0) {
          toast.info(t('contextMenus.toasts.noMatchingXmpSidecars'));
        }

        if (result.failed > 0) {
          console.warn('Some matching XMP sidecars failed to import:', result.failures);
        }
      } catch (err) {
        console.error('Failed to import matching XMP sidecars:', err);
        useProcessStore.getState().setImportState({
          errorMessage: String(err),
          status: Status.Error,
        });
        toast.update(progressToastId, {
          autoClose: 5000,
          isLoading: false,
          render: t('contextMenus.toasts.failedImportMatchingXmpSidecars', { err }),
          type: 'error',
        });
      } finally {
        pause?.finish(consumedPaths);
        stopListening?.();
      }
    },
    [describeNotTransferred, props, refreshImportedXmpPaths, t],
  );

  const handleEditInApp = useCallback(
    async (path: string, app: EditInApp) => {
      const { selectedImage, adjustments } = useEditorStore.getState();
      const sessionId = crypto.randomUUID();
      let running = true;
      let cancelled = false;
      debouncedSave.flush();
      const toastId = toast.info(t('contextMenus.toasts.editInWaiting', { app: app.name }), {
        autoClose: false,
        closeOnClick: false,
        onClose: () => {
          if (!running) return;
          cancelled = true;
          invoke(Invokes.CancelEditInApp, { sessionId });
        },
      });
      try {
        const newPath = await invoke<string | null>(Invokes.EditInApp, {
          path,
          app,
          sessionId,
          currentEditAdjustments: selectedImage?.path === path ? adjustments : null,
        });
        running = false;
        toast.dismiss(toastId);
        await props.refreshImageList();
        if (newPath) {
          props.handleImageSelect(newPath);
        } else if (!cancelled) {
          toast.info(t('contextMenus.toasts.editInNoOutput', { app: app.name }));
        }
      } catch (err) {
        running = false;
        toast.dismiss(toastId);
        await props.refreshImageList();
        toast.error(t('contextMenus.toasts.editInFailed', { app: app.name, err: errorText(err) }));
      }
    },
    [props, t],
  );

  const buildEditInOptions = useCallback(
    (path: string): Array<MenuEntry> => {
      const apps = useSettingsStore.getState().appSettings?.editInApps ?? [];
      if (apps.length === 0) return [];
      return [
        {
          photoOnly: true,
          label: t('contextMenus.editor.editIn'),
          icon: AppWindow,
          submenu: apps.map((app) => ({ label: app.name, onClick: () => handleEditInApp(path, app) })),
        },
      ];
    },
    [handleEditInApp, t],
  );

  const handleEditorContextMenu = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      event.preventDefault();
      event.stopPropagation();

      const { selectedImage, adjustments, copiedAdjustments } = useEditorStore.getState();
      const { appSettings, osPlatform } = useSettingsStore.getState();
      const { setPanel, setUI, isViewerOpen, toggleViewerWindow } = useUIStore.getState();

      if (!selectedImage) return;

      const history = editHistory();
      const commonTags = getCommonTags([selectedImage.path]);

      const options: Array<MenuEntry> = [
        ...(useUIStore.getState().activePanel === Panel.Crop ? cropMaskMenu(t) : []),
        {
          label: videoKind() === 'none' ? t('contextMenus.editor.exportImage') : t('video.export.button'),
          icon: FileInput,
          onClick: () => setPanel(Panel.Export),
          shortcut: 'toggle_export',
        },
        ...(canCopyPicture(selectedImage.path, osPlatform)
          ? [
              {
                photoOnly: true,
                label: t('contextMenus.editor.copyPicture'),
                icon: ImageDown,
                onClick: () => void copyPicture(selectedImage.path),
                shortcut: 'copy_picture',
              },
            ]
          : []),
        {
          videoOnly: true,
          label: t('video.frame.export'),
          icon: Camera,
          onClick: () => void exportVideoFrame(),
          shortcut: 'video_export_frame',
        },
        ...(videoKind() === 'clip'
          ? [
              {
                label: t('video.thumbnail.fromFrame'),
                icon: GalleryThumbnails,
                onClick: () => void thumbnailFromFrame(),
              },
            ]
          : []),
        ...buildEditInOptions(selectedImage.path),
        ...(osPlatform !== 'android'
          ? [
              {
                label: isViewerOpen ? t('contextMenus.editor.closeViewer') : t('contextMenus.editor.openViewer'),
                icon: MonitorUp,
                onClick: toggleViewerWindow,
                shortcut: 'toggle_viewer_window',
              },
            ]
          : []),
        {
          label: t('contextMenus.editor.exportInstagram'),
          icon: FileInput,
          onClick: () => {
            setUI({ instagramExportRequest: Date.now() });
            setPanel(Panel.Export);
          },
        },
        { type: OPTION_SEPARATOR },
        {
          label: t('contextMenus.editor.undo'),
          icon: Undo,
          onClick: history.undo,
          disabled: !history.canUndo,
          shortcut: ['video_undo', 'undo'],
        },
        {
          label: t('contextMenus.editor.redo'),
          icon: Redo,
          onClick: history.redo,
          disabled: !history.canRedo,
          shortcut: ['video_redo', 'redo'],
        },
        { type: OPTION_SEPARATOR },
        {
          needsLook: true,
          label: t('contextMenus.editor.copyAdjustments'),
          icon: Copy,
          onClick: () => handleCopyAdjustments(),
          shortcut: ['video_copy_adjustments', 'copy_adjustments'],
        },
        {
          needsLook: true,
          label: t('contextMenus.editor.pasteAdjustments'),
          icon: ClipboardPaste,
          onClick: () => handlePasteAdjustments(),
          disabled: copiedAdjustments === null,
          shortcut: 'paste_adjustments',
        },
        {
          label: t('contextMenus.editor.importXmpAdjustments'),
          icon: FileUp,
          onClick: () => importXmpAdjustmentsForImage(selectedImage.path),
        },
        {
          needsLook: true,
          projectOnly: true,
          label: t('contextMenus.editor.copyPasteSettings'),
          icon: Settings,
          onClick: () => setUI({ isCopyPasteSettingsModalOpen: true }),
        },
        {
          needsLook: true,
          label: t('contextMenus.editor.productivity'),
          icon: Gauge,
          submenu: [
            {
              label: t('contextMenus.editor.autoAdjust'),
              icon: PencilSparkles,
              disabled: !selectedImage?.isReady,
              submenu: buildAutoAdjustModeOptions(t, handleAutoAdjustments),
            },
            {
              photoOnly: true,
              label: t('matchLook.menu'),
              icon: Blend,
              disabled: !selectedImage?.isReady,
              onClick: openMatchLook,
            },
            {
              photoOnly: true,
              label: t('contextMenus.editor.autoStraighten'),
              icon: ScanLine,
              onClick: handleAutoStraighten,
              disabled: !selectedImage?.isReady,
              shortcut: 'auto_straighten',
            },
            { type: OPTION_SEPARATOR },
            {
              photoOnly: true,
              label: isLensCorrectionActive(adjustments)
                ? t('contextMenus.editor.removeLensCorrection')
                : t('contextMenus.editor.lensCorrection'),
              icon: Aperture,
              onClick: () =>
                handleEnableAdjustments(
                  [selectedImage.path],
                  isLensCorrectionActive(adjustments) ? LENS_CORRECTION_OFF : LENS_CORRECTION_AUTO,
                ),
              disabled: !selectedImage?.isReady,
            },
            {
              photoOnly: true,
              label: t('denoiseQueue.toggle'),
              icon: Grip,
              onClick: () => void setDenoiseMark(undefined, [selectedImage.path]),
            },
            {
              photoOnly: true,
              label: adjustments.aiDenoiseEnabled
                ? t('contextMenus.editor.removeDenoise')
                : t('contextMenus.editor.denoise'),
              icon: Grip,
              disabled: useUIStore.getState().denoiseModalState.isProcessing,
              onClick: () => {
                if (adjustments.aiDenoiseEnabled) {
                  handleEnableAdjustments([selectedImage.path], { aiDenoiseEnabled: false });
                } else {
                  useUIStore.getState().openDenoiseModal([selectedImage.path], selectedImage?.isRaw || false);
                }
              },
            },
            ...(useSettingsStore.getState().appSettings?.aiProvider === 'ai-free'
              ? []
              : [
                  {
                    photoOnly: true,
                    label: adjustments.aiUpscaleEnabled
                      ? t('contextMenus.editor.removeSuperResolution')
                      : t('contextMenus.editor.superResolution'),
                    icon: Maximize2,
                    onClick: () =>
                      handleEnableAdjustments([selectedImage.path], {
                        aiUpscaleEnabled: !adjustments.aiUpscaleEnabled,
                      }),
                    disabled: !selectedImage?.isReady,
                  },
                  {
                    photoOnly: true,
                    label: adjustments.shakeReductionEnabled
                      ? t('contextMenus.editor.removeShakeReduction')
                      : t('contextMenus.editor.reduceShake'),
                    icon: Focus,
                    onClick: () =>
                      handleEnableAdjustments([selectedImage.path], {
                        shakeReductionEnabled: !adjustments.shakeReductionEnabled,
                      }),
                    disabled: !selectedImage?.isReady,
                  },
                ]),
            {
              label: adjustments.monochromeEnabled
                ? t('contextMenus.editor.removeBlackWhite')
                : t('contextMenus.editor.convertBlackWhite'),
              icon: Contrast,
              onClick: () =>
                handleEnableAdjustments([selectedImage.path], {
                  monochromeEnabled: !adjustments.monochromeEnabled,
                }),
              disabled: !selectedImage?.isReady,
              shortcut: 'toggle_black_white',
            },
            {
              photoOnly: true,
              label: adjustments.negativeConversionEnabled
                ? t('contextMenus.editor.removeNegativeConversion')
                : t('contextMenus.editor.convertNegative'),
              icon: Film,
              onClick: () =>
                handleEnableAdjustments([selectedImage.path], {
                  negativeConversionEnabled: !adjustments.negativeConversionEnabled,
                }),
              disabled: !selectedImage?.isReady,
            },
          ],
        },
        {
          photoOnly: true,
          icon: LayoutTemplate,
          label: t('contextMenus.editor.frameImage'),
          onClick: () => {
            setUI({ collageModalState: { isOpen: true, sourceImages: [selectedImage] } });
          },
        },
        { libraryOnly: true, type: OPTION_SEPARATOR },
        { libraryOnly: true, ...buildRatingMenu() },
        { libraryOnly: true, ...buildFlagMenu() },
        { libraryOnly: true, ...buildColorLabelMenu() },
        { libraryOnly: true, ...buildLocationMenu(t, selectedImage.path, [selectedImage.path]) },
        {
          libraryOnly: true,
          label: t('contextMenus.editor.tagging'),
          icon: Tag,
          submenu: [
            {
              customComponent: TaggingSubMenu,
              customProps: {
                paths: [selectedImage.path],
                onKeywordsChanged: handleKeywordsChanged,
                appSettings,
              },
            },
          ],
        },
        { type: OPTION_SEPARATOR },
        {
          needsLook: true,
          label: t('contextMenus.editor.resetAdjustments'),
          icon: RotateCcw,
          submenu: [
            { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
            {
              label: openImageHasCustomDefaults()
                ? t('contextMenus.editor.resetToDefaults')
                : t('contextMenus.editor.confirmReset'),
              icon: Check,
              isDestructive: true,
              onClick: async () => {
                const before = useEditorStore.getState();
                if (before.selectedImage?.path !== selectedImage.path) return;
                try {
                  const resetData = await createResetAdjustmentsWithLensDefaults(selectedImage);
                  const current = useEditorStore.getState();
                  if (current.selectedImage?.path !== selectedImage.path || current.adjustments !== before.adjustments)
                    return;
                  void rememberAppliedStyleStack(selectedImage.path, null, resetData);
                  setAdjustments(() => resetData, 'Reset adjustments');
                } catch (error) {
                  toast.error(`Failed to reset adjustments: ${error}`);
                }
              },
            },
            ...(openImageHasCustomDefaults()
              ? [
                  {
                    label: t('contextMenus.editor.resetToNeutral'),
                    icon: Eraser,
                    isDestructive: true,
                    onClick: async () => {
                      const before = useEditorStore.getState();
                      if (before.selectedImage?.path !== selectedImage.path) return;
                      try {
                        const resetData = await createNeutralAdjustments(selectedImage.path);
                        const current = useEditorStore.getState();
                        if (
                          current.selectedImage?.path !== selectedImage.path ||
                          current.adjustments !== before.adjustments
                        )
                          return;
                        void rememberAppliedStyleStack(selectedImage.path, null, resetData);
                        setAdjustments(() => resetData, 'Reset adjustments');
                      } catch (error) {
                        toast.error(`Failed to reset adjustments: ${error}`);
                      }
                    },
                  },
                ]
              : []),
          ],
        },
      ];
      showContextMenu(event.clientX, event.clientY, editorMenu(options));
    },
    [
      getCommonTags,
      setAdjustments,
      handleCopyAdjustments,
      handlePasteAdjustments,
      importXmpAdjustmentsForImage,
      handleAutoAdjustments,
      buildRatingMenu,
      buildFlagMenu,
      buildColorLabelMenu,
      handleTagsChanged,
      handleKeywordsChanged,
      buildEditInOptions,
      showContextMenu,
      t,
    ],
  );

  const handleThumbnailContextMenu = useCallback(
    (event: ReactMouseEvent<HTMLElement>, path: string, forceSingleSelection = false, styleActsOnSelection = false) => {
      event.preventDefault();
      event.stopPropagation();

      if (useLibraryStore.getState().offlineFolder) {
        showContextMenu(event.clientX, event.clientY, [
          { label: t('library.offline.actionUnavailable'), disabled: true },
        ]);
        return;
      }

      const { selectedImage, copiedAdjustments } = useEditorStore.getState();
      const { multiSelectedPaths, imageList, albumTree, activeAlbumId, setLibrary } = useLibraryStore.getState();
      const { appSettings } = useSettingsStore.getState();
      const { activeView, setUI, setPanel } = useUIStore.getState();
      const { setProcess } = useProcessStore.getState();
      const activeAlbum = activeAlbumId ? findAlbumItem(albumTree, activeAlbumId) : null;
      const isSmartAlbumActive =
        activeAlbum?.type === 'smart' || (activeAlbum?.type === 'album' && activeAlbum.kind === 'smart');

      const isTargetInSelection = multiSelectedPaths.includes(path);
      let finalSelection: string[];

      if (forceSingleSelection) {
        finalSelection = [path];
      } else if (!isTargetInSelection) {
        finalSelection = [path];
        setLibrary({ multiSelectedPaths: [path] });
        if (!selectedImage) {
          setLibrary({ libraryActivePath: path });
        }
      } else {
        finalSelection = multiSelectedPaths;
      }

      // The menu can stay open while a rename gives these names to other photos.
      const now = chosenForDelete();
      const executeDelete: typeof props.executeDelete = (paths, options) => props.executeDelete(now(paths), options);

      const copyLabel = fileLabel(t, 'copy', finalSelection);
      const renameLabel = fileLabel(t, 'rename', finalSelection);
      const deleteLabel = fileLabel(t, 'delete', finalSelection);
      const inLibrary = activeView === 'library';
      const keySelection = useLibraryStore.getState().multiSelectedPaths;
      const keyPaths = new Set(keySelection);
      const keysActOnSelection =
        keySelection.length === finalSelection.length && finalSelection.every((p) => keyPaths.has(p));
      const openShortcut =
        inLibrary && useLibraryStore.getState().libraryActivePath === path ? ('open_image' as const) : undefined;

      const handleDuplicate = async (sourcePath: string) => {
        try {
          await followProjectCopy([sourcePath], () =>
            copySaved(sourcePath, (path) =>
              invoke(Invokes.DuplicateFile, { path, targetAlbumId: activeAlbumId || null }),
            ),
          );
          if (activeAlbumId) {
            await loadAlbumTree();
          }
          await props.refreshImageList();
        } catch (err) {
          console.error('Failed to duplicate file:', err);
          toast.error(t('contextMenus.toasts.failedDuplicate', { err: errorText(err) }));
        }
      };

      if (finalSelection.some(isProjectPath)) {
        const single = finalSelection.length === 1;
        showContextMenu(event.clientX, event.clientY, [
          {
            disabled: !single,
            icon: Clapperboard,
            label: t('contextMenus.thumbnail.openVideoProject'),
            onClick: () => props.handleImageSelect(finalSelection[0]),
            shortcut: openShortcut,
          },
          { type: OPTION_SEPARATOR },
          {
            label: copyLabel,
            icon: Copy,
            onClick: () => setProcess({ copiedFilePaths: inShownOrder(finalSelection), isCopied: true }),
            shortcut: keysActOnSelection ? 'copy_files' : undefined,
          },
          {
            disabled: !single,
            icon: CopyPlus,
            label: t('contextMenus.thumbnail.duplicateProject'),
            onClick: () => handleDuplicate(finalSelection[0]),
          },
          { icon: FileEdit, label: renameLabel, onClick: () => props.handleRenameFiles(finalSelection) },
          { type: OPTION_SEPARATOR },
          {
            disabled: !single,
            icon: Folder,
            label: t('contextMenus.thumbnail.showExplorer'),
            onClick: () => {
              invoke(Invokes.ShowInFinder, { path: finalSelection[0] }).catch((err) =>
                toast.error(t('contextMenus.toasts.couldNotShowExplorer', { err })),
              );
            },
          },
          {
            label: deleteLabel,
            icon: Trash2,
            isDestructive: true,
            submenu: [
              { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
              {
                label: t('contextMenus.thumbnail.confirmDelete'),
                icon: Check,
                isDestructive: true,
                onClick: () => executeDelete(finalSelection, { includeAssociated: false }),
              },
            ],
          },
        ]);
        return;
      }

      const commonTags = getCommonTags(finalSelection);

      const targetId = targetAlbumId();
      const targetName =
        targetId === QUICK_ALBUM_ID
          ? t('library.navigator.views.quick')
          : (findAlbumItem(albumTree, targetId)?.name ?? t('library.navigator.views.quick'));

      const selectionCount = finalSelection.length;
      const isSingleSelection = selectionCount === 1;
      const isEditingThisImage = activeView === 'editor' && selectedImage?.path === path;
      const exportLabel = fileLabel(t, 'export', finalSelection);

      const selectionHasVirtualCopies =
        isSingleSelection &&
        !finalSelection[0].includes('?vc=') &&
        imageList.some((image) => image.path.startsWith(`${finalSelection[0]}?vc=`));

      const getBasePath = (p: string) => {
        const qMark = p.indexOf('?');
        const clean = qMark === -1 ? p : p.substring(0, qMark);
        const dot = clean.lastIndexOf('.');
        return dot === -1 ? clean : clean.substring(0, dot);
      };
      // Read once, not once per selected photo: the selection can be the whole folder.
      // The same photo can be in the list twice.
      const basePaths = new Set<string>();
      const sharedBasePaths = new Set<string>();
      for (const listed of new Set(imageList.map((image) => image.path))) {
        if (isProjectPath(listed)) continue;
        const base = getBasePath(listed);
        (basePaths.has(base) ? sharedBasePaths : basePaths).add(base);
      }
      // A virtual copy owns only its own sidecar; it never offers the whole
      // family, even though its base path matches the original and other copies.
      const hasAssociatedFiles = finalSelection.some((selectedPath) => {
        if (selectedPath.includes('?vc=') || isProjectPath(selectedPath)) return false;
        const image = findImage(imageList, selectedPath);
        if (image?.group_id != null) return true;
        return (image ? sharedBasePaths : basePaths).has(getBasePath(selectedPath));
      });

      let deleteSubmenu;
      if (selectionHasVirtualCopies) {
        deleteSubmenu = [
          { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
          {
            label: t('contextMenus.thumbnail.confirmDeleteVc'),
            icon: Check,
            isDestructive: true,
            onClick: () => executeDelete(finalSelection, { includeAssociated: false }),
          },
        ];
      } else if (hasAssociatedFiles) {
        deleteSubmenu = [
          { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
          {
            label: t('contextMenus.thumbnail.deleteSelected'),
            icon: Check,
            isDestructive: true,
            onClick: () => executeDelete(finalSelection, { includeAssociated: false }),
          },
          {
            label: t('contextMenus.thumbnail.deleteAssociated'),
            icon: Check,
            isDestructive: true,
            onClick: () => executeDelete(finalSelection, { includeAssociated: true }),
          },
        ];
      } else {
        deleteSubmenu = [
          { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
          {
            label: t('contextMenus.thumbnail.confirmDelete'),
            icon: Check,
            isDestructive: true,
            onClick: () => executeDelete(finalSelection, { includeAssociated: false }),
          },
        ];
      }

      const pasteLabel = fileLabel(t, 'pasteAdjustments', finalSelection);
      const resetLabel = fileLabel(t, 'resetAdjustments', finalSelection);
      const autoAdjustLabel = t('contextMenus.thumbnail.autoAdjust', { count: selectionCount });
      const cullLabel = t('contextMenus.thumbnail.cullImage', { count: selectionCount });
      const collageLabel = t('contextMenus.thumbnail.collage', { count: selectionCount });
      const stitchLabel = t('contextMenus.editor.stitchPanorama');
      const denoiseLabel = t('contextMenus.thumbnail.denoise', { count: selectionCount });
      const superResolutionLabel = t('contextMenus.thumbnail.superResolution', { count: selectionCount });
      const shakeReductionLabel = t('contextMenus.thumbnail.shakeReduction', { count: selectionCount });
      const mergeLabel = t('contextMenus.editor.mergeHdr');

      const handleCreateVirtualCopy = async (sourcePath: string) => {
        try {
          await copySaved(sourcePath, (sourceVirtualPath) =>
            invoke(Invokes.CreateVirtualCopy, { sourceVirtualPath, targetAlbumId: activeAlbumId || null }),
          );

          if (activeAlbumId) {
            await loadAlbumTree();
          }
          await props.refreshImageList();
        } catch (err) {
          toast.error(t('contextMenus.toasts.failedCreateVirtualCopy', { err: errorText(err) }));
        }
      };

      const handleApplyAutoAdjustmentsToSelection = (mode: AutoAdjustMode) => {
        const editingPath = activeView === 'editor' ? selectedImage?.path : undefined;
        const batchPaths = finalSelection.filter((p) => p !== editingPath);
        const edit = startBatchEdit('auto', finalSelection);
        const adjusted = batchPaths.length < finalSelection.length ? handleAutoAdjustments(mode, edit) : undefined;
        if (batchPaths.length === 0) return;
        batchPaths.forEach((p) => globalImageCache.delete(p));

        const beforeBatch = useEditorStore.getState();
        const work = sendBatchEdit(edit, batchPaths, (batch) =>
          invoke<UnsavedPhoto[] | undefined>(Invokes.ApplyAutoAdjustmentsToPaths, { mode, ...batch }),
        )
          .catch((err) => noneSaved(batchPaths, err))
          .then((unsaved) => reportUnsaved(unsaved ?? [], finalSelection))
          .then(() =>
            reloadAdjustmentsForPaths(
              batchPaths,
              { path: beforeBatch.selectedImage?.path, adjustments: beforeBatch.adjustments },
              edit,
            ),
          )
          .catch((err) => toast.error(t('contextMenus.toasts.failedApplyAuto', { err })));
        void edit?.finish(Promise.all([adjusted, work]));
      };

      const onExportClick = () => {
        setLibrary({ multiSelectedPaths: finalSelection });
        if (activeView === 'editor' && selectedImage && selectedImage.path !== path) {
          props.handleImageSelect(path);
        }
        setPanel(Panel.Export);
      };

      const onInstagramExportClick = () => {
        setUI({ instagramExportRequest: Date.now() });
        onExportClick();
      };

      const handleRemoveFromAlbum = async () => {
        if (!activeAlbumId) return;
        const immichAlbum = immichAlbumOf(activeAlbumId);
        if (immichAlbum) {
          try {
            await removeFromImmichAlbum(immichAlbum, finalSelection);
            const removed = new Set(finalSelection.filter((p) => !p.includes('?vc=')));
            if (useLibraryStore.getState().activeAlbumId === activeAlbumId) {
              setLibrary((state) => ({
                imageList: state.imageList.filter((i) => !removed.has(i.path.split('?vc=')[0])),
              }));
            }
            useImmichStore.getState().loadAlbums();
          } catch (e) {
            toast.error(t('immich.toasts.removeFromAlbumFailed', { error: errorReason(e) }));
          }
          return;
        }
        if (activeAlbum?.type === 'album' && activeAlbum.kind === 'quick')
          await removeFromAlbum(activeAlbumId, finalSelection);
        else await takeFromAlbum(activeAlbumId, finalSelection);
      };

      const targetImage = imageList.find((i) => i.path === path);
      const targetStack = targetImage && isStackedPhoto(targetImage) ? targetImage.stack : null;
      const exportOption = {
        icon: FileInput,
        label: exportLabel,
        onClick: onExportClick,
        shortcut: keysActOnSelection && (inLibrary || isEditingThisImage) ? 'toggle_export' : undefined,
      };
      const copyPictureOption =
        isSingleSelection && canCopyPicture(finalSelection[0], useSettingsStore.getState().osPlatform)
          ? [
              {
                icon: ImageDown,
                label: t('contextMenus.editor.copyPicture'),
                onClick: () => void copyPicture(finalSelection[0]),
                shortcut: keysActOnSelection && (inLibrary || isEditingThisImage) ? 'copy_picture' : undefined,
              },
            ]
          : [];
      const newProjectOption = {
        icon: Clapperboard,
        label: t('contextMenus.library.newVideoProject'),
        disabled: !canCreateFrom(finalSelection),
        shortcut: keysActOnSelection && (inLibrary || videoKind() !== 'project') ? 'new_video_project' : undefined,
        onClick: () => newVideoProjectFrom(finalSelection),
      };
      const addToProjects = projectsToAddTo().map((recent) => ({
        icon: ListPlus,
        label: t('contextMenus.thumbnail.addToNamedProject', { name: recent.name }),
        onClick: () => void addToProjectFile(recent.path, inShownOrder(finalSelection)),
      }));
      const options = [
        {
          label: t('stacks.menu'),
          icon: Layers,
          submenu: [
            {
              label: t('stacks.create'),
              disabled: finalSelection.length < 2,
              onClick: () => void editStack(coverFirst(finalSelection), 'stack'),
            },
            {
              label: t('stacks.unstack'),
              disabled: !finalSelection.some((p) => findImage(imageList, p)?.stack),
              onClick: () => void editStack(finalSelection, 'unstack'),
            },
            { label: t('stacks.cover'), disabled: !targetStack, onClick: () => void editStack([path], 'cover') },
            {
              label: t('stacks.expandCollapse'),
              disabled: !targetStack,
              onClick: () => targetStack && toggleStack(stackKey(imageList.find((i) => i.path === path)!)),
            },
            { label: t('stacks.auto'), onClick: () => setLibrary({ stackPreviewOpen: true }) },
            {
              label: t('stacks.wholeMetadata'),
              icon: useLibraryStore.getState().applyMetadataToStack ? Check : undefined,
              onClick: () => setLibrary((s) => ({ applyMetadataToStack: !s.applyMetadataToStack })),
            },
            {
              label: t('stacks.mergedResults'),
              icon: useLibraryStore.getState().stackMergedResults ? Check : undefined,
              onClick: () => setLibrary((s) => ({ stackMergedResults: !s.stackMergedResults })),
            },
          ],
        },
        { label: t('denoiseQueue.mark'), icon: Grip, onClick: () => void setDenoiseMark(true, finalSelection) },
        { label: t('denoiseQueue.unmark'), icon: Grip, onClick: () => void setDenoiseMark(false, finalSelection) },
        {
          label: t('denoiseQueue.title'),
          icon: Grip,
          onClick: () => useDenoiseQueueStore.setState({ setupOpen: true }),
        },
        ...(!isEditingThisImage
          ? [
              {
                disabled: !isSingleSelection,
                icon: Edit,
                label: editLabel(t, path),
                onClick: () => props.handleImageSelect(finalSelection[0]),
                shortcut: openShortcut,
              },
              exportOption,
              ...copyPictureOption,
              { icon: FileInput, label: t('contextMenus.editor.exportInstagram'), onClick: onInstagramExportClick },
            ]
          : [
              exportOption,
              ...copyPictureOption,
              { icon: FileInput, label: t('contextMenus.editor.exportInstagram'), onClick: onInstagramExportClick },
            ]),
        ...(isSingleSelection ? buildEditInOptions(finalSelection[0]) : []),
        { type: OPTION_SEPARATOR },
        {
          icon: Copy,
          label: t('contextMenus.editor.copyAdjustments'),
          onClick: () => handleCopyAdjustments(path),
          shortcut: adjustmentsCopySource() === path ? 'copy_adjustments' : undefined,
        },
        {
          disabled: copiedAdjustments === null,
          icon: ClipboardPaste,
          label: pasteLabel,
          onClick: () => handlePasteAdjustments(finalSelection),
          shortcut: keysActOnSelection ? 'paste_adjustments' : undefined,
        },
        ...(inLibrary
          ? buildBatchStyleMenu(t, styleActsOnSelection && isTargetInSelection ? multiSelectedPaths : finalSelection)
          : []),
        {
          disabled: !isSingleSelection,
          icon: FileUp,
          label: t('contextMenus.thumbnail.importXmpAdjustments'),
          onClick: () => importXmpAdjustmentsForImage(finalSelection[0]),
        },
        {
          icon: FileUp,
          label: t('jpegMetadata.write'),
          onClick: () => void writeMetadata(finalSelection),
        },
        {
          icon: Undo,
          label: t('jpegMetadata.undo'),
          disabled: !undoToken.current,
          onClick: () => void undoMetadata(),
        },
        {
          label: t('contextMenus.editor.productivity'),
          icon: Gauge,
          submenu: [
            {
              label: autoAdjustLabel,
              icon: PencilSparkles,
              submenu: buildAutoAdjustModeOptions(t, handleApplyAutoAdjustmentsToSelection),
            },
            {
              photoOnly: true,
              label: t('contextMenus.thumbnail.autoStraighten', { count: selectionCount }),
              icon: ScanLine,
              onClick: () => handleAutoStraightenPaths(finalSelection),
            },
            {
              photoOnly: true,
              label: cullLabel,
              icon: Users,
              onClick: () =>
                setUI({
                  cullingModalState: { isOpen: true, pathsToCull: finalSelection },
                }),
              disabled: selectionCount < 2,
            },
            {
              label: t('contextMenus.thumbnail.findDuplicates'),
              icon: Copy,
              onClick: () =>
                setUI({
                  duplicatesModalState: { isOpen: true, paths: finalSelection },
                }),
              disabled: selectionCount < 2,
            },
            { type: OPTION_SEPARATOR },
            {
              photoOnly: true,
              label: t('contextMenus.thumbnail.lensCorrection', { count: selectionCount }),
              icon: Aperture,
              disabled: selectionCount === 0,
              submenu: [
                {
                  label: t('contextMenus.thumbnail.enable'),
                  icon: Check,
                  onClick: () => handleAutoLensCorrection(finalSelection),
                },
                {
                  label: t('contextMenus.thumbnail.remove'),
                  icon: X,
                  onClick: () => handleEnableAdjustments(finalSelection, LENS_CORRECTION_OFF),
                },
              ],
            },
            {
              photoOnly: true,
              label: denoiseLabel,
              icon: Grip,
              disabled: finalSelection.length === 0,
              submenu: [
                {
                  label: t('contextMenus.thumbnail.enable'),
                  icon: Check,
                  disabled: useUIStore.getState().denoiseModalState.isProcessing,
                  onClick: () => {
                    useUIStore.getState().openDenoiseModal(finalSelection, finalSelection.some(isRawPath));
                  },
                },
                {
                  label: t('contextMenus.thumbnail.remove'),
                  icon: X,
                  onClick: () => handleEnableAdjustments(finalSelection, { aiDenoiseEnabled: false }),
                },
              ],
            },
            ...(useSettingsStore.getState().appSettings?.aiProvider === 'ai-free'
              ? []
              : [
                  {
                    photoOnly: true,
                    label: superResolutionLabel,
                    icon: Maximize2,
                    disabled: finalSelection.length === 0,
                    submenu: [
                      {
                        label: t('contextMenus.thumbnail.enable'),
                        icon: Check,
                        onClick: () => handleEnableAdjustments(finalSelection, { aiUpscaleEnabled: true }),
                      },
                      {
                        label: t('contextMenus.thumbnail.remove'),
                        icon: X,
                        onClick: () => handleEnableAdjustments(finalSelection, { aiUpscaleEnabled: false }),
                      },
                    ],
                  },
                  {
                    photoOnly: true,
                    label: shakeReductionLabel,
                    icon: Focus,
                    disabled: finalSelection.length === 0,
                    submenu: [
                      {
                        label: t('contextMenus.thumbnail.enable'),
                        icon: Check,
                        onClick: () => handleEnableAdjustments(finalSelection, { shakeReductionEnabled: true }),
                      },
                      {
                        label: t('contextMenus.thumbnail.remove'),
                        icon: X,
                        onClick: () => handleEnableAdjustments(finalSelection, { shakeReductionEnabled: false }),
                      },
                    ],
                  },
                ]),
            {
              label: t('contextMenus.editor.convertBlackWhite'),
              icon: Contrast,
              disabled: selectionCount === 0,
              submenu: [
                {
                  label: t('contextMenus.thumbnail.enable'),
                  icon: Check,
                  onClick: () => handleEnableAdjustments(finalSelection, { monochromeEnabled: true }),
                },
                {
                  label: t('contextMenus.thumbnail.remove'),
                  icon: X,
                  onClick: () => handleEnableAdjustments(finalSelection, { monochromeEnabled: false }),
                },
              ],
            },
            {
              photoOnly: true,
              label: t('contextMenus.editor.convertNegative'),
              icon: Film,
              disabled: selectionCount === 0,
              submenu: [
                {
                  label: t('contextMenus.thumbnail.enable'),
                  icon: Check,
                  onClick: () => handleEnableAdjustments(finalSelection, { negativeConversionEnabled: true }),
                },
                {
                  label: t('contextMenus.thumbnail.remove'),
                  icon: X,
                  onClick: () => handleEnableAdjustments(finalSelection, { negativeConversionEnabled: false }),
                },
              ],
            },
          ],
        },
        {
          photoOnly: true,
          label: t('contextMenus.merge.title'),
          icon: LayersArrowDown,
          submenu: [
            {
              disabled: selectionCount < 2 || selectionCount > 30,
              icon: SquaresUnite,
              label: stitchLabel,
              onClick: () => openMergeModal('panorama', inShownOrder(finalSelection)),
            },
            {
              disabled: selectionCount < 2 || selectionCount > 9,
              icon: Images,
              label: mergeLabel,
              onClick: () => openMergeModal('hdr', inShownOrder(finalSelection)),
            },
            {
              disabled: !canMergeHdr(finalSelection),
              icon: Images,
              label: t('contextMenus.merge.hdrLastSettings'),
              shortcut: 'merge_hdr_last_settings',
              onClick: () => void mergeHdrWithLastSettings(inShownOrder(finalSelection)),
            },
            {
              icon: Images,
              label: t('contextMenus.merge.allBrackets'),
              onClick: () => openHdrBrackets(finalSelection),
            },
            {
              disabled: selectionCount < 2,
              icon: Layers,
              label: t('contextMenus.merge.focusStack'),
              onClick: () => openMergeModal('focusStack', inShownOrder(finalSelection)),
            },
            {
              disabled: selectionCount < 2 || selectionCount > MAX_BURST_FRAMES,
              icon: GalleryHorizontalEnd,
              label: t('contextMenus.merge.burstDenoise'),
              onClick: () => openMergeModal('burstDenoise', inShownOrder(finalSelection)),
            },
            {
              disabled: selectionCount < 2 || selectionCount > MAX_BURST_FRAMES,
              icon: Waves,
              label: t('contextMenus.merge.longExposure'),
              onClick: () => openMergeModal('longExposure', inShownOrder(finalSelection)),
            },
            {
              disabled: selectionCount < 2 || selectionCount > MAX_BURST_FRAMES,
              icon: Telescope,
              label: t('contextMenus.merge.astro'),
              onClick: () => openMergeModal('astro', inShownOrder(finalSelection)),
            },
            { type: OPTION_SEPARATOR },
            {
              icon: LayoutTemplate,
              label: collageLabel,
              onClick: () => {
                const imagesForCollage = inShownOrder(finalSelection).flatMap((p) => findImage(imageList, p) ?? []);
                setUI({ collageModalState: { isOpen: true, sourceImages: imagesForCollage } });
              },
              disabled: selectionCount === 0 || selectionCount > 9,
            },
          ],
        },
        addToProjects.length > 0 || finalSelection.some(isPhotoFile)
          ? {
              label: t('contextMenus.thumbnail.videoProject'),
              icon: Clapperboard,
              submenu: [
                newProjectOption,
                {
                  photoOnly: true,
                  icon: Timer,
                  label: t('video.timelapse.create'),
                  disabled: timelapsePhotos(finalSelection).length < 2,
                  onClick: () => openTimelapseDialog(finalSelection),
                },
                { type: OPTION_SEPARATOR },
                ...addToProjects,
              ],
            }
          : newProjectOption,
        { type: OPTION_SEPARATOR },
        {
          label: copyLabel,
          icon: Copy,
          onClick: () => {
            setProcess({ copiedFilePaths: inShownOrder(finalSelection), isCopied: true });
          },
          shortcut: keysActOnSelection ? 'copy_files' : undefined,
        },
        {
          icon: CopyPlus,
          label: isVideoPath(path) ? t('contextMenus.videos.duplicate') : t('contextMenus.thumbnail.duplicateImage'),
          submenu: [
            {
              label: t('contextMenus.thumbnail.virtualCopy'),
              icon: CopyPlus,
              disabled: !isSingleSelection,
              onClick: () => handleCreateVirtualCopy(finalSelection[0]),
            },
            {
              label: t('contextMenus.thumbnail.physicalCopy'),
              icon: Copy,
              disabled: !isSingleSelection,
              onClick: () => handleDuplicate(finalSelection[0]),
            },
          ],
        },
        { icon: FileEdit, label: renameLabel, onClick: () => props.handleRenameFiles(finalSelection) },
        {
          photoOnly: true,
          icon: FolderInput,
          label: isSingleSelection
            ? t('dateMoves.action')
            : `${t('library.renameSteps.moveByDate', { count: selectionCount })}…`,
          onClick: () =>
            void requestDateFolderMove(finalSelection, props.refreshImageList, props.refreshAllFolderTrees),
        },
        { type: OPTION_SEPARATOR },
        buildRatingMenu(finalSelection, keysActOnSelection),
        buildFlagMenu(finalSelection, keysActOnSelection),
        buildColorLabelMenu(finalSelection, keysActOnSelection),
        buildLocationMenu(t, path, finalSelection),
        {
          label: t('contextMenus.editor.tagging'),
          icon: Tag,
          submenu: [
            {
              customComponent: TaggingSubMenu,
              customProps: {
                paths: finalSelection,
                onKeywordsChanged: handleKeywordsChanged,
                appSettings,
              },
            },
          ],
        },
        ...(appSettings?.enableAiTagging && isPhotoFile(path)
          ? [
              {
                label: t('library.aiSearch.findSimilar'),
                icon: ScanSearch,
                disabled: !isSingleSelection,
                onClick: () => void findSimilar(finalSelection[0]),
              },
            ]
          : []),
        { type: OPTION_SEPARATOR },
        ...(isImmichAlbumId(activeAlbumId)
          ? []
          : [
              {
                label: t('library.navigator.menu.addToTarget', { name: targetName }),
                icon: CircleDot,
                shortcut: keysActOnSelection ? 'add_to_target_album' : undefined,
                onClick: () => void addToAlbum(targetId, inShownOrder(finalSelection), true),
              },
              {
                label: t('contextMenus.thumbnail.addToAlbum'),
                icon: FolderPlus,
                submenu:
                  albumTree.length > 0
                    ? buildAddToAlbumMenu(albumTree, finalSelection)
                    : [{ label: t('contextMenus.thumbnail.noAlbums'), disabled: true }],
              },
            ]),
        ...(activeAlbumId &&
        !isSmartAlbumActive &&
        !isLibraryViewId(activeAlbumId) &&
        !isPathsViewId(activeAlbumId) &&
        (!isImmichAlbumId(activeAlbumId) || immichAlbumOf(activeAlbumId))
          ? [
              {
                label: fileLabel(t, 'removeFromAlbum', finalSelection),
                icon: Trash2,
                isDestructive: true,
                onClick: handleRemoveFromAlbum,
              },
            ]
          : []),
        { type: OPTION_SEPARATOR },
        ...(isSingleSelection && canGoToFolder(path)
          ? [{ label: t('library.smartAlbum.goToFolder'), icon: Folder, onClick: () => void goToFolder(path) }]
          : []),
        {
          disabled: !isSingleSelection,
          icon: Folder,
          label: t('contextMenus.thumbnail.showExplorer'),
          onClick: () => {
            invoke(Invokes.ShowInFinder, { path: finalSelection[0] }).catch((err) =>
              toast.error(t('contextMenus.toasts.couldNotShowExplorer', { err })),
            );
          },
        },
        {
          label: resetLabel,
          icon: RotateCcw,
          submenu: [
            { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
            {
              label: hasCustomDefaults(appSettings)
                ? t('contextMenus.editor.resetToDefaults')
                : t('contextMenus.editor.confirmReset'),
              icon: Check,
              isDestructive: true,
              onClick: () => handleResetAdjustments(finalSelection),
            },
            ...(hasCustomDefaults(appSettings)
              ? [
                  {
                    label: t('contextMenus.editor.resetToNeutral'),
                    icon: Eraser,
                    isDestructive: true,
                    onClick: () => handleResetAdjustments(finalSelection, true),
                  },
                ]
              : []),
          ],
        },
        {
          label: deleteLabel,
          icon: Trash2,
          isDestructive: true,
          submenu: deleteSubmenu,
        },
      ];
      showContextMenu(event.clientX, event.clientY, mediaMenu(options, finalSelection));
    },
    [
      getCommonTags,
      buildAddToAlbumMenu,
      handleCopyAdjustments,
      handlePasteAdjustments,
      importXmpAdjustmentsForImage,
      writeMetadata,
      undoMetadata,
      undoToken,
      handleAutoAdjustments,
      buildRatingMenu,
      buildFlagMenu,
      buildColorLabelMenu,
      handleTagsChanged,
      handleResetAdjustments,
      buildEditInOptions,
      showContextMenu,
      props,
      t,
    ],
  );

  const handleFolderTreeContextMenu = useCallback(
    (event: ReactMouseEvent<HTMLElement>, path: string | null, isCurrentlyPinned?: boolean) => {
      event.preventDefault();
      event.stopPropagation();

      if (!path) {
        showContextMenu(event.clientX, event.clientY, [
          ...libraryUndoOptions(),
          {
            icon: RefreshCw,
            label: t('contextMenus.folders.refresh'),
            onClick: () => props.refreshAllFolderTrees(),
          },
        ]);
        return;
      }

      const { rootPaths, currentFolderPath, folderTrees, setLibrary } = useLibraryStore.getState();
      const { copiedFilePaths } = useProcessStore.getState();
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      const { setUI } = useUIStore.getState();
      const targetPath = path;
      const isRoot = rootPaths.includes(targetPath);
      const libraryRoot = rootContaining(useNavigatorStore.getState().roots ?? [], targetPath);
      const isUnavailable = libraryRoot?.state === 'offline';
      const isInLibrary = !!libraryRoot || rootPaths.some((root) => isPathWithin(targetPath, root));
      const copyPastedLabel = fileLabel(t, 'copyHere', copiedFilePaths);
      const movePastedLabel = fileLabel(t, 'moveHere', copiedFilePaths);

      const pinOption = isCurrentlyPinned
        ? {
            icon: PinOff,
            label: t('contextMenus.folders.unpin'),
            onClick: () => props.handleTogglePinFolder(targetPath),
          }
        : { icon: Pin, label: t('contextMenus.folders.pin'), onClick: () => props.handleTogglePinFolder(targetPath) };

      const indexedRoot = useNavigatorStore.getState().roots?.find((root) => root.path === targetPath);
      const options = [
        pinOption,
        ...(indexedRoot
          ? [
              {
                icon: RefreshCw,
                label: t('library.navigator.menu.rescan'),
                onClick: () => void rescanFolder(targetPath),
              },
            ]
          : []),
        { type: OPTION_SEPARATOR },
        {
          icon: FolderPlus,
          label: t('contextMenus.folders.newFolder'),
          onClick: () => {
            setUI({ folderActionTarget: targetPath, isCreateFolderModalOpen: true });
          },
        },
        {
          disabled: isRoot || isUnavailable,
          icon: FileEdit,
          label: t('contextMenus.folders.renameFolder'),
          onClick: () => {
            setUI({ folderActionTarget: targetPath, isRenameFolderModalOpen: true });
          },
        },
        {
          label: t('contextMenus.folders.changeIcon'),
          icon: Palette,
          submenu: albumIcons.map((iconDef) => ({
            label: iconDef.label,
            icon: iconDef.icon,
            onClick: () => {
              if (appSettings) {
                const currentIcons = appSettings.folderIcons || {};
                const newIcons = { ...currentIcons };

                if (iconDef.value) {
                  newIcons[targetPath] = iconDef.value;
                } else {
                  delete newIcons[targetPath];
                }

                handleSettingsChange({ ...appSettings, folderIcons: newIcons });
              }
            },
          })),
        },
        { type: OPTION_SEPARATOR },
        {
          disabled: copiedFilePaths.length === 0,
          icon: ClipboardPaste,
          label: t('contextMenus.folders.paste'),
          submenu: [
            {
              label: copyPastedLabel,
              onClick: () => void pasteFiles(JobKind.Copy, targetPath),
            },
            {
              label: movePastedLabel,
              disabled: copiedFilePaths.some(isImmichPath),
              onClick: () => void pasteFiles(JobKind.Move, targetPath),
            },
          ],
        },
        {
          icon: FolderInput,
          label: t('contextMenus.folders.importImages'),
          onClick: () => props.handleImportClick(targetPath),
        },
        {
          icon: FileUp,
          label: t('contextMenus.folders.importMatchingXmpSidecars'),
          onClick: () => importMatchingXmpSidecarsInFolder(targetPath),
        },
        { type: OPTION_SEPARATOR },
        {
          icon: Folder,
          label: t('contextMenus.folders.showExplorer'),
          onClick: () =>
            invoke(Invokes.ShowInFinder, { path: targetPath }).catch((err) =>
              toast.error(t('contextMenus.toasts.couldNotShowFolder', { err })),
            ),
        },
        {
          icon: SquareTerminal,
          label: t('contextMenus.folders.openTerminal'),
          onClick: () =>
            invoke(Invokes.OpenTerminalHere, { path: targetPath }).catch((err) =>
              toast.error(t('contextMenus.toasts.couldNotOpenTerminal', { err })),
            ),
        },
        {
          icon: RefreshCw,
          label: t('contextMenus.folders.refresh'),
          onClick: () => props.refreshAllFolderTrees(),
        },
        ...(libraryRoot
          ? [
              {
                icon: CopyCheck,
                label: t('library.duplicates.menu.find'),
                onClick: () => void findDuplicates({ folder: targetPath, recursive: true }, baseName(targetPath)),
              },
            ]
          : []),
        ...(isInLibrary
          ? []
          : [
              {
                icon: FolderPlus,
                label: t('library.navigator.menu.addToLibrary'),
                onClick: () => void addFolderToLibrary(targetPath),
              },
            ]),
        isRoot
          ? {
              icon: FolderMinus,
              label: t('contextMenus.folders.removeRoot'),
              isDestructive: true,
              onClick: () => {
                const newRoots = rootPaths.filter((r: string) => r !== targetPath);
                const newFolderTrees = folderTrees.filter((tree) => tree.path !== targetPath);

                const isCurrentInTarget =
                  currentFolderPath === targetPath ||
                  currentFolderPath?.startsWith(targetPath + '/') ||
                  currentFolderPath?.startsWith(targetPath + '\\');

                const updates: {
                  rootPaths: string[];
                  folderTrees: typeof newFolderTrees;
                  currentFolderPath?: null;
                  imageList?: [];
                  libraryActivePath?: null;
                  multiSelectedPaths?: string[];
                  selectionAnchorPath?: null;
                } = {
                  rootPaths: newRoots,
                  folderTrees: newFolderTrees,
                };

                if (isCurrentInTarget) {
                  updates.currentFolderPath = null;
                  updates.imageList = [];
                  updates.libraryActivePath = null;
                  updates.multiSelectedPaths = [];
                  updates.selectionAnchorPath = null;
                  props.handleBackToLibrary();
                }

                setLibrary(updates);

                const { appSettings, handleSettingsChange } = useSettingsStore.getState();
                if (appSettings) {
                  const newSettings = { ...appSettings, rootFolders: newRoots };
                  if (newRoots.length === 0) {
                    newSettings.lastRootPath = null;
                    newSettings.lastFolderState = null;
                  } else if (newSettings.lastRootPath === targetPath) {
                    newSettings.lastRootPath = newRoots[0];
                  }

                  if (isCurrentInTarget) {
                    newSettings.lastFolderState = null;
                  }

                  handleSettingsChange(newSettings);
                  if (indexedRoot) void removeFolderFromLibrary(indexedRoot);
                }
              },
            }
          : {
              icon: Trash2,
              isDestructive: true,
              disabled: isUnavailable,
              label: t('contextMenus.folders.deleteFolder'),
              submenu: [
                { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
                {
                  label: t('contextMenus.folders.confirm'),
                  icon: Check,
                  isDestructive: true,
                  onClick: async () => {
                    try {
                      let kept = false;
                      await followProjectDelete(
                        [targetPath],
                        async () => {
                          const result = await trashOrAskPermanent(
                            'folder',
                            () => invoke<DeleteOutcome>(Invokes.DeleteFolder, { path: targetPath }),
                            () => invoke(Invokes.DeleteFolderPermanently, { path: targetPath }),
                          );
                          kept = result.declined;
                        },
                        () => (kept ? [] : [targetPath]),
                      );
                      if (kept) {
                        toast.info(t('permanentDelete.kept', { count: 1 }));
                        return;
                      }
                      await refreshAlbumTree();

                      const isCurrentInTarget =
                        currentFolderPath === targetPath ||
                        currentFolderPath?.startsWith(targetPath + '/') ||
                        currentFolderPath?.startsWith(targetPath + '\\');

                      if (isCurrentInTarget) {
                        props.handleBackToLibrary();
                        setLibrary({
                          currentFolderPath: null,
                          imageList: [],
                          libraryActivePath: null,
                          multiSelectedPaths: [],
                          selectionAnchorPath: null,
                        });

                        const { appSettings, handleSettingsChange } = useSettingsStore.getState();
                        if (appSettings) {
                          handleSettingsChange({ ...appSettings, lastFolderState: null });
                        }
                      } else if (
                        currentFolderPath &&
                        (currentFolderPath.startsWith('Album: ') ||
                          targetPath.startsWith(currentFolderPath + '/') ||
                          targetPath.startsWith(currentFolderPath + '\\'))
                      ) {
                        props.refreshImageList();
                      }

                      props.refreshAllFolderTrees();
                    } catch (err) {
                      toast.error(t('contextMenus.toasts.failedDeleteFolder', { err }));
                    }
                  },
                },
              ],
            },
      ];
      if (isOfflineFolder(targetPath)) {
        const isShown = useLibraryStore.getState().offlineFolder?.path === targetPath;
        showContextMenu(event.clientX, event.clientY, [
          isShown
            ? { label: t('contextMenus.library.refreshView'), icon: RefreshCw, onClick: props.handleLibraryRefresh }
            : { label: t('contextMenus.folders.refresh'), icon: RefreshCw, onClick: props.refreshAllFolderTrees },
          { label: t('library.offline.actionUnavailable'), disabled: true },
          // Removing a root only changes the library settings; it is the last of the options.
          ...(isRoot ? options.slice(-1) : []),
        ]);
        return;
      }
      showContextMenu(event.clientX, event.clientY, options);
    },
    [props, showContextMenu, albumIcons, importMatchingXmpSidecarsInFolder, libraryUndoOptions, t],
  );

  const handleAlbumTreeContextMenu = useCallback(
    (event: ReactMouseEvent<HTMLElement>, item: AlbumItem | null) => {
      event.preventDefault();
      event.stopPropagation();

      const { setUI } = useUIStore.getState();
      const { albumTree, activeAlbumId } = useLibraryStore.getState();

      const importLightroomCollections = async () => {
        const catalog = await openDialog({
          multiple: false,
          filters: [{ name: t('contextMenus.albums.lightroomCatalog'), extensions: ['lrcat'] }],
          title: t('contextMenus.albums.selectLightroomCatalog'),
        });
        if (typeof catalog === 'string') setUI({ lightroomImportCatalog: catalog });
      };

      const { selectedAlbumIds } = useNavigatorStore.getState();
      const selected = selectedAlbumIds.filter((id) => findAlbumItem(albumTree, id));
      const ids = item ? (selected.includes(item.id) ? selected : [item.id]) : [];
      const isBatch = ids.length > 1;
      const hasNested = ids.some((id) => {
        const entry = findAlbumItem(albumTree, id);
        return entry?.type === 'group' && entry.children.length > 0;
      });
      const parents = new Set(ids.map((id) => albumParentId(albumTree, id)));
      const currentParentId = parents.size === 1 ? [...parents][0] : undefined;

      const buildMoveSubmenu = (nodes: AlbumItem[]): Option[] => {
        const opts: Option[] = [];
        nodes.forEach((n) => {
          if (n.type === 'group' && !ids.includes(n.id)) {
            const isCurrentParent = n.id === currentParentId;
            const subOpts = buildMoveSubmenu((n as AlbumGroup).children);

            const customIconDef = n.icon ? albumIcons.find((i) => i.value === n.icon) : null;
            const ResolvedIcon = customIconDef?.icon || Folder;

            if (subOpts.length > 0) {
              opts.push({
                label: n.name,
                icon: ResolvedIcon,
                submenu: [
                  {
                    label: isCurrentParent ? t('contextMenus.albums.alreadyHere') : t('contextMenus.albums.moveHere'),
                    icon: Check,
                    disabled: isCurrentParent,
                    onClick: isCurrentParent ? undefined : () => void moveAlbums(ids, n.id),
                  },
                  { type: OPTION_SEPARATOR },
                  ...subOpts,
                ],
              });
            } else {
              opts.push({
                label: isCurrentParent ? t('contextMenus.albums.current', { name: n.name }) : n.name,
                icon: ResolvedIcon,
                disabled: isCurrentParent,
                onClick: isCurrentParent ? undefined : () => void moveAlbums(ids, n.id),
              });
            }
          }
        });
        return opts;
      };

      const moveOptions = buildMoveSubmenu(albumTree);
      const isAtRoot = currentParentId === null;
      const isMoveDisabled = moveOptions.length === 0 && isAtRoot;
      const newItemParent = !item
        ? null
        : item.type === 'group'
          ? item.id
          : (albumParentId(albumTree, item.id) ?? null);

      const options: Option[] = [
        ...(item ? [] : libraryUndoOptions()),
        ...(item?.id.startsWith('lightroom-import:') && !isBatch
          ? [
              {
                label: t('contextMenus.albums.relinkLightroom'),
                icon: FolderSearch,
                onClick: () => void importLightroomCollections().catch((error) => toast.error(String(error))),
              },
              { type: OPTION_SEPARATOR },
            ]
          : []),
        ...(!item
          ? [
              {
                label: t('contextMenus.albums.importLightroom'),
                icon: Database,
                onClick: () => void importLightroomCollections().catch((error) => toast.error(String(error))),
              },
              { type: OPTION_SEPARATOR },
            ]
          : []),
        ...albumCreateOptions(t, item?.id || null, newItemParent),
        ...(item
          ? [
              { type: OPTION_SEPARATOR },
              {
                label:
                  item.type === 'group' ? t('contextMenus.albums.renameGroup') : t('contextMenus.albums.renameAlbum'),
                icon: FileEdit,
                disabled: isBatch || item.id === OPENED_ALBUM_ID,
                onClick: () => setUI({ albumActionTarget: item.id, isRenameAlbumModalOpen: true }),
              },
              ...(item.type === 'album' && !isBatch && !isImmichAlbumId(item.id)
                ? item.kind === 'smart'
                  ? [
                      {
                        label: t('library.smartAlbum.editTitle'),
                        icon: Edit,
                        onClick: () => openSmartAlbumEditor({ id: item.id, name: item.name, rule: item.rule ?? '' }),
                      },
                    ]
                  : [
                      {
                        label: t('library.navigator.menu.setTargetAlbum'),
                        icon: Folder,
                        disabled: item.id === OPENED_ALBUM_ID || targetAlbumId() === item.id,
                        onClick: () => setTargetAlbum(item.id),
                      },
                    ]
                : []),
              ...(item.type === 'album' && !isBatch && !isImmichAlbumId(item.id)
                ? [
                    {
                      label: t('library.duplicates.menu.find'),
                      icon: CopyCheck,
                      onClick: () => void findAlbumDuplicates(item),
                    },
                  ]
                : []),
              ...(item.type === 'smart' && !isBatch
                ? [
                    {
                      label: t('library.smartAlbums.editRules'),
                      icon: Edit,
                      onClick: async () => {
                        if (activeAlbumId !== item.id) {
                          await props.handleSelectAlbum(item.id, item.name, []);
                        }
                        if (!editSmartAlbumRules(item)) {
                          toast.error(t('library.smartAlbums.unsupportedVersion'));
                        }
                      },
                    },
                    {
                      label: t('library.smartAlbums.updateFromCurrent'),
                      icon: RefreshCw,
                      disabled: activeAlbumId !== item.id,
                      tooltip:
                        activeAlbumId === item.id
                          ? t('library.smartAlbums.updateTooltip')
                          : t('library.smartAlbums.openToUpdate'),
                      onClick: async () => {
                        try {
                          await updateSmartAlbumFromCurrentView(item.id);
                          toast.success(t('library.smartAlbums.updated'));
                        } catch (error) {
                          toast.error(t('library.smartAlbums.updateFailed', { error: String(error) }));
                        }
                      },
                    },
                  ]
                : []),
              {
                label: t('contextMenus.folders.changeIcon'),
                icon: Palette,
                submenu: albumIcons.map((iconDef) => ({
                  label: iconDef.label,
                  icon: iconDef.icon,
                  onClick: () => void setAlbumIcon(ids, iconDef.value),
                })),
              },
              {
                label: t('contextMenus.albums.moveTo'),
                icon: FolderInput,
                disabled: isMoveDisabled,
                submenu: isMoveDisabled
                  ? []
                  : [
                      {
                        label: isAtRoot ? t('contextMenus.albums.alreadyAtRoot') : t('contextMenus.albums.rootDir'),
                        icon: Home,
                        disabled: isAtRoot,
                        onClick: isAtRoot ? undefined : () => void moveAlbums(ids, null),
                      },
                      ...(moveOptions.length > 0 ? [{ type: OPTION_SEPARATOR }, ...moveOptions] : []),
                    ],
              },
              { type: OPTION_SEPARATOR },
              {
                label: isBatch
                  ? t('library.navigator.menu.deleteItems', { count: ids.length })
                  : item.type === 'group'
                    ? t('contextMenus.albums.deleteGroup')
                    : item.type === 'smart'
                      ? t('library.smartAlbums.delete')
                      : t('contextMenus.albums.deleteAlbum'),
                icon: Trash2,
                isDestructive: true,
                submenu: [
                  { label: t('contextMenus.editor.cancel'), icon: X, onClick: () => {} },
                  {
                    label: isBatch
                      ? t('library.navigator.menu.deleteItems', { count: ids.length })
                      : item.type === 'smart'
                        ? t('library.smartAlbums.confirmDelete')
                        : item.type === 'album'
                          ? t('contextMenus.albums.confirmDeleteAlbum')
                          : item.children.length > 0
                            ? t('contextMenus.albums.confirmDeleteGroupNested')
                            : t('contextMenus.albums.confirmDeleteGroupEmpty'),
                    icon: Check,
                    isDestructive: true,
                    tooltip: isBatch && hasNested ? t('contextMenus.albums.confirmDeleteGroupNested') : undefined,
                    onClick: () => deleteAlbums(ids),
                  },
                ],
              },
            ]
          : []),
      ];

      showContextMenu(event.clientX, event.clientY, options);
    },
    [showContextMenu, albumIcons, libraryUndoOptions, t],
  );

  const handleMainLibraryContextMenu = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      event.preventDefault();
      event.stopPropagation();

      if (useLibraryStore.getState().offlineFolder) {
        showContextMenu(event.clientX, event.clientY, [
          { label: t('contextMenus.library.refreshView'), icon: RefreshCw, onClick: props.handleLibraryRefresh },
          { label: t('library.offline.actionUnavailable'), disabled: true },
        ]);
        return;
      }

      const { copiedFilePaths } = useProcessStore.getState();
      const { currentFolderPath, activeAlbumId, albumTree, imageList } = useLibraryStore.getState();

      const numCopied = copiedFilePaths.length;
      const copyPastedLabel = fileLabel(t, 'copyHere', copiedFilePaths);
      const movePastedLabel = fileLabel(t, 'moveHere', copiedFilePaths);
      const addCopiedToAlbumLabel = fileLabel(t, 'addCopiedToAlbum', copiedFilePaths);

      const isAlbumView = !!activeAlbumId;
      const isSmartAlbumView = activeAlbumId ? findAlbumItem(albumTree, activeAlbumId)?.type === 'smart' : false;

      const pasteOption = isAlbumView
        ? {
            label: addCopiedToAlbumLabel,
            icon: ClipboardPaste,
            disabled: copiedFilePaths.length === 0 || isSmartAlbumView,
            tooltip: isSmartAlbumView ? t('library.smartAlbums.manualMembershipDisabled') : undefined,
            onClick: async () => {
              if (!isImmichAlbumId(activeAlbumId)) return addToAlbum(activeAlbumId, copiedFilePaths);
              try {
                await invoke(Invokes.AddToAlbum, { albumId: activeAlbumId, paths: copiedFilePaths });
                console.log(`Added ${numCopied} image(s) to album`);
                await loadAlbumTree();
                await props.refreshImageList();
              } catch (err) {
                toast.error(t('contextMenus.toasts.failedAddToAlbum', { err: errorText(err) }));
              }
            },
          }
        : {
            label: t('contextMenus.folders.paste'),
            icon: ClipboardPaste,
            disabled: copiedFilePaths.length === 0,
            submenu: [
              {
                label: copyPastedLabel,
                disabled: !currentFolderPath,
                onClick: () => void (currentFolderPath && pasteFiles(JobKind.Copy, currentFolderPath)),
              },
              {
                label: movePastedLabel,
                disabled: copiedFilePaths.some(isImmichPath),
                onClick: () => void pasteFiles(JobKind.Move, currentFolderPath as string),
              },
            ],
          };

      const options = [
        ...libraryUndoOptions(),
        { label: t('contextMenus.library.refreshView'), icon: RefreshCw, onClick: props.handleLibraryRefresh },
        { type: OPTION_SEPARATOR },
        pasteOption,
        {
          icon: FolderInput,
          label: t('contextMenus.folders.importImages'),
          onClick: () => props.handleImportClick(currentFolderPath as string),
          disabled: !currentFolderPath || isAlbumView,
        },
        {
          icon: Clapperboard,
          label: t('contextMenus.library.newVideoProject'),
          disabled: !canCreateFrom(useLibraryStore.getState().multiSelectedPaths),
          shortcut: 'new_video_project',
          onClick: newVideoProject,
        },
        {
          icon: Copy,
          label: t('contextMenus.library.findDuplicates'),
          disabled: imageList.filter((image) => !image.is_virtual_copy).length < 2,
          onClick: () =>
            useUIStore.getState().setUI({
              duplicatesModalState: {
                isOpen: true,
                paths: imageList.filter((image) => !image.is_virtual_copy).map((image) => image.path),
              },
            }),
        },
        {
          icon: Images,
          label: t('contextMenus.merge.allBrackets'),
          disabled: imageList.length < 2,
          onClick: () => openHdrBrackets(useLibraryStore.getState().multiSelectedPaths),
        },
        { type: OPTION_SEPARATOR },
        {
          icon: Trash2,
          label: t('contextMenus.library.deleteRejected'),
          isDestructive: true,
          disabled: !imageList.some((image) => image.flag === ImageFlag.Reject),
          onClick: props.handleDeleteRejected,
          shortcut: 'delete_rejected',
        },
      ];

      showContextMenu(event.clientX, event.clientY, options);
    },
    [props, showContextMenu, libraryUndoOptions, t],
  );

  const handleFolderDrop = useCallback(
    (point: { x: number; y: number }, destination: string, source: { paths: string[] } | { folder: string }) => {
      if ('paths' in source && source.paths.length === 0) return;
      showContextMenu(point.x, point.y, [
        {
          icon: FolderInput,
          label: t('contextMenus.folders.moveFolderHere'),
          onClick: () =>
            void ('folder' in source ? moveFolder(source.folder, destination) : moveFiles(source.paths, destination)),
        },
        {
          icon: Copy,
          label: t('contextMenus.folders.copyFolderHere'),
          onClick: () =>
            void ('folder' in source
              ? copyFolder(source.folder, destination)
              : copyFilesInto(source.paths, destination, { inPlace: true, alwaysSummary: true })),
        },
      ]);
    },
    [showContextMenu, t],
  );

  return {
    handleFolderDrop,
    handleEditorContextMenu,
    handleThumbnailContextMenu,
    handleFolderTreeContextMenu,
    handleAlbumTreeContextMenu,
    handleMainLibraryContextMenu,
  };
}
