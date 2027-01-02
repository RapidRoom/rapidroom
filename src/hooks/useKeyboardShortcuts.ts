import { setDenoiseMark, useDenoiseQueueStore } from '../store/useDenoiseQueueStore';
import { useCallback, useEffect, useRef } from 'react';
import { toast } from 'react-toastify';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { ImageFile, ImageFlag } from '../types/library';
import { Panel } from '../types/ui';
import { MAX_BRUSH_SIZE } from '../utils/maskUtils';
import { ExifOverlay, LibraryDisplayMode, LibraryViewMode } from '../types/settings';
import { ToolType } from '../types/masks';
import {
  REDO_ALT,
  comboCandidates,
  comboMapFor,
  refreshKeyboardLayout,
  speedEditKeyCode,
} from '../utils/keyboardUtils';
import {
  canvasToolState,
  cancelCanvasTool,
  getZoomContentSize,
  getZoomPercent,
  useEditorStore,
} from '../store/useEditorStore';
import { LibraryGridLayout, useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import {
  isPanelVisible,
  OPEN_DIALOG,
  toggleBottomPanel,
  toggleSidePanel,
  toggleTimeline,
  usableActivePanel,
  useUIStore,
} from '../store/useUIStore';
import { canMergeHdr, mergeHdrWithLastSettings } from '../store/rapidroomHdrQueue';
import { useProcessStore } from '../store/useProcessStore';
import { applyCrop, cancelCrop, debouncedSetHistory, useEditorActions } from './useEditorActions';
import { createResetAdjustmentsWithLensDefaults } from '../utils/rawLensDefaults';
import { rememberAppliedStyleStack } from '../utils/appliedPreset';
import { editStack } from '../utils/photoStacks';
import { cullingComparison, useLibraryActions } from './useLibraryActions';
import { computeCurrentSortedLibrary } from './useSortedLibrary';
import { favoritePresetShortcutActions, useFavoritePresetCatalog } from './rapidroom/useFavoritePresetShortcuts';
import { isFavoritePresetAction } from '../utils/rapidroom/presetShortcuts';
import { locationActions } from '../utils/rapidroom/photoLocations';
import { editorPhotoPath } from '../utils/rapidroom/failedPhoto';
import { canCopyPicture, copyPicture } from '../utils/rapidroom/copyPicture';
import { pointColorScope, selectedPointColorTarget, removePointColor } from '../utils/pointColorCommands';
import { executeAppAction, isAppActionAvailable, registerAppActions } from '../utils/appActions';
import { fitPercent as getFitPercent, getDpr, percentFromTransform, stepZoomIn, stepZoomOut } from '../utils/zoom';
import {
  blocksPhotoAction,
  canOpenInEditor,
  isVideoRetouch,
  newVideoProject,
  openProjectSwitcher,
  photoEditHistory,
  programCanvas,
  projectMediaRating,
  shortcutEditorState,
  videoEscape,
  videoShortcutMatcher,
  isPhotoFile,
} from '../store/videoIntegration';
import { stopStepCompare } from '../store/useCompareStep';
import { coverFirst, inShownOrder } from '../utils/rapidroom/shownOrder';
import { isStepCompareOpen } from '../utils/rapidroom/compareStep';
import { deleteActivePenPoint, hasActivePenPoint } from '../components/panel/editor/overlays/ShapeMaskOverlay';
import { shortcutTargets, toggleSetKeyword } from '../store/useOrganizeStore';
import { isPathsViewId, targetAlbumId } from '../store/useNavigatorStore';
import { addToAlbum } from '../utils/libraryOps';
import { isImmichAlbumId } from '../utils/immichApi';
import { toggleFocusPeaking } from './useRapidRoomFocusPeaking';
import { toggleSpotsView } from './rapidroom/useSpotsView';
import { toggleAfPoints } from './useAfPoints';
import { openMatchLook } from '../utils/rapidroom/matchLook';
import { nextVariantPath } from '../utils/photoVariants';
import { neighbourFolderPhoto } from '../utils/folderNavigation';
import {
  isPresentationImage,
  presentationAction,
  startPresentation,
  stepPresentation,
  togglePresentationPlayback,
} from '../utils/libraryPresentation';

// Use the requested transform so repeated key presses do not wait for the
// debounced display-size readout to catch up.
const getCurrentZoomPercent = (editor: { baseRenderSize?: { renderScale: number }; zoom: number }): number => {
  const renderScale = editor.baseRenderSize?.renderScale;
  return renderScale && renderScale > 0 ? percentFromTransform(renderScale, editor.zoom, getDpr()) : 1;
};

const SPEED_EDIT_IMAGE_DIRECTIONS: Record<string, number> = { KeyQ: -1, KeyE: 1 };
export const NON_TEXT_INPUT_TYPES = new Set([
  'checkbox',
  'radio',
  'range',
  'button',
  'submit',
  'reset',
  'color',
  'file',
]);

let fullscreenChange: Promise<void> = Promise.resolve();

// What switches or steps through states would end up anywhere while its key is held. The same stars or colour
// label again take them away, and with auto-advance a held star key would rate one photo after the other.
const isOnePerPress = (action: string) =>
  /^(toggle|cycle|keyword_set|rate|color_label)_/.test(action) ||
  ['show_original', 'select_all', 'add_to_target_album'].includes(action) ||
  isFavoritePresetAction(action);

const presentationTarget = () => {
  const show = useUIStore.getState().libraryPresentation;
  if (!show) return undefined;
  const path = show.readyPath;
  return path && useLibraryStore.getState().imageList.some((image) => image.path === path) ? [path] : [];
};

// In Culling, star, flag, colour and keyword keys change the active one of the shown photos, like in Lightroom.
const comparisonTarget = () => {
  const comparison = cullingComparison();
  if (!comparison) return undefined;
  useLibraryStore.getState().setLibrary({ libraryActivePath: comparison.active });
  return [comparison.active];
};

const ratingKeyTarget = () => presentationTarget() ?? comparisonTarget();

const getParentFolder = (path: string) => {
  const physicalPath = path.split('?vc=')[0];
  const separator = Math.max(physicalPath.lastIndexOf('/'), physicalPath.lastIndexOf('\\'));
  return separator === -1 ? '' : physicalPath.slice(0, separator);
};

interface KeyboardShortcutsProps {
  sortedImageList: Array<ImageFile>;
  handleBackToLibrary(): void;
  handleDeleteSelected(): void;
  handleDeleteRejected(): void;
  handleGoHome(): void;
  handleImageSelect(path: string, openInEditor?: boolean): void;
  handlePasteFiles(str: string): void;
  handleZoomChange(zoomValue: number, fitToWindow?: boolean): void;
}

export const useKeyboardShortcuts = ({
  sortedImageList,
  handleBackToLibrary,
  handleDeleteSelected,
  handleDeleteRejected,
  handleGoHome,
  handleImageSelect,
  handlePasteFiles,
  handleZoomChange,
}: KeyboardShortcutsProps) => {
  const {
    handleRotate,
    handleAutoStraighten,
    handleCopyAdjustments,
    handlePasteAdjustments,
    toggleCompare,
    toggleBeforeAfter,
    handleAutoAdjustments,
    setAdjustments,
    handleCropOrientationToggle,
    handleEnableAdjustments,
  } = useEditorActions();
  const { handleRate, handleSetFlag, handleToggleFlag, handleSetColorLabel, handleClearSelection } =
    useLibraryActions();
  const toggleFlag = (flag: ImageFlag) => {
    const target = presentationTarget();
    if (target) return handleToggleFlag(flag, target);
    const media = projectMediaRating();
    if (media) media.toggleFlag(flag);
    else handleToggleFlag(flag, comparisonTarget());
  };
  const setFlag = (flag: ImageFlag | null) => {
    const target = presentationTarget();
    if (target) return handleSetFlag(flag, target);
    const media = projectMediaRating();
    if (media) media.setFlag(flag);
    else handleSetFlag(flag, comparisonTarget());
  };

  useFavoritePresetCatalog();

  const sortedListRef = useRef(sortedImageList);
  useEffect(() => {
    sortedListRef.current = sortedImageList;
  }, [sortedImageList]);

  useEffect(() => {
    void refreshKeyboardLayout();
    window.addEventListener('focus', refreshKeyboardLayout);
    return () => window.removeEventListener('focus', refreshKeyboardLayout);
  }, []);

  const handleCopyImagePaths = useCallback(async (paths: Array<string>) => {
    const physicalPaths = [...new Set(paths.map((path) => path.split('?vc=')[0]))];
    if (physicalPaths.length === 0) {
      return;
    }
    try {
      await navigator.clipboard.writeText(physicalPaths.join('\n'));
    } catch (err) {
      console.error('Failed to copy image path to clipboard', err);
      toast.error(`Failed to copy path: ${err}`);
    }
  }, []);

  const keybindSettings = useSettingsStore((state) => state.appSettings?.keybinds);
  const shortcutPlatform = useSettingsStore((state) => state.osPlatform);
  const lightroomKeymap = useSettingsStore((state) => !!state.appSettings?.lightroomKeymap);
  useEffect(() => {
    const getStoreState = () => {
      const ui = useUIStore.getState();
      return {
        editor: shortcutEditorState(useEditorStore.getState(), ui),
        library: useLibraryStore.getState(),
        ui,
        settings: useSettingsStore.getState(),
        process: useProcessStore.getState(),
      };
    };
    type StoreState = ReturnType<typeof getStoreState>;
    interface ShortcutAction {
      shouldFire?: (state: StoreState) => boolean;
      execute: (event: KeyboardEvent, state: StoreState) => void;
    }
    interface BuiltinShortcut {
      match(event: KeyboardEvent, state: StoreState): boolean;
      execute(event: KeyboardEvent, state: StoreState): void;
    }

    const { appSettings, osPlatform } = useSettingsStore.getState();
    const comboMap = comboMapFor('photo', appSettings?.keybinds, osPlatform);
    const masksComboMap = comboMapFor('masks', appSettings?.keybinds, osPlatform);
    const retouchComboMap = comboMapFor('retouch', appSettings?.keybinds, osPlatform);
    const matchVideoShortcut = videoShortcutMatcher(appSettings?.keybinds, osPlatform);
    const videoShortcut = (e: KeyboardEvent, s: StoreState) =>
      s.ui.activeView === 'editor' ? matchVideoShortcut(e) : null;

    // Also one that it can't open: the keys go on from there.
    const hasEditorPhoto = (s: StoreState) => s.ui.activeView === 'editor' && !!editorPhotoPath();

    const selectAdjacentImage = (s: StoreState, direction: number) => {
      const list = sortedListRef.current;
      const listIndex = getPreviewIndex(s);
      const currentIndex = listIndex === -1 && direction < 0 ? 0 : listIndex;
      for (let step = 1; step < list.length; step++) {
        const { path } = list[(currentIndex + direction * step + list.length * step) % list.length];
        if (!canOpenInEditor(path)) continue;
        handleImageSelect(path, true);
        return;
      }
    };

    const selectNeighbourFolder = (s: StoreState, direction: 1 | -1) => {
      const current = editorPhotoPath();
      if (!current) return;
      const path = neighbourFolderPhoto(sortedListRef.current, current, direction, canOpenInEditor);
      if (path) handleImageSelect(path, true);
    };

    // The one photo "Copy picture" takes: the open one, or the library's active one.
    const pictureToCopy = (s: StoreState) => {
      const path =
        s.ui.activeView === 'editor'
          ? s.editor.selectedImage?.path
          : (s.library.libraryActivePath ?? s.library.multiSelectedPaths[0]);
      return path && canCopyPicture(path, s.settings.osPlatform) ? path : null;
    };

    const getImagePathsForCopy = (s: StoreState): Array<string> => {
      if (s.editor.selectedImage) {
        return [s.editor.selectedImage.path];
      }
      const { libraryActivePath, multiSelectedPaths } = s.library;
      if (multiSelectedPaths.length > 0) return inShownOrder(multiSelectedPaths);
      return libraryActivePath ? [libraryActivePath] : [];
    };

    const activateShownPhoto = (path: string) => {
      useLibraryStore.getState().setLibrary({ libraryActivePath: path });
      handleImageSelect(path, false);
    };

    const rateAndAdvance = (rating: number) => {
      const s = getStoreState();
      if (s.ui.libraryPresentation) {
        handleRate(rating, presentationTarget());
        return;
      }
      const media = projectMediaRating();
      if (media) {
        media.rate(rating);
        return;
      }
      const comparison = cullingComparison();
      if (comparison) {
        handleRate(rating, comparisonTarget());
        const place = comparison.shown.indexOf(comparison.active);
        const next = place === -1 ? undefined : comparison.shown[place + 1];
        if (!s.settings.appSettings?.autoAdvanceOnRate || !next) return;
        // A photo that leaves the filter hands over by itself.
        const isListed = computeCurrentSortedLibrary().some((image) => image.path === comparison.active);
        if (isListed) activateShownPhoto(next);
        return;
      }
      const list = sortedListRef.current;
      const isEditor = s.ui.activeView === 'editor';
      const currentPath = isEditor ? editorPhotoPath() : s.library.libraryActivePath;
      const currentIndex = currentPath ? list.findIndex((img) => img.path === currentPath) : -1;
      const nextImage = currentIndex === -1 ? undefined : list[currentIndex + 1];

      handleRate(rating);

      if (!s.settings.appSettings?.autoAdvanceOnRate || !nextImage) return;
      const ratedCount = s.library.multiSelectedPaths.length || (s.editor.selectedImage ? 1 : 0);
      if (ratedCount !== 1) return;
      if (isEditor) {
        handleImageSelect(nextImage.path, true);
      } else {
        s.library.setLibrary({ libraryActivePath: nextImage.path, multiSelectedPaths: [nextImage.path] });
        handleImageSelect(nextImage.path, false);
      }
    };

    const pointTarget = (s: StoreState) => {
      const scope = pointColorScope(
        s.editor.adjustments,
        s.ui.activePanel === Panel.Masks,
        s.editor.activeMaskContainerId,
      );
      return scope === undefined
        ? null
        : selectedPointColorTarget(s.editor.adjustments, scope, s.editor.selectedPointColorId);
    };
    const getPreviewIndex = (s: StoreState) => {
      const findIndex = (path: string | null | undefined) => {
        if (!path) return -1;
        const exactIndex = sortedListRef.current.findIndex((img) => img.path === path);
        if (exactIndex >= 0 || path.includes('?vc=')) return exactIndex;
        // An external open can select the original while only a virtual copy is visible.
        return sortedListRef.current.findIndex((img) => img.path.split('?vc=')[0] === path);
      };
      const requestedIndex = findIndex(s.library.libraryActivePath);
      return requestedIndex >= 0 ? requestedIndex : findIndex(s.editor.selectedImage?.path);
    };

    const actions: Record<string, ShortcutAction> = {
      ...favoritePresetShortcutActions(setAdjustments),
      ...locationActions,
      point_color_picker: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' &&
          !!s.editor.selectedImage?.isReady &&
          pointColorScope(s.editor.adjustments, s.ui.activePanel === Panel.Masks, s.editor.activeMaskContainerId) !==
            undefined,
        execute: (_event: unknown, s: StoreState) => {
          const scope = pointColorScope(
            s.editor.adjustments,
            s.ui.activePanel === Panel.Masks,
            s.editor.activeMaskContainerId,
          );
          if (scope === undefined) return;
          if (scope === null) {
            s.ui.setPanel(Panel.Adjustments);
            s.ui.setUI({
              collapsibleSectionsState: { ...s.ui.collapsibleSectionsState, color: true },
              isColorMixerExpanded: true,
            });
          }
          s.editor.setEditor({
            ...canvasToolState({ isPointColorPickerActive: true }),
            pointColorPickerMaskId: scope,
          });
        },
      },
      remove_point_color: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady && !!pointTarget(s),
        execute: (_event: unknown, s: StoreState) => {
          const target = pointTarget(s);
          if (!target) return;
          debouncedSetHistory.flush();
          setAdjustments(removePointColor(useEditorStore.getState().adjustments, target));
          debouncedSetHistory.flush();
          s.editor.setEditor({ selectedPointColorId: null, isPointColorPickerActive: false });
        },
      },
      reset_adjustments: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady,
        execute: async (_event: unknown, s: StoreState) => {
          const image = s.editor.selectedImage;
          const before = s.editor.adjustments;
          try {
            const reset = await createResetAdjustmentsWithLensDefaults(image);
            const current = useEditorStore.getState();
            if (current.selectedImage !== image || !current.selectedImage?.isReady || current.adjustments !== before)
              return;
            debouncedSetHistory.flush();
            void rememberAppliedStyleStack(current.selectedImage.path, null, reset);
            setAdjustments(() => reset, 'Reset adjustments');
            debouncedSetHistory.flush();
          } catch (error) {
            toast.error(`Failed to reset adjustments: ${error}`);
          }
        },
      },
      auto_adjustments: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady,
        execute: () => handleAutoAdjustments(),
      },
      match_look: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady && isPhotoFile(s.editor.selectedImage.path),
        execute: openMatchLook,
      },
      white_balance_picker: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady,
        execute: (_event: unknown, s: StoreState) => {
          s.ui.setPanel(Panel.Adjustments);
          s.editor.setEditor({ isWbPickerActive: true, wbPickerMaskId: null, mixerPickerProperty: null });
        },
      },
      color_mixer_picker: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady,
        execute: (_event: unknown, s: StoreState) => {
          s.ui.setPanel(Panel.Adjustments);
          s.editor.setEditor({ mixerPickerProperty: 'hue', isWbPickerActive: false });
        },
      },
      open_library: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor',
        execute: (event: KeyboardEvent) => {
          event.preventDefault();
          handleBackToLibrary();
        },
      },
      open_develop: {
        shouldFire: (s: StoreState) => !!(s.editor.selectedImage?.path || s.library.libraryActivePath),
        execute: (event: KeyboardEvent, s: StoreState) => {
          event.preventDefault();
          const path =
            s.ui.activeView === 'library'
              ? (s.library.libraryActivePath ?? s.editor.selectedImage?.path)
              : s.editor.selectedImage?.path;
          if (s.ui.activeView !== 'editor' && path) handleImageSelect(path, true);
          s.ui.setPanel(Panel.Adjustments);
        },
      },
      toggle_before_after: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleBeforeAfter();
        },
      },
      toggle_clipping: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage?.isReady,
        execute: (event: KeyboardEvent) => {
          event.preventDefault();
          setAdjustments((prev) => ({ ...prev, showClipping: !prev.showClipping }));
        },
      },
      open_image: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'library' && s.library.libraryActivePath !== null,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          handleImageSelect(s.library.libraryActivePath!, true);
        },
      },
      copy_adjustments: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleCopyAdjustments();
        },
      },
      paste_adjustments: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handlePasteAdjustments();
        },
      },
      copy_image_path: {
        shouldFire: (s: StoreState) => getImagePathsForCopy(s).length > 0,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          handleCopyImagePaths(getImagePathsForCopy(s));
        },
      },
      copy_picture: {
        shouldFire: (s: StoreState) => pictureToCopy(s) !== null,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const path = pictureToCopy(s);
          if (path) void copyPicture(path);
        },
      },
      copy_files: {
        shouldFire: (s: StoreState) => s.library.multiSelectedPaths.length > 0,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.process.setProcess({ copiedFilePaths: inShownOrder(s.library.multiSelectedPaths) });
        },
      },
      paste_files: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handlePasteFiles('copy');
        },
      },
      select_all: {
        shouldFire: () => sortedListRef.current.length > 0,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const selected = new Set(s.library.multiSelectedPaths);
          if (sortedListRef.current.every((f: ImageFile) => selected.has(f.path))) {
            handleClearSelection();
            return;
          }
          s.library.setLibrary({ multiSelectedPaths: sortedListRef.current.map((f: ImageFile) => f.path) });
          if (s.ui.activeView === 'library') {
            const lastPath = sortedListRef.current[sortedListRef.current.length - 1].path;
            s.library.setLibrary({ libraryActivePath: lastPath });
            handleImageSelect(lastPath, false);
          }
        },
      },
      delete_selected: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView !== 'editor' || (!s.editor.activeMaskContainerId && !s.editor.activeAiPatchContainerId),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleDeleteSelected();
        },
      },
      delete_rejected: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleDeleteRejected();
        },
      },
      preview_prev: {
        shouldFire: (s: StoreState) => !!s.ui.libraryPresentation || hasEditorPhoto(s),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.ui.libraryPresentation) {
            s.ui.setUI({ libraryPresentation: stepPresentation(s.ui.libraryPresentation, -1) });
          } else selectAdjacentImage(s, -1);
        },
      },
      preview_next: {
        shouldFire: (s: StoreState) => !!s.ui.libraryPresentation || hasEditorPhoto(s),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.ui.libraryPresentation) {
            s.ui.setUI({ libraryPresentation: stepPresentation(s.ui.libraryPresentation, 1) });
          } else selectAdjacentImage(s, 1);
        },
      },
      preview_prev_folder: {
        shouldFire: (s: StoreState) => hasEditorPhoto(s),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          selectNeighbourFolder(s, -1);
        },
      },
      preview_next_folder: {
        shouldFire: (s: StoreState) => hasEditorPhoto(s),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          selectNeighbourFolder(s, 1);
        },
      },
      zoom_in_step: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const currentPercent = programCanvas()
            ? getZoomPercent(s.editor, programCanvas())
            : getCurrentZoomPercent(s.editor);
          handleZoomChange(
            programCanvas()
              ? Math.min(currentPercent + 0.1, 2.0)
              : stepZoomIn(currentPercent, getFitPercent(s.editor.baseRenderSize?.renderScale || 0, getDpr())),
          );
        },
      },
      zoom_out_step: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const currentPercent = programCanvas()
            ? getZoomPercent(s.editor, programCanvas())
            : getCurrentZoomPercent(s.editor);
          handleZoomChange(
            programCanvas()
              ? Math.max(currentPercent - 0.1, 0.1)
              : stepZoomOut(currentPercent, getFitPercent(s.editor.baseRenderSize?.renderScale || 0, getDpr())),
          );
        },
      },
      cycle_zoom: {
        shouldFire: (s: StoreState) =>
          !!s.ui.libraryPresentation || (s.ui.activeView === 'editor' && !!s.editor.selectedImage),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const show = s.ui.libraryPresentation;
          if (show) {
            s.ui.setUI({ libraryPresentation: togglePresentationPlayback(show) });
            return;
          }
          const canvas = programCanvas();
          const currentPercent = Math.round(
            (canvas ? getZoomPercent(s.editor, canvas) : getCurrentZoomPercent(s.editor)) * 100,
          );
          const renderScale = s.editor.baseRenderSize?.renderScale;
          const fitPercent = canvas
            ? (() => {
                const content = getZoomContentSize(s.editor, canvas);
                const { baseRenderSize } = s.editor;
                if (!(content.width > 0 && content.height > 0 && baseRenderSize?.width > 0)) return 100;
                const contentAspect = content.width / content.height;
                const baseAspect = baseRenderSize.width / baseRenderSize.height;
                const dpr = getDpr();
                return contentAspect > baseAspect
                  ? Math.round(((baseRenderSize.width * dpr) / content.width) * 100)
                  : Math.round(((baseRenderSize.height * dpr) / content.height) * 100);
              })()
            : renderScale > 0
              ? Math.round(getFitPercent(renderScale, getDpr()) * 100)
              : 100;

          const doubleFitPercent = fitPercent * 2;
          if (Math.abs(currentPercent - fitPercent) < 5) {
            handleZoomChange(doubleFitPercent < 100 ? doubleFitPercent / 100 : 1.0);
          } else if (Math.abs(currentPercent - doubleFitPercent) < 5 && doubleFitPercent < 100) {
            handleZoomChange(1.0);
          } else {
            handleZoomChange(0, true);
          }
        },
      },
      zoom_in: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const currentPercent = programCanvas()
            ? getZoomPercent(s.editor, programCanvas())
            : getCurrentZoomPercent(s.editor);
          handleZoomChange(
            programCanvas()
              ? Math.min(currentPercent * 1.2, 2.0)
              : stepZoomIn(currentPercent, getFitPercent(s.editor.baseRenderSize?.renderScale || 0, getDpr())),
          );
        },
      },
      zoom_out: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const currentPercent = programCanvas()
            ? getZoomPercent(s.editor, programCanvas())
            : getCurrentZoomPercent(s.editor);
          handleZoomChange(
            programCanvas()
              ? Math.max(currentPercent / 1.2, 0.1)
              : stepZoomOut(currentPercent, getFitPercent(s.editor.baseRenderSize?.renderScale || 0, getDpr())),
          );
        },
      },
      zoom_fit: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleZoomChange(0, true);
        },
      },
      zoom_100: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleZoomChange(1.0);
        },
      },
      rotate_left: {
        shouldFire: (s: StoreState) =>
          s.editor.selectedImage ? s.editor.selectedImage.isReady : !!s.library.libraryActivePath,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleRotate(-90);
        },
      },
      rotate_right: {
        shouldFire: (s: StoreState) =>
          s.editor.selectedImage ? s.editor.selectedImage.isReady : !!s.library.libraryActivePath,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleRotate(90);
        },
      },
      undo: {
        shouldFire: (s: StoreState) => hasEditorPhoto(s) && photoEditHistory().canUndo,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          photoEditHistory().undo();
        },
      },
      redo: {
        shouldFire: (s: StoreState) => hasEditorPhoto(s) && photoEditHistory().canRedo,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          photoEditHistory().redo();
        },
      },
      toggle_fullscreen: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'library'
            ? !!s.ui.libraryPresentation || sortedListRef.current.some(isPresentationImage)
            : hasEditorPhoto(s),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.ui.activeView === 'library') {
            s.ui.setUI({
              libraryPresentation: s.ui.libraryPresentation
                ? null
                : startPresentation(sortedListRef.current, s.library.libraryActivePath),
            });
          } else s.ui.toggleFullScreen();
        },
      },
      toggle_window_fullscreen: {
        shouldFire: (s: StoreState) => s.settings.osPlatform !== 'android',
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          fullscreenChange = fullscreenChange
            .then(async () => {
              const window = getCurrentWindow();
              await window.setFullscreen(!(await window.isFullscreen()));
            })
            .catch(console.error);
        },
      },
      cycle_lights_out: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'library' || s.ui.activeView === 'editor',
        execute: (e: KeyboardEvent, s: ReturnType<typeof getStoreState>) => {
          e.preventDefault();
          s.ui.cycleLightsOut(1);
        },
      },
      cycle_lights_out_reverse: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'library' || s.ui.activeView === 'editor',
        execute: (e: KeyboardEvent, s: ReturnType<typeof getStoreState>) => {
          e.preventDefault();
          s.ui.cycleLightsOut(-1);
        },
      },
      toggle_viewer_window: {
        shouldFire: (s: StoreState) => s.settings.osPlatform !== 'android',
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.toggleViewerWindow();
        },
      },
      toggle_focus_peaking: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage && !programCanvas(),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleFocusPeaking();
        },
      },
      toggle_af_points: {
        shouldFire: (s: StoreState) =>
          (s.ui.activeView === 'editor' && !!s.editor.selectedImage && !programCanvas()) ||
          (s.ui.activeView === 'library' && s.settings.appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleAfPoints();
        },
      },
      cycle_variant: {
        // The crop and masks panels use O for their overlay shortcuts.
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' &&
          !!s.editor.selectedImage &&
          !programCanvas() &&
          s.ui.activePanel !== Panel.Crop &&
          s.ui.activePanel !== Panel.Masks,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const path = nextVariantPath(s.library.imageList, s.editor.selectedImage!.path);
          if (path) handleImageSelect(path, true);
        },
      },
      show_original: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleCompare();
        },
      },
      toggle_reference_view: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.editor.dispatchReferenceView({ type: 'toggle' });
        },
      },
      toggle_adjustments: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Adjustments);
        },
      },
      toggle_crop_panel: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Crop);
        },
      },
      toggle_masks: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Masks);
        },
      },
      toggle_ai: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Ai);
        },
      },
      save_preset_xmp: {
        shouldFire: () =>
          useUIStore.getState().activeView === 'editor' &&
          !!useEditorStore.getState().selectedImage?.isReady &&
          !document.querySelector('[role="dialog"], [aria-modal="true"]'),
        execute: (event: { preventDefault(): void }) => {
          event.preventDefault();
          const ui = useUIStore.getState();
          ui.setUI({ presetCreationRequested: true });
          ui.setPanel(Panel.Presets);
        },
      },
      toggle_presets: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Presets);
        },
      },
      focus_preset_search: {
        shouldFire: (s: StoreState) =>
          (s.ui.activeView === 'library' || s.ui.activeView === 'editor') && !s.ui.isFullScreen,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.requestPresetSearchFocus();
        },
      },
      toggle_history: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor',
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.History);
        },
      },
      toggle_metadata: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Metadata);
        },
      },
      toggle_folder_tree: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.FolderTree);
        },
      },
      toggle_analytics: {
        shouldFire: (s: StoreState) => !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (!s.settings.appSettings) return;
          const nextVisibility = !s.editor.isWaveformVisible;
          s.editor.setEditor({ isWaveformVisible: nextVisibility });
          s.settings.handleSettingsChange({
            ...s.settings.appSettings,
            isWaveformVisible: nextVisibility,
          });
        },
      },
      export_instagram: {
        shouldFire: (s: StoreState) => !!s.editor.selectedImage || s.library.multiSelectedPaths.length > 0,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setUI({ instagramExportRequest: Date.now() });
          s.ui.setPanel(Panel.Export);
        },
      },
      toggle_export: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setPanel(Panel.Export);
        },
      },
      toggle_left_panel: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleSidePanel('left');
        },
      },
      toggle_right_panel: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleSidePanel('right');
        },
      },
      toggle_dock_height: {
        shouldFire: (s: StoreState) => s.ui.panelLayout.bottom.length > 0,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.toggleDockHeight();
        },
      },
      toggle_bottom_panel: {
        shouldFire: (s: StoreState) => s.ui.activeView !== 'library',
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.ui.workspaceMode === 'video') toggleTimeline();
          else toggleBottomPanel();
        },
      },
      toggle_library_exif: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'library' || (s.ui.filmstripShowFileInfo && isPanelVisible(s.ui, Panel.Filmstrip)),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (!s.settings.appSettings) return;
          const current = s.settings.appSettings?.exifOverlay || ExifOverlay.Off;
          const nextState = {
            [ExifOverlay.Off]: ExifOverlay.Hover,
            [ExifOverlay.Hover]: ExifOverlay.Always,
            [ExifOverlay.Always]: ExifOverlay.Off,
          }[current as ExifOverlay];
          s.settings.handleSettingsChange({ ...s.settings.appSettings, exifOverlay: nextState });
        },
      },
      open_settings: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.setUI({ isSettingsOpen: true });
        },
      },
      focus_search: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'library',
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.ui.requestSearchFocus();
        },
      },
      new_video_project: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          newVideoProject();
        },
      },
      merge_hdr_last_settings: {
        shouldFire: (s: StoreState) => canMergeHdr(s.library.multiSelectedPaths),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          void mergeHdrWithLastSettings(inShownOrder(s.library.multiSelectedPaths));
        },
      },
      open_recent_project: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          openProjectSwitcher();
        },
      },
      toggle_crop: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.ui.activePanel === Panel.Crop) {
            s.editor.setEditor({ isStraightenActive: !s.editor.isStraightenActive });
          } else {
            s.ui.setPanel(Panel.Crop);
            s.editor.setEditor({ isStraightenActive: true });
          }
        },
      },
      auto_straighten: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.ui.activePanel !== Panel.Crop) {
            s.ui.setPanel(Panel.Crop);
          }
          handleAutoStraighten();
        },
      },
      toggle_black_white: {
        shouldFire: (s: StoreState) => s.ui.activeView === 'editor' && !!s.editor.selectedImage,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          handleEnableAdjustments([s.editor.selectedImage!.path], {
            monochromeEnabled: !s.editor.adjustments.monochromeEnabled,
          });
        },
      },
      rate_0: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          rateAndAdvance(0);
        },
      },
      rate_1: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          rateAndAdvance(1);
        },
      },
      rate_2: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          rateAndAdvance(2);
        },
      },
      rate_3: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          rateAndAdvance(3);
        },
      },
      rate_4: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          rateAndAdvance(4);
        },
      },
      rate_5: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          rateAndAdvance(5);
        },
      },
      toggle_denoise_mark: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          void setDenoiseMark();
        },
      },
      flag_pick: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetFlag(ImageFlag.Pick, ratingKeyTarget());
        },
      },
      flag_reject: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetFlag(ImageFlag.Reject, ratingKeyTarget());
        },
      },
      toggle_pick: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleFlag(ImageFlag.Pick);
        },
      },
      toggle_reject: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleFlag(ImageFlag.Reject);
        },
      },
      unflag: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          setFlag(null);
        },
      },
      color_label_none: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetColorLabel(null, ratingKeyTarget());
        },
      },
      color_label_red: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetColorLabel('red', ratingKeyTarget());
        },
      },
      color_label_yellow: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetColorLabel('yellow', ratingKeyTarget());
        },
      },
      color_label_green: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetColorLabel('green', ratingKeyTarget());
        },
      },
      color_label_blue: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetColorLabel('blue', ratingKeyTarget());
        },
      },
      color_label_purple: {
        shouldFire: () => true,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          handleSetColorLabel('purple', ratingKeyTarget());
        },
      },
      ...Object.fromEntries(
        Array.from({ length: 9 }, (_, index) => [
          `keyword_set_${index + 1}`,
          {
            shouldFire: (s: StoreState) => s.ui.activeView === 'library' || !!editorPhotoPath(),
            execute: (e: KeyboardEvent) => {
              e.preventDefault();
              toggleSetKeyword(index, ratingKeyTarget());
            },
          },
        ]),
      ),
      add_to_target_album: {
        shouldFire: (s: StoreState) =>
          (s.ui.activeView === 'library' || !!editorPhotoPath()) && !isImmichAlbumId(s.library.activeAlbumId),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          void addToAlbum(targetAlbumId(), inShownOrder(shortcutTargets()), true);
        },
      },
      toggle_mask_overlay: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' && !!s.editor.selectedImage && usableActivePanel(s.ui) === Panel.Masks,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          s.editor.setEditor({ isMaskOverlayHidden: !s.editor.isMaskOverlayHidden });
        },
      },
      toggle_spots_view: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' && !!s.editor.selectedImage && usableActivePanel(s.ui) === Panel.Ai,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          toggleSpotsView();
        },
      },
      brush_size_up: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' &&
          !!s.editor.selectedImage &&
          (usableActivePanel(s.ui) === Panel.Masks || usableActivePanel(s.ui) === Panel.Ai),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const currentSettings = s.editor.brushSettings ?? { size: 50, feather: 50, tool: ToolType.Brush };
          const newSize = Math.min((currentSettings.size || 50) + 10, MAX_BRUSH_SIZE);
          s.editor.setEditor({
            brushSettings: { ...currentSettings, size: newSize },
          });
        },
      },
      brush_size_down: {
        shouldFire: (s: StoreState) =>
          s.ui.activeView === 'editor' &&
          !!s.editor.selectedImage &&
          (usableActivePanel(s.ui) === Panel.Masks || usableActivePanel(s.ui) === Panel.Ai),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const currentSettings = s.editor.brushSettings ?? { size: 50, feather: 50, tool: ToolType.Brush };
          const newSize = Math.max((currentSettings.size || 50) - 10, 1);
          s.editor.setEditor({
            brushSettings: { ...currentSettings, size: newSize },
          });
        },
      },
    };

    const unregisterActions = registerAppActions(
      Object.fromEntries(
        Object.entries(actions).map(([id, action]) => [
          id,
          {
            available: () => !action.shouldFire || action.shouldFire(getStoreState()),
            execute: () => action.execute(new KeyboardEvent('keydown'), getStoreState()),
          },
        ]),
      ),
    );

    const builtinShortcuts: BuiltinShortcut[] = [
      {
        match: (e: KeyboardEvent, s: ReturnType<typeof getStoreState>) =>
          (e.ctrlKey || e.metaKey) && !e.altKey && e.code === 'KeyG' && s.ui.activeView === 'library',
        execute: (e: KeyboardEvent, s: ReturnType<typeof getStoreState>) => {
          e.preventDefault();
          void editStack(coverFirst(s.library.multiSelectedPaths), e.shiftKey ? 'unstack' : 'stack');
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) =>
          s.ui.activeView === 'editor' &&
          s.ui.activePanel === Panel.Crop &&
          !!s.editor.selectedImage?.isReady &&
          !e.ctrlKey &&
          !e.metaKey &&
          !e.altKey &&
          ['Enter', 'NumpadEnter', 'KeyX'].includes(e.code),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (e.repeat) return;
          // The slider drag owns its preview crop until it commits on release.
          if (s.editor.isRotationActive || s.editor.liveRotation !== null) return;
          if (e.code === 'KeyX') {
            handleCropOrientationToggle();
            return;
          }
          debouncedSetHistory.flush();
          s.editor.setEditor({
            isStraightenActive: false,
            isGuidedPerspectiveActive: false,
            liveRotation: null,
            isRotationActive: false,
          });
          s.ui.setPanel(Panel.Adjustments);
          handleZoomChange(0, true);
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) =>
          s.editor.isSpeedEditActive &&
          !!s.editor.selectedImage &&
          speedEditKeyCode(e, s.settings.osPlatform) in SPEED_EDIT_IMAGE_DIRECTIONS,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          selectAdjacentImage(s, SPEED_EDIT_IMAGE_DIRECTIONS[speedEditKeyCode(e, s.settings.osPlatform)]);
        },
      },
      {
        match: (e: KeyboardEvent) => e.code === 'Escape',
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (cancelCanvasTool()) return;
          if (s.ui.lightsOutMode !== 'off') s.ui.setUI({ lightsOutMode: 'off' });
          else if (s.editor.isStraightenActive) s.editor.setEditor({ isStraightenActive: false });
          else if (s.ui.customEscapeHandler) s.ui.customEscapeHandler();
          else if (s.ui.activeView === 'editor' && s.ui.activePanel !== Panel.Crop && isStepCompareOpen(s.editor))
            stopStepCompare();
          else if (s.ui.activeView === 'editor' && s.editor.referenceView.isChooserOpen)
            s.editor.dispatchReferenceView({ type: s.editor.referenceView.reference ? 'close-chooser' : 'exit' });
          else if (s.editor.activeAiSubMaskId) s.editor.setEditor({ activeAiSubMaskId: null });
          else if (s.editor.activeAiPatchContainerId) s.editor.setEditor({ activeAiPatchContainerId: null });
          else if (s.editor.activeMaskId) s.editor.setEditor({ activeMaskId: null });
          else if (s.editor.activeMaskContainerId) s.editor.setEditor({ activeMaskContainerId: null });
          else if (s.ui.activeView === 'editor' && s.ui.activePanel === Panel.Crop) cancelCrop();
          else if (s.ui.isFullScreen) s.ui.toggleFullScreen();
          else if (videoEscape()) return;
          else if (s.ui.activeView === 'editor') handleBackToLibrary();
          else if (s.ui.activeView === 'library' && s.library.rootPaths?.length > 0) handleGoHome();
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) =>
          s.ui.activeView === 'editor' && (e.code === 'Delete' || e.code === 'Backspace') && hasActivePenPoint(),
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          deleteActivePenPoint();
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) => {
          const isDeleteKey = s.settings.osPlatform === 'macos' ? e.code === 'Backspace' : e.code === 'Delete';
          return (
            s.ui.activeView === 'editor' &&
            isDeleteKey &&
            (!!s.editor.activeMaskContainerId || !!s.editor.activeAiPatchContainerId)
          );
        },
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          if (s.editor.activeMaskContainerId) {
            setAdjustments((prev) => ({
              ...prev,
              masks: prev.masks.filter((c) => c.id !== s.editor.activeMaskContainerId),
            }));
            s.editor.setEditor({ activeMaskContainerId: null, activeMaskId: null });
          } else if (s.editor.activeAiPatchContainerId) {
            setAdjustments((prev) => ({
              ...prev,
              aiPatches: prev.aiPatches.filter((c) => c.id !== s.editor.activeAiPatchContainerId),
            }));
            s.editor.setEditor({ activeAiPatchContainerId: null, activeAiSubMaskId: null });
          }
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) => videoShortcut(e, s) !== null,
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          videoShortcut(e, s)?.();
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) =>
          (e.code === 'Enter' || e.code === 'NumpadEnter') &&
          !e.ctrlKey &&
          !e.metaKey &&
          !e.altKey &&
          s.ui.activeView === 'editor' &&
          s.ui.activePanel === Panel.Crop,
        execute: (e: KeyboardEvent) => {
          e.preventDefault();
          applyCrop();
        },
      },
      {
        match: (e: KeyboardEvent, s: StoreState) =>
          s.ui.activeView === 'library' && ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(e.code),
        execute: (e: KeyboardEvent, s: StoreState) => {
          e.preventDefault();
          const activePath = s.library.libraryActivePath;
          if (!activePath || sortedListRef.current.length === 0) return;
          const selectPath = (path: string) => {
            s.library.setLibrary({ libraryActivePath: path, multiSelectedPaths: [path] });
            handleImageSelect(path, false);
          };
          const isVertical = e.code === 'ArrowUp' || e.code === 'ArrowDown';
          const isNext = e.code === 'ArrowRight' || e.code === 'ArrowDown';
          const comparison = cullingComparison();
          if (comparison && comparison.shown.length > 1) {
            const { shown, active } = comparison;
            activateShownPhoto(shown[(shown.indexOf(active) + (isNext ? 1 : -1) + shown.length) % shown.length]);
            return;
          }
          const layout: LibraryGridLayout | null = s.library.libraryGridLayout;
          const gridRows = layout ? layout.rows.filter((row) => row.type === 'images') : [];
          const centers = (row: LibraryGridLayout['rows'][number]) => {
            let x = 0;
            return (row.images ?? []).map((image, i) => {
              const width = row.justifiedWidths ? row.justifiedWidths[i] : layout!.itemWidth;
              const center = x + width / 2;
              x += width + layout!.gap;
              return { path: image.path, center };
            });
          };
          const rowIndex = isVertical
            ? gridRows.findIndex((row) => row.images?.some((image) => image.path === activePath))
            : -1;
          if (rowIndex !== -1) {
            const targetRow = gridRows[rowIndex + (isNext ? 1 : -1)];
            if (!targetRow) return;
            const center = centers(gridRows[rowIndex]).find((item) => item.path === activePath)!.center;
            const closest = centers(targetRow).reduce((best, item) =>
              Math.abs(item.center - center) < Math.abs(best.center - center) ? item : best,
            );
            selectPath(closest.path);
            return;
          }
          const recursive =
            s.settings.appSettings?.libraryViewMode === LibraryViewMode.Recursive &&
            !isPathsViewId(s.library.activeAlbumId);
          const navigationList = recursive
            ? sortedListRef.current.filter((img) => getParentFolder(img.path) === getParentFolder(activePath))
            : sortedListRef.current;
          const currentIndex = navigationList.findIndex((img) => img.path === activePath);
          // A member hidden by collapsing its stack is not in the list:
          // start from the first (next) or last (previous) visible photo.
          let nextIndex =
            currentIndex === -1
              ? isNext
                ? 0
                : navigationList.length - 1
              : isNext
                ? currentIndex + 1
                : currentIndex - 1;
          if (nextIndex >= navigationList.length) nextIndex = 0;
          if (nextIndex < 0) nextIndex = navigationList.length - 1;
          const nextImage = navigationList[nextIndex];
          if (nextImage) selectPath(nextImage.path);
        },
      },
    ];

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      const state = getStoreState();

      const isModalOpen =
        useDenoiseQueueStore.getState().setupOpen ||
        state.ui.isCreateFolderModalOpen ||
        state.ui.isRenameFolderModalOpen ||
        state.ui.isRenameFileModalOpen ||
        state.ui.isImportModalOpen ||
        state.ui.isCopyPasteSettingsModalOpen ||
        state.ui.confirmModalState.isOpen ||
        state.ui.mergeModalState.isOpen ||
        state.ui.cullingModalState.isOpen ||
        state.ui.collageModalState.isOpen ||
        state.ui.denoiseModalState.isOpen;

      if (
        state.ui.openModals > 0 ||
        isModalOpen ||
        state.library.stackPreviewOpen ||
        document.querySelector(OPEN_DIALOG)
      )
        return;

      if (state.ui.isSettingsOpen) {
        if (event.code === 'Escape') {
          event.preventDefault();
          state.ui.setUI({ isSettingsOpen: false });
        }
        return;
      }

      const target = event.target instanceof HTMLElement ? event.target : document.activeElement;
      const isInputTarget =
        (target instanceof HTMLElement && !!target.closest('select')) ||
        target instanceof HTMLTextAreaElement ||
        (target instanceof HTMLInputElement && !NON_TEXT_INPUT_TYPES.has(target.type)) ||
        (target instanceof HTMLElement && target.isContentEditable);
      if (isInputTarget) return;

      if (state.ui.libraryPresentation && state.ui.activeView === 'library') {
        if (event.code === 'Escape') {
          event.preventDefault();
          state.ui.setUI({ libraryPresentation: null });
          return;
        }
        if (
          target instanceof HTMLSelectElement &&
          ['Space', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(event.code)
        )
          return;
        if (target instanceof HTMLButtonElement && event.code === 'Space') return;
        const action = presentationAction(
          event,
          comboMap,
          state.settings.appSettings?.keybinds,
          state.settings.osPlatform,
        );
        if (!action) return;
        event.preventDefault();
        const navigation = action === 'preview_prev' || action === 'preview_next';
        if (event.repeat && !navigation) return;
        executeAppAction(action);
        return;
      }

      for (const builtin of builtinShortcuts) {
        if (builtin.match(event, state)) {
          builtin.execute(event, state);
          return;
        }
      }

      const panel = usableActivePanel(state.ui);
      const isRetouching = panel === Panel.Ai && state.ui.activeView === 'editor' && !isVideoRetouch();
      const shortcuts = panel === Panel.Masks ? masksComboMap : isRetouching ? retouchComboMap : comboMap;
      const combos = comboCandidates(event, state.settings.osPlatform).map((combo) => combo.join('+'));
      const action =
        combos.map((combo) => shortcuts.get(combo)).find(Boolean) ?? (combos.includes(REDO_ALT) ? 'redo' : undefined);

      if (action && blocksPhotoAction(action)) {
        event.preventDefault();
        return;
      }

      if (action) {
        if (event.repeat && isOnePerPress(action)) {
          if (isAppActionAvailable(action)) event.preventDefault();
          return;
        }
        if (executeAppAction(action)) {
          event.preventDefault();
          return;
        }
      }
    };

    window.addEventListener('keydown', handleKeyDown);
    return () => {
      window.removeEventListener('keydown', handleKeyDown);
      unregisterActions();
    };
  }, [
    keybindSettings,
    shortcutPlatform,
    lightroomKeymap,
    handleAutoAdjustments,
    setAdjustments,
    handleBackToLibrary,
    handleDeleteSelected,
    handleDeleteRejected,
    handleGoHome,
    handleImageSelect,
    handlePasteFiles,
    handleZoomChange,
    handleCropOrientationToggle,
    handleRotate,
    handleAutoStraighten,
    handleCopyAdjustments,
    handleCopyImagePaths,
    handlePasteAdjustments,
    handleEnableAdjustments,
    handleRate,
    handleSetFlag,
    handleToggleFlag,
    handleSetColorLabel,
    setAdjustments,
    handleClearSelection,
    toggleCompare,
    toggleBeforeAfter,
  ]);
};
