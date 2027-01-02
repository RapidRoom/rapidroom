import { rememberAppliedStyleStack, rememberStyleSnapshot, styleSnapshot } from '../utils/appliedPreset';
import { dropOverwrittenStyles } from '../utils/styleStack';
import { CLONE_HEAL_SPOTS, copySpots } from '../utils/rapidroom/copiedSpots';
import { pasteStyles, readStyles, stylesToPaste, type StylesChange } from '../utils/rapidroom/pasteStyles';
import { holdAction, waitingActionsDone } from '../utils/rapidroom/pendingValues';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import {
  bufferEditorDraftDuringImport,
  flushEditorDraftForImage,
  forgetCleanEditorDraft,
  importEnded,
  markEditorDraftLoaded,
  readSavedPhoto,
  waitForPendingEditorSaves,
} from '../utils/editorAutosave';
import {
  keywordsWritten,
  libraryMetadataWritesSaved,
  libraryWriteFailures,
  commandsWritten,
} from '../utils/libraryMetadataWrites';
import { readAfterPhotoWrites, readFollowed, waitForNewName, waitForPhotoWrites } from '../utils/photoWriteQueue';
import { createNeutralAdjustments, createResetAdjustmentsWithLensDefaults } from '../utils/rawLensDefaults';
import { captureOpenImage } from '../utils/developDefaults';
import { captureAdjustments } from '../utils/adjustmentCapture';
import { pastePatchOnto } from '../utils/rapidroom/sectionEyes';
import { markBatchAdjustment, markBatchEdit } from '../utils/autoSyncBatch';
import { joinBatchEdit, sendBatchEdit, startBatchEdit, type BatchEdit } from '../utils/rapidroom/batchEdits';
import { normalizeLensPolicyVersion } from '../utils/lensPolicyVersion';
import { getDpr, transformFromPercent } from '../utils/zoom';
import { useCallback, useEffect, useMemo, useRef, type SyntheticEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { convertToPixelCrop } from 'react-image-crop';
import { useTranslation } from 'react-i18next';
import { TFunction } from 'i18next';
import { SignalHigh, SignalLow, SignalMedium } from 'lucide-react';
import {
  useEditorStore,
  isAwaitingRecipe,
  resolvedCopiedDefaults,
  debouncedSetHistory,
  getZoomContentSize,
  markHistoryRecord,
  refusesChange,
} from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { flushCatalogWrites } from '../store/usePresetCatalog';
import { useSettingsStore } from '../store/useSettingsStore';
import { useProcessStore } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import {
  Adjustments,
  AutoAdjustMode,
  INITIAL_ADJUSTMENTS,
  isSameCropGeometry,
  CAMERA_LOOK_KEYS,
  COPYABLE_ADJUSTMENT_KEYS,
  PasteMode,
  LENS_CORRECTION_AUTO,
  LensAdjustment,
  getActiveTools,
  mergeActiveTools,
  normalizeLoadedAdjustments,
  setToolActive,
} from '../utils/adjustments';
import {
  noneSaved,
  reportUnsaved,
  reportUnsavedPaste,
  unsavedEdits,
  type UnsavedPhoto,
} from '../utils/rapidroom/unsavedPhotos';
import { errorText } from '../utils/errors';
import { amendStep } from '../utils/rapidroom/replaceStep';
import { noteReset } from '../utils/rapidroom/writtenMeanwhile';
import { autoSliderTools, type AutoSlider } from '../utils/rapidroom/autoSlider';
import {
  askBeforeClose,
  isAskingBeforeClose,
  showWindow,
  type CloseConfirmOptions,
} from '../utils/rapidroom/closeQuestion';
import { originalComparisonAdjustments } from '../utils/originalAdjustments';
import originalAdjustmentKeys from '../utils/originalAdjustmentKeys.json';
import { compareStepAdjustments, type CompareStep } from '../utils/rapidroom/compareStep';
import { withFrameOf } from '../utils/rapidroom/frame';
import { registerHoverPreviewClearer } from '../utils/presetHoverPreview';
import {
  calculateAutoCropForRotation,
  calculateCenteredCrop,
  getOrientedDimensions,
  normalizeCropChange,
  resolveAspectRatio,
} from '../utils/cropUtils';
import { type CompareMode } from '../types/settings';
import { Invokes } from '../types/invokes';
import { type Option, Panel } from '../types/ui';
import type { HistoryRecord, SelectedImage } from '../types/editor';
import { globalImageCache } from '../utils/ImageLRUCache';
import i18n from 'i18next';
import { sameAdjustmentValue } from '../utils/editHistory';
import { withAnchors } from '../utils/maskUtils';
import { getDevicePixelRatio } from '../utils/displayScale';
import {
  photoEditorImage,
  programCanvas,
  routeLookCopy,
  routeLookPaste,
  routeLookPatch,
} from '../store/videoIntegration';
import { isRawPath } from '../store/useVideoStore';
import { requestedImagePath } from './useRapidRoomNavigation';

interface LoadedMetadata {
  adjustments: (Adjustments & { is_null?: boolean }) | null;
}

interface BatchSidecarFailure {
  path: string;
  error: string;
}

export interface BatchSidecarResult {
  succeeded: string[];
  failed: BatchSidecarFailure[];
}

/** What a batch command did, also when it refused all its photos. */
const batchResult = (sent: Promise<BatchSidecarResult | undefined>, paths: string[]): Promise<BatchSidecarResult> =>
  sent.then(
    (result) =>
      Array.isArray(result?.succeeded) && Array.isArray(result?.failed) ? result : { succeeded: paths, failed: [] },
    (error) => ({ succeeded: [], failed: paths.map((path) => ({ path, error: errorText(error) })) }),
  );

type CopiedAdjustments = Pick<
  ReturnType<typeof useEditorStore.getState>,
  'copiedAdjustments' | 'copiedAdjustmentDefaults'
>;

const COPY_LIMIT_MS = 30_000;
const STILL_COPYING = 'still-copying';
/** Ends a copy with a message of its own. */
class CopyStopped extends Error {}

let copyRequest = 0;
/** The newest copy while it still reads the photo. Null at its end when it failed. */
let runningCopy: Promise<CopiedAdjustments | null> | null = null;
/** Pastes that wait for their copy, oldest first. */
const waitingPastes = new Set<{ targets: string[]; now: (path: string) => string }>();

export { debouncedSetHistory };
export {
  debouncedSave,
  markEditorDraftLoaded,
  markEditorDraftPersisted,
  prepareEditorDraftForXmpImport,
  waitForPendingEditorSaves,
} from '../utils/editorAutosave';
export type { XmpEditorDraft, XmpImportSavePause } from '../utils/editorAutosave';

const EDITOR_CLOSE_SAVE_WAIT_MS = 3000;
export function flushEditorDraft(): void {
  flushEditorDraftForImage(photoEditorImage());
}

export async function editorCloseGuard(
  confirmClose: (message: string, options: CloseConfirmOptions) => Promise<boolean> = askBeforeClose,
): Promise<boolean> {
  // Alt+F4 or the task bar while the question is up: it stays the one question, and answers for both.
  if (isAskingBeforeClose()) {
    showWindow();
    return false;
  }
  const labels = () => ({
    okLabel: i18n.t('modals.unsavedClose.closeAnyway'),
    cancelLabel: i18n.t('modals.confirm.cancel'),
  });
  const askAfterFailure = () => confirmClose(i18n.t('modals.unsavedClose.failed'), labels()).catch(() => false);
  const editsWritten = () => importEnded().then(() => Promise.all([waitForPendingEditorSaves(), waitForPhotoWrites()]));
  const failedBefore = libraryWriteFailures();
  const allWritten = async () => {
    // What waits for a move is carried out after it. A save that fails meanwhile must be noticed.
    const actionsWritten = waitingActionsDone().then(() =>
      Promise.all([libraryMetadataWritesSaved(), keywordsWritten(), commandsWritten(), flushCatalogWrites()]),
    );
    await Promise.all([editsWritten(), actionsWritten]);
    if (libraryWriteFailures() > failedBefore) throw new Error('A rating, flag, label or keyword was not saved');
    // The open photo again: it can have an edit whose save failed later than the first ones.
    flushEditorDraft();
    await editsWritten();
  };
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    flushEditorDraft();
    const writes = allWritten();
    const outcome = await Promise.race<'saved' | 'failed' | 'timeout'>([
      writes.then(
        () => 'saved' as const,
        () => 'failed' as const,
      ),
      new Promise<'timeout'>((resolve) => {
        timer = setTimeout(() => resolve('timeout'), EDITOR_CLOSE_SAVE_WAIT_MS);
      }),
    ]);

    if (outcome === 'saved') return true;
    if (outcome === 'failed') return await askAfterFailure();
    const saved = writes
      .then(() => {
        flushEditorDraft();
        return allWritten();
      })
      .then(
        () => true,
        () => false,
      );
    return await confirmClose(i18n.t('modals.unsavedClose.saving'), { ...labels(), saved }).catch(() => false);
  } catch (err) {
    console.error('Failed to flush pending edits before closing:', err);
    return await askAfterFailure();
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

export const waitForImageReady = (path: string) =>
  new Promise<boolean>((resolve) => {
    const finish = (ready: boolean) => {
      clearTimeout(timer);
      unsubscribe();
      resolve(ready);
    };
    const timer = setTimeout(() => finish(false), 60_000);
    const check = (state: ReturnType<typeof useEditorStore.getState>) => {
      if (state.selectedImage?.path !== path) finish(false);
      else if (state.selectedImage.isReady) finish(true);
    };
    const unsubscribe = useEditorStore.subscribe(check);
    check(useEditorStore.getState());
  });

export const withRotation = (adjustments: Adjustments, image: SelectedImage | null, rotation: number): Adjustments => {
  if (rotation === adjustments.rotation) return adjustments;
  const oriented = image && getOrientedDimensions(image.width, image.height, adjustments.orientationSteps || 0);
  const pixelCrop =
    adjustments.crop?.unit === '%' && oriented
      ? convertToPixelCrop(adjustments.crop, oriented.width, oriented.height)
      : adjustments.crop;
  const nextCrop =
    image?.width && image.height
      ? calculateAutoCropForRotation(
          image.width,
          image.height,
          adjustments.orientationSteps || 0,
          adjustments.aspectRatio,
          rotation,
          pixelCrop,
          rotation - (adjustments.rotation || 0),
        )
      : adjustments.crop;
  const crop =
    image?.width && image.height
      ? normalizeCropChange(pixelCrop, nextCrop, image.width, image.height, adjustments.orientationSteps || 0, rotation)
      : nextCrop;
  return { ...adjustments, rotation, crop: crop === pixelCrop ? adjustments.crop : crop };
};

export const reloadAdjustmentsForPaths = async (
  paths: string[],
  beforeBatch?: { path: string | undefined; adjustments: Adjustments },
  edit: BatchEdit | null = null,
) => {
  const editor = useEditorStore.getState();
  const selectedImage = photoEditorImage();
  if (
    selectedImage &&
    paths.includes(selectedImage.path) &&
    (!beforeBatch || (selectedImage.path === beforeBatch.path && editor.adjustments === beforeBatch.adjustments))
  ) {
    const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: selectedImage.path });
    const current = useEditorStore.getState();
    if (
      meta.adjustments &&
      !meta.adjustments.is_null &&
      current.selectedImage?.path === selectedImage.path &&
      current.adjustments === editor.adjustments
    ) {
      const normalized = normalizeLoadedAdjustments(meta.adjustments);
      markEditorDraftLoaded(selectedImage.path, normalized);
      current.setEditor({ adjustments: normalized });
      current.resetHistory(normalized);
      markBatchAdjustment(selectedImage.path, normalized);
      if (edit) markBatchEdit(normalized, { id: edit.id, undone: false });
    }
  }
  const library = useLibraryStore.getState();
  if (library.libraryActivePath && paths.includes(library.libraryActivePath)) {
    const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: library.libraryActivePath });
    if (
      meta.adjustments &&
      !meta.adjustments.is_null &&
      useLibraryStore.getState().libraryActivePath === library.libraryActivePath
    ) {
      library.setLibrary({ libraryActiveAdjustments: normalizeLoadedAdjustments(meta.adjustments) });
    }
  }
};

/**
 * What the Editor shows of the photo from now on. After an undo, the file can still have one of these values.
 */
export const noteShown = (path: string) => {
  const shown = new Set<Adjustments>();
  const end = useEditorStore.subscribe((state, { adjustments: before }) => {
    if (state.adjustments !== before && state.selectedImage?.path === path && !isAwaitingRecipe(state))
      shown.add(state.adjustments);
  });
  let loaded: Adjustments[] | null = null;
  const had = (key: string, value: unknown) =>
    (loaded ??= [...shown].map((adjustments) => normalizeLoadedAdjustments(adjustments))).some((adjustments) =>
      sameAdjustmentValue(adjustments[key as keyof Adjustments], value),
    );
  return { had, end };
};

/** A change of the list of Styles is one, also when it leaves every value as it was. */
const changesStyles = (path: string, before: Adjustments, after: Adjustments) => {
  const stack = styleSnapshot(path, after);
  return stack !== undefined && !sameAdjustmentValue(stack, styleSnapshot(path, before));
};

const AUTO_ADJUST_MODE_ICONS: Record<AutoAdjustMode, any> = {
  [AutoAdjustMode.Subtle]: SignalLow,
  [AutoAdjustMode.Normal]: SignalMedium,
  [AutoAdjustMode.Strong]: SignalHigh,
};

export const buildAutoAdjustModeOptions = (t: TFunction, onSelect: (mode: AutoAdjustMode) => void): Option[] =>
  Object.values(AutoAdjustMode).map((mode) => ({
    label: t(`contextMenus.autoAdjustModes.${mode}`),
    icon: AUTO_ADJUST_MODE_ICONS[mode],
    onClick: () => onSelect(mode),
  }));

const ORIGINAL_PRESERVED_KEYS = [...originalAdjustmentKeys.preserved, ...originalAdjustmentKeys.crop] as Array<
  keyof Adjustments
>;

export const getOriginalAdjustments = (adjustments: Adjustments): Adjustments => {
  const original = { ...INITIAL_ADJUSTMENTS };
  ORIGINAL_PRESERVED_KEYS.forEach((key) => {
    original[key] = adjustments[key];
  });
  return original;
};

const HOVER_LEAVE_DELAY_MS = 150;

export const withLut = (
  adjustments: Adjustments,
  lut: { path: string; name: string; isBuiltIn: boolean; size?: number },
): Adjustments => ({
  ...adjustments,
  lutPath: lut.path,
  lutName: lut.name,
  lutSize: lut.size ?? adjustments.lutSize,
  lutIntensity: adjustments.lutPath ? (adjustments.lutIntensity ?? 100) : 100,
  lutIsSceneReferred: lut.isBuiltIn,
  activeTools: setToolActive(getActiveTools(adjustments), 'lut', true),
});

type HoverBuild = (adjustments: Adjustments) => Adjustments;

export function useHoverPreview() {
  const ownedOverrideRef = useRef<Adjustments | null>(null);
  const leaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const show = useCallback((build: HoverBuild | null) => {
    if (leaveTimerRef.current) {
      clearTimeout(leaveTimerRef.current);
      leaveTimerRef.current = null;
    }
    if (!build && !ownedOverrideRef.current) return;
    useEditorStore.getState().setEditor((state) => {
      const owned = ownedOverrideRef.current;
      if (!build) {
        ownedOverrideRef.current = null;
        return owned && state.previewOverride === owned ? { previewOverride: null } : state;
      }
      if (
        state.showOriginal ||
        !state.selectedImage?.isReady ||
        state.isSliderDragging ||
        (state.previewOverride && state.previewOverride !== owned)
      ) {
        return state;
      }
      const previewOverride = withFrameOf(build(state.adjustments), state.adjustments);
      ownedOverrideRef.current = previewOverride;
      return previewOverride === state.previewOverride ? state : { previewOverride };
    });
  }, []);

  const leave = useCallback(() => {
    if (leaveTimerRef.current || !ownedOverrideRef.current) return;
    leaveTimerRef.current = setTimeout(() => show(null), HOVER_LEAVE_DELAY_MS);
  }, [show]);

  useEffect(() => {
    const clear = () => show(null);
    const unregister = registerHoverPreviewClearer(clear);
    return () => {
      unregister();
      clear();
    };
  }, [show]);

  return useMemo(() => ({ show, leave }), [show, leave]);
}

// A chosen History step or Snapshot stands in for the original.
const getCompareState = (mode: CompareMode, adjustments: Adjustments, step: CompareStep | null) =>
  mode === 'toggle'
    ? {
        showOriginal: true,
        previewOverride: step ? compareStepAdjustments(step, adjustments) : originalComparisonAdjustments(adjustments),
        compareView: 'off' as const,
      }
    : { showOriginal: false, previewOverride: null, compareView: mode };

export const applyCrop = () => {
  useEditorStore.getState().setEditor({ isStraightenActive: false, liveRotation: null });
  useUIStore.getState().setPanel(Panel.Adjustments);
};

export const cancelCrop = () => {
  const { cropSessionSnapshot, selectedImage, adjustments, setEditor } = useEditorStore.getState();
  applyCrop();
  if (cropSessionSnapshot && cropSessionSnapshot.path === (selectedImage?.path ?? null)) {
    const { geometry } = cropSessionSnapshot;
    if (!isSameCropGeometry(adjustments, geometry)) {
      setEditor((state) => {
        const newAdjustments = { ...state.adjustments, ...geometry };
        debouncedSetHistory(newAdjustments);
        return {
          adjustments: newAdjustments,
          ...(state.showOriginal ? { showOriginal: false, previewOverride: null } : {}),
        };
      });
    }
  }
};

export const adjustmentsCopySource = () => {
  const selectedImage = photoEditorImage();
  const { libraryActivePath, multiSelectedPaths } = useLibraryStore.getState();
  const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
  return editingPath || libraryActivePath || multiSelectedPaths[0] || selectedImage?.path;
};

export function useEditorActions() {
  const { t } = useTranslation();
  const setEditor = useEditorStore((s) => s.setEditor);

  const setAdjustments = useCallback(
    (value: Partial<Adjustments> | ((prev: Adjustments) => Adjustments), label?: string, record?: HistoryRecord) => {
      if (refusesChange()) return;
      // A labelled action gets its own history step instead of merging with pending slider edits.
      if (label) debouncedSetHistory.flush();
      setEditor((state) => {
        const prev = state.adjustments;
        const newAdjustments = withAnchors(typeof value === 'function' ? value(prev) : { ...prev, ...value });
        const path = state.selectedImage?.path;
        if (newAdjustments === prev) return state;
        if (!(path && changesStyles(path, prev, newAdjustments)) && sameAdjustmentValue(newAdjustments, prev))
          return state;
        if (path) bufferEditorDraftDuringImport(path, newAdjustments);
        if (record) markHistoryRecord(newAdjustments, record);
        debouncedSetHistory(newAdjustments, label);
        return {
          adjustments: newAdjustments,
          ...(state.showOriginal ? { showOriginal: false, previewOverride: null } : {}),
        };
      });
      if (label) debouncedSetHistory.flush();
    },
    [setEditor],
  );

  const handleRotate = useCallback(
    (degrees: number) => {
      const { selectedImage, adjustments } = useEditorStore.getState();
      const increment = degrees > 0 ? 1 : 3;
      const newAspectRatio = adjustments.aspectRatio ? 1 / adjustments.aspectRatio : adjustments.aspectRatio;
      const newOrientationSteps = ((adjustments.orientationSteps || 0) + increment) % 4;
      const newCrop =
        selectedImage?.width && selectedImage?.height
          ? calculateCenteredCrop(selectedImage.width, selectedImage.height, newOrientationSteps, newAspectRatio)
          : null;

      setAdjustments((prev) => ({
        ...prev,
        aspectRatio: newAspectRatio,
        orientationSteps: newOrientationSteps,
        rotation: 0,
        crop: newCrop,
      }));
    },
    [setAdjustments],
  );

  const handleAutoAdjustments = useCallback(
    async (
      mode: AutoAdjustMode = AutoAdjustMode.Normal,
      edit: BatchEdit | null = null,
      only: AutoSlider | null = null,
    ) => {
      const { selectedImage, adjustments: before } = useEditorStore.getState();
      if (!selectedImage?.isReady) return;
      debouncedSetHistory.flush();
      try {
        const autoAdjustments: Adjustments = await invoke(Invokes.CalculateAutoAdjustments, {
          jsAdjustments: before,
          mode,
        });
        const current = useEditorStore.getState();
        if (current.selectedImage !== selectedImage || !current.selectedImage.isReady || current.adjustments !== before)
          return;
        joinBatchEdit(edit, () =>
          setAdjustments(
            (prev: Adjustments) => ({
              ...prev,
              ...(only ? { [only]: autoAdjustments[only] } : autoAdjustments),
              activeTools: mergeActiveTools(prev, only ? autoSliderTools(only) : autoAdjustments),
            }),
            only ? undefined : 'Auto adjustments',
          ),
        );
        if (only) debouncedSetHistory.flush();
      } catch (err) {
        toast.error(`Failed to apply auto adjustments: ${errorText(err)}`);
      }
    },
    [setAdjustments],
  );

  const autoStraighten = useCallback(
    async (edit: BatchEdit | null) => {
      const { selectedImage, isAutoStraightening } = useEditorStore.getState();
      if (!selectedImage || isAutoStraightening) return;
      setEditor({ isAutoStraightening: true });
      try {
        if (!selectedImage.isReady && !(await waitForImageReady(selectedImage.path))) return;
        const request = useEditorStore.getState();
        if (request.selectedImage?.path !== selectedImage.path) return;
        const rotation: number | null = await invoke(Invokes.CalculateAutoStraighten, {
          jsAdjustments: request.adjustments,
        });
        const current = useEditorStore.getState();
        const loadedImage = current.selectedImage;
        if (loadedImage?.path !== selectedImage.path || current.adjustments !== request.adjustments) return;
        if (rotation === null) {
          toast.info(t('editor.crop.autoStraightenNoLines'));
          return;
        }
        setEditor({ liveRotation: null, isStraightenActive: false });
        const next = withRotation(request.adjustments, loadedImage, rotation);
        joinBatchEdit(edit, () => setAdjustments(() => next));
      } catch (err) {
        toast.error(t('editor.crop.autoStraightenFailed', { error: errorText(err) }));
      } finally {
        setEditor({ isAutoStraightening: false });
      }
    },
    [setAdjustments, setEditor, t],
  );

  const handleAutoStraighten = useCallback(() => autoStraighten(null), [autoStraighten]);

  const toggleCompare = useCallback(() => {
    const mode = useSettingsStore.getState().appSettings?.compareMode ?? 'toggle';
    setEditor((state) =>
      state.showOriginal || state.compareView !== 'off'
        ? { showOriginal: false, previewOverride: null, compareView: 'off' }
        : getCompareState(mode, state.adjustments, state.compareStep),
    );
  }, [setEditor]);

  // Lightroom's Y: side-by-side Before/After without changing the saved compare mode.
  const toggleBeforeAfter = useCallback(() => {
    setEditor((state) =>
      state.compareView === 'sideBySide'
        ? { showOriginal: false, previewOverride: null, compareView: 'off' }
        : getCompareState('sideBySide', state.adjustments, state.compareStep),
    );
  }, [setEditor]);

  const selectCompareMode = useCallback(
    (mode: CompareMode) => {
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      if (appSettings) handleSettingsChange({ ...appSettings, compareMode: mode });
      setEditor((state) => getCompareState(mode, state.adjustments, state.compareStep));
    },
    [setEditor],
  );

  const handleLutSelect = useCallback(
    async (path: string, isBuiltIn: boolean = false) => {
      const isAndroid = useSettingsStore.getState().osPlatform === 'android';
      const stillOpen = captureOpenImage();
      try {
        const result: { size: number } = await invoke('load_and_parse_lut', { path });
        const name =
          isAndroid && path.startsWith('content://')
            ? await invoke<string>('resolve_android_content_uri_name', { uriStr: path })
            : path.split(/[\\/]/).pop() || 'LUT';
        if (!stillOpen()) return;
        setAdjustments((prev: Adjustments) => withLut(prev, { path, name, isBuiltIn, size: result.size }));
      } catch (err) {
        toast.error(`Failed to load LUT: ${errorText(err)}`);
      }
    },
    [setAdjustments],
  );

  const handleResetAdjustments = useCallback(
    (paths?: string[], toNeutral = false) => {
      if (!guardOfflineCommand(Invokes.ResetAdjustmentsForPaths)) return;
      const { multiSelectedPaths, setLibrary } = useLibraryStore.getState();
      const selectedImage = photoEditorImage();
      const pathsToReset = paths || multiSelectedPaths;
      if (!pathsToReset.length) return;
      pathsToReset.forEach((path) => globalImageCache.delete(path));
      debouncedSetHistory.flush();
      const edit = startBatchEdit('reset', pathsToReset);
      const before = useEditorStore.getState().adjustments;
      // A photo that still decodes is reset here too once its recipe has loaded; before that, the
      // loader reads the recipe again after the command.
      const active =
        selectedImage && !isAwaitingRecipe(useEditorStore.getState()) && pathsToReset.includes(selectedImage.path)
          ? selectedImage
          : null;
      const otherPaths = pathsToReset.filter((path) => path !== active?.path);
      const resetTarget = (image: Parameters<typeof createResetAdjustmentsWithLensDefaults>[0]) =>
        toNeutral ? createNeutralAdjustments(image!.path) : createResetAdjustmentsWithLensDefaults(image);
      const operations: Promise<void>[] = [];
      if (active) {
        operations.push(
          // While it decodes, `active` does not say yet whether it is a raw.
          resetTarget(active.isReady ? active : { path: active.path, width: 0, height: 0 }).then((reset) => {
            const current = useEditorStore.getState();
            if (current.selectedImage?.path !== active.path || current.adjustments !== before) return;
            void rememberAppliedStyleStack(active.path, null, reset);
            // In a batch this also sends the save, which says that it is a Reset.
            joinBatchEdit(edit, () => {
              setAdjustments(() => reset, 'Reset adjustments');
              noteReset(useEditorStore.getState().adjustments);
            });
            debouncedSetHistory.flush();
            if (useLibraryStore.getState().libraryActivePath === active.path)
              setLibrary({ libraryActiveAdjustments: reset });
          }),
        );
      }
      if (otherPaths.length) {
        operations.push(
          batchResult(
            sendBatchEdit(
              edit,
              otherPaths,
              (batch) =>
                invoke<BatchSidecarResult | undefined>(Invokes.ResetAdjustmentsForPaths, {
                  toNeutral,
                  ...batch,
                }),
              true,
            ),
            otherPaths,
          ).then(async ({ succeeded, failed }) => {
            const currentLibraryActivePath = useLibraryStore.getState().libraryActivePath;
            if (currentLibraryActivePath && succeeded.includes(currentLibraryActivePath)) {
              const reset = await resetTarget({
                path: currentLibraryActivePath,
                width: 0,
                height: 0,
              });
              if (useLibraryStore.getState().libraryActivePath === currentLibraryActivePath)
                setLibrary({ libraryActiveAdjustments: reset });
            }
            reportUnsaved(unsavedEdits(failed), pathsToReset);
          }),
        );
      }
      const work = Promise.all(operations).catch((error) =>
        toast.error(`Failed to reset adjustments: ${errorText(error)}`),
      );
      void edit?.finish(work);
    },
    [setAdjustments],
  );

  const handleAutoLensCorrection = useCallback(
    (paths?: string[]) => {
      const { multiSelectedPaths, libraryActivePath, setLibrary } = useLibraryStore.getState();
      const { selectedImage } = useEditorStore.getState();
      const pathsToUpdate = paths?.length
        ? paths
        : multiSelectedPaths.length
          ? multiSelectedPaths
          : selectedImage
            ? [selectedImage.path]
            : [];
      if (!pathsToUpdate.length) return;
      pathsToUpdate.forEach((path) => globalImageCache.delete(path));
      debouncedSetHistory.flush();
      const edit = startBatchEdit('lens', pathsToUpdate);
      const before = useEditorStore.getState().adjustments;
      // Like a reset: the Editor has the recipe of a photo that still decodes and would save it over the file's.
      const active =
        selectedImage && !isAwaitingRecipe(useEditorStore.getState()) && pathsToUpdate.includes(selectedImage.path)
          ? selectedImage
          : null;
      const otherPaths = pathsToUpdate.filter((path) => path !== active?.path);
      const operations: Promise<void>[] = [];
      if (active) {
        // The bulk writer reads saved recipes. Resolve the editor's lens patch
        // without writing that path, so neither a draft nor a later autosave
        // can be replaced by an older on-disk recipe.
        operations.push(
          invoke<Partial<Adjustments>>(Invokes.GetDefaultRawLensAdjustments, {
            path: active.path,
            forceAuto: true,
          }).then((lens) => {
            const current = useEditorStore.getState();
            if (current.selectedImage?.path !== active.path || current.adjustments !== before) return;
            const next: Adjustments = {
              ...before,
              ...LENS_CORRECTION_AUTO,
              lensMaker: lens.lensMaker ?? null,
              lensModel: lens.lensModel ?? null,
              lensDistortionParams: lens.lensDistortionParams ?? null,
            };
            joinBatchEdit(edit, () => setAdjustments(() => next, 'Auto lens correction'));
            debouncedSetHistory.flush();
            if (useLibraryStore.getState().libraryActivePath === active.path)
              setLibrary({ libraryActiveAdjustments: next });
          }),
        );
      }
      if (otherPaths.length) {
        operations.push(
          batchResult(
            sendBatchEdit(
              edit,
              otherPaths,
              (batch) => invoke<BatchSidecarResult | undefined>('apply_auto_lens_correction_to_paths', { ...batch }),
              true,
            ),
            otherPaths,
          ).then(async ({ succeeded, failed }) => {
            if (libraryActivePath && succeeded.includes(libraryActivePath)) {
              const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: libraryActivePath });
              if (
                useLibraryStore.getState().libraryActivePath === libraryActivePath &&
                meta.adjustments &&
                !meta.adjustments.is_null
              )
                setLibrary({ libraryActiveAdjustments: normalizeLoadedAdjustments(meta.adjustments) });
            }
            reportUnsaved(unsavedEdits(failed), pathsToUpdate);
          }),
        );
      }
      const work = Promise.all(operations).catch((error) =>
        toast.error(`Failed to apply auto lens correction: ${errorText(error)}`),
      );
      void edit?.finish(work);
    },
    [setAdjustments],
  );

  const handleAutoStraightenPaths = useCallback(
    (paths: string[]) => {
      const beforeBatch = useEditorStore.getState();
      const { selectedImage } = beforeBatch;
      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = paths.filter((path) => path !== editingPath);
      const edit = startBatchEdit('straighten', paths);
      const straightened = batchPaths.length < paths.length ? autoStraighten(edit) : undefined;
      if (batchPaths.length === 0) return;
      batchPaths.forEach((p) => globalImageCache.delete(p));
      const work = sendBatchEdit(edit, batchPaths, (batch) =>
        invoke<UnsavedPhoto[] | undefined>(Invokes.ApplyAutoStraightenToPaths, batch),
      )
        .catch((err) => noneSaved(batchPaths, err))
        .then((unsaved) => reportUnsaved(unsaved ?? [], paths))
        .then(() =>
          reloadAdjustmentsForPaths(
            batchPaths,
            { path: selectedImage?.path, adjustments: beforeBatch.adjustments },
            edit,
          ),
        )
        .catch((err) => toast.error(t('editor.crop.autoStraightenFailed', { error: errorText(err) })));
      void edit?.finish(Promise.all([straightened, work]));
    },
    [autoStraighten, t],
  );

  const handleEnableAdjustments = useCallback(
    (paths: string[], patch: Partial<Adjustments>) => {
      if (routeLookPatch(patch)) return;
      const beforeBatch = useEditorStore.getState();
      const { selectedImage } = beforeBatch;
      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = paths.filter((path) => path !== editingPath);
      const edit = startBatchEdit('edit', paths);
      if (batchPaths.length < paths.length) {
        joinBatchEdit(edit, () => setAdjustments((prev: Adjustments) => ({ ...prev, ...patch })));
      }
      if (batchPaths.length === 0) return;
      batchPaths.forEach((p) => globalImageCache.delete(p));
      const work = batchResult(
        sendBatchEdit(
          edit,
          batchPaths,
          (batch) =>
            invoke<BatchSidecarResult | undefined>(Invokes.ApplyAdjustmentsToPaths, {
              adjustments: patch,
              ...batch,
            }),
          true,
        ),
        batchPaths,
      )
        .then(async ({ succeeded, failed }) => {
          if (succeeded.length) {
            await reloadAdjustmentsForPaths(
              succeeded,
              { path: selectedImage?.path, adjustments: beforeBatch.adjustments },
              edit,
            );
          }
          reportUnsaved(unsavedEdits(failed), paths);
        })
        .catch((err) => toast.error(`Failed to apply adjustments: ${errorText(err)}`));
      void edit?.finish(work);
    },
    [setAdjustments],
  );

  const readCopy = useCallback(async (pathOrEvent?: string | SyntheticEvent): Promise<CopiedAdjustments | null> => {
    const pathOverride = typeof pathOrEvent === 'string' ? pathOrEvent : undefined;
    const { selectedImage, adjustments } = useEditorStore.getState();
    const library = useLibraryStore.getState();
    const { libraryActivePath, multiSelectedPaths } = library;

    // A click selects the photo at once and the editor session follows: copy what was clicked.
    const editingPath =
      useUIStore.getState().activeView === 'editor' && selectedImage
        ? (requestedImagePath() ?? selectedImage.path)
        : undefined;
    const chosen = pathOverride || editingPath || libraryActivePath || multiSelectedPaths[0] || selectedImage?.path;
    if (!chosen) return null;
    const editorSource = selectedImage?.path === chosen && !isAwaitingRecipe(useEditorStore.getState());
    const readyImage = editorSource && selectedImage.isReady ? selectedImage : null;
    const editorSnapshot = editorSource ? JSON.stringify(adjustments) : null;
    const file = library.imageList.find((item) => item.path === chosen);
    const isRaw = readyImage ? readyImage.isRaw : (file?.is_raw ?? isRawPath(chosen));
    const read = async (pathToCopyFrom: string): Promise<CopiedAdjustments> => {
      let sourceAdjustments: Adjustments | null = null;
      if (editorSource) {
        sourceAdjustments = structuredClone(adjustments);
      } else {
        const meta = await readSavedPhoto(pathToCopyFrom, () =>
          invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: pathToCopyFrom }),
        );
        if (meta?.adjustments && !meta.adjustments.is_null) {
          sourceAdjustments = normalizeLoadedAdjustments(meta.adjustments);
        }
      }

      const source = sourceAdjustments ? structuredClone(sourceAdjustments) : null;
      const shown = editorSource ? adjustments : sourceAdjustments;
      const styles = shown && (await readStyles(pathToCopyFrom, shown).catch(() => null));
      const spots = shown && (await copySpots(pathToCopyFrom, shown));
      let defaults: Adjustments;
      let settings;
      do {
        settings = useSettingsStore.getState().appSettings;
        defaults = await createResetAdjustmentsWithLensDefaults(
          readyImage
            ? readyImage
            : {
                path: pathToCopyFrom,
                width: 0,
                height: 0,
                isRaw: file?.is_raw,
              },
        );
      } while (useSettingsStore.getState().appSettings !== settings);
      const current = useEditorStore.getState();
      if (
        editorSource &&
        current.selectedImage?.path === pathToCopyFrom &&
        !isAwaitingRecipe(current) &&
        JSON.stringify(current.adjustments) !== editorSnapshot
      ) {
        throw new CopyStopped(i18n.t('editor.copySkippedChanged'));
      }
      // Unopened photos with no saved recipe use the same resolved fresh defaults
      // as their comparison baseline; saved objects keep their own interpretation.
      // Only raws have a camera match, so a copy from another photo leaves the target's alone.
      const adjustmentsToCopy = captureAdjustments(
        source ?? defaults,
        isRaw ? COPYABLE_ADJUSTMENT_KEYS : COPYABLE_ADJUSTMENT_KEYS.filter((key) => !CAMERA_LOOK_KEYS.includes(key)),
      );
      return {
        copiedAdjustments: adjustmentsToCopy,
        copiedAdjustmentDefaults: {
          adjustments: adjustmentsToCopy,
          defaults: structuredClone(defaults),
          styles,
          spots,
        },
      };
    };
    // What the Editor shows is this photo's under any name.
    return readFollowed(chosen, (now) => read(now).finally(() => (editorSource ? undefined : waitForNewName(now))));
  }, []);

  const handleCopyAdjustments = useCallback(
    async (pathOrEvent?: string | SyntheticEvent) => {
      if (!guardOfflineCommand(Invokes.LoadMetadata)) return;
      if (routeLookCopy()) return;
      const request = ++copyRequest;
      const { copiedAdjustments: olderCopy, setEditor } = useEditorStore.getState();
      const isNewest = () => request === copyRequest && useEditorStore.getState().copiedAdjustments === olderCopy;
      let limit: ReturnType<typeof setTimeout> | undefined;
      const tooLong = new Promise<never>((_, reject) => {
        limit = setTimeout(() => reject(new CopyStopped(i18n.t('editor.copyTooLong'))), COPY_LIMIT_MS);
      });
      const copy = Promise.race([readCopy(pathOrEvent), tooLong]).then(
        (copied) => {
          if (copied && isNewest()) {
            setEditor(copied);
            useProcessStore.getState().setProcess({ isCopied: true });
          }
          return copied;
        },
        (err) => {
          if (err instanceof CopyStopped) toast.info(err.message);
          else toast.error(`Failed to load metadata for copying: ${errorText(err)}`);
          // The older copy would be pasted as if it were this one.
          if (isNewest()) setEditor({ copiedAdjustments: null, copiedAdjustmentDefaults: null });
          return null;
        },
      );
      runningCopy = copy;
      await copy;
      clearTimeout(limit);
      if (runningCopy === copy) runningCopy = null;
    },
    [readCopy],
  );

  const pasteAdjustments = useCallback(
    (pathsToPaste: string[], copied: CopiedAdjustments) => {
      const editorState = useEditorStore.getState();
      const { selectedImage, adjustments } = editorState;
      const { copiedAdjustments } = copied;
      const { appSettings } = useSettingsStore.getState();
      const { setProcess } = useProcessStore.getState();

      if (!copiedAdjustments || !appSettings) return;

      const mode = appSettings.copyPasteSettings?.mode ?? PasteMode.Merge;
      const includedAdjustments = appSettings.copyPasteSettings?.includedAdjustments ?? COPYABLE_ADJUSTMENT_KEYS;
      // Old/programmatically supplied clipboards have no source provenance;
      // retain their previous baseline instead of borrowing the target photo's.
      const defaults = resolvedCopiedDefaults(copied);
      const adjustmentsToApply = captureAdjustments(
        copiedAdjustments,
        includedAdjustments,
        mode === PasteMode.Merge ? defaults : undefined,
      );

      if (adjustmentsToApply.exposure !== undefined) {
        adjustmentsToApply.baselineExposure = copiedAdjustments.baselineExposure ?? false;
        adjustmentsToApply.cameraExposureCompensation = copiedAdjustments.cameraExposureCompensation ?? false;
      }

      if (Object.prototype.hasOwnProperty.call(adjustmentsToApply, LensAdjustment.LensMaker)) {
        if (!adjustmentsToApply.lensMaker) {
          adjustmentsToApply.lensDistortionParams = null;
        }
      }

      const source = copied.copiedAdjustmentDefaults;
      const own = source?.adjustments === copiedAdjustments ? source : null;
      const spots = (includedAdjustments.includes(CLONE_HEAL_SPOTS) && own?.spots) || undefined;
      if (typeof spots === 'string') toast.error(`Failed to paste adjustments: ${spots}`);
      const pastedStyles = stylesToPaste(own?.styles ?? null, copiedAdjustments, defaults, mode, includedAdjustments);
      // Spots take the way of the Styles too: each photo, also the open one, needs its own.
      const styleChange: StylesChange | null =
        spots && typeof spots !== 'string'
          ? { ...(pastedStyles ?? { steps: [], patch: adjustmentsToApply }), spots }
          : pastedStyles;

      if (!styleChange && Object.keys(adjustmentsToApply).length === 0) {
        setProcess({ isPasted: true });
        return;
      }

      let pathsToUpdate = pathsToPaste;
      // The open photo's recipe has not loaded: its sidecar may be read before or after the backend
      // write, and `adjustments` is still the previous photo's. Leave it out and say so.
      if (selectedImage && isAwaitingRecipe(editorState) && pathsToUpdate.includes(selectedImage.path)) {
        pathsToUpdate = pathsToUpdate.filter((p) => p !== selectedImage.path);
        toast.info(i18n.t('editor.pasteSkippedLoading'));
      }
      if (pathsToUpdate.length === 0) return;

      pathsToUpdate.forEach((p) => globalImageCache.delete(p));

      const openPath = selectedImage && pathsToUpdate.includes(selectedImage.path) ? selectedImage.path : null;
      const edit = startBatchEdit('paste', pathsToUpdate);
      if (styleChange) {
        // The Editor's own step comes only after the photo was read: until then an undo drops the paste.
        const hold = edit ? null : holdAction();
        const work = pasteStyles(
          pathsToUpdate,
          openPath,
          styleChange,
          edit,
          (next) => setAdjustments(() => next, 'Paste adjustments'),
          hold?.end,
        )
          .finally(() => hold?.end())
          .then(({ succeeded }) => succeeded.length > 0 && setProcess({ isPasted: true }))
          .catch((err) => toast.error(`Failed to paste adjustments: ${errorText(err)}`));
        void edit?.finish(work);
        return;
      }
      const sent = sendBatchEdit(
        edit,
        pathsToUpdate,
        (batch) =>
          invoke<BatchSidecarResult | undefined>(Invokes.ApplyAdjustmentsToPaths, {
            adjustments: adjustmentsToApply,
            dropsStyles: true,
            ...batch,
          }),
        true,
      );
      if (openPath) {
        forgetCleanEditorDraft();
        const next = withAnchors(
          normalizeLensPolicyVersion(
            pastePatchOnto(adjustments, adjustmentsToApply),
            adjustmentsToApply,
            adjustments,
          ) as Adjustments,
        );
        const stack = styleSnapshot(openPath, adjustments);
        if (stack) rememberStyleSnapshot(openPath, next, dropOverwrittenStyles(stack, adjustmentsToApply, next));
        joinBatchEdit(edit, () => setAdjustments(() => next, 'Paste adjustments'));
      }
      const pastedSnapshot = openPath ? useEditorStore.getState().adjustments : null;
      const prePaste = adjustments as unknown as Record<string, unknown>;
      const shown = openPath ? noteShown(openPath) : null;

      const work = batchResult(sent, pathsToUpdate)
        .then(async ({ succeeded, failed }) => {
          if (succeeded.length > 0) {
            setProcess({ isPasted: true });
          }
          reportUnsavedPaste(unsavedEdits(failed), pathsToUpdate, openPath, pastedSnapshot);
          const library = useLibraryStore.getState();
          if (
            library.libraryActivePath &&
            library.libraryActivePath !== openPath &&
            succeeded.includes(library.libraryActivePath)
          ) {
            const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: library.libraryActivePath });
            if (
              meta.adjustments &&
              !meta.adjustments.is_null &&
              useLibraryStore.getState().libraryActivePath === library.libraryActivePath
            ) {
              library.setLibrary({ libraryActiveAdjustments: normalizeLoadedAdjustments(meta.adjustments) });
            }
          }
          if (!openPath || !pastedSnapshot || !succeeded.includes(openPath)) return;
          // The backend resolves the lens and may drop AI results copied from another photo
          // (they are regenerated for this one). Take those disk values, but only for pasted
          // keys the user has not changed since the paste, and never a pre-paste value from a
          // stale read.
          const meta = await readAfterPhotoWrites(openPath, () =>
            invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: openPath }),
          );
          const loaded = meta.adjustments;
          const { selectedImage: current, adjustments: latest } = useEditorStore.getState();
          if (!loaded || loaded.is_null || current?.path !== openPath) return;
          const onDisk = normalizeLoadedAdjustments(loaded) as unknown as Record<string, unknown>;
          const now = latest as unknown as Record<string, unknown>;
          const pasted = pastedSnapshot as unknown as Record<string, unknown>;
          const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
          // The backend works out nothing about the eyes (#1340).
          const { activeTools: _, ...values } = adjustmentsToApply;
          const keys = [...Object.keys(values), 'lensMaker', 'lensModel', 'lensDistortionParams'];
          const changes = Object.fromEntries(
            keys
              .filter(
                (key) =>
                  key in onDisk &&
                  same(now[key], pasted[key]) &&
                  !same(onDisk[key], now[key]) &&
                  !same(onDisk[key], prePaste[key]) &&
                  !shown?.had(key, onDisk[key]),
              )
              .map((key) => [key, onDisk[key]]),
          );
          if (Object.keys(changes).length === 0) return;
          const take = (label?: string) => setAdjustments((prev) => ({ ...prev, ...changes }) as Adjustments, label);
          // One paste is one step, unless it changed nothing before these values came.
          const isStep = !edit && pastedSnapshot !== adjustments;
          if (!isStep || !amendStep(pastedSnapshot, take)) joinBatchEdit(edit, () => take('Paste adjustments'));
        })
        .catch((err) => toast.error(`Failed to paste adjustments: ${errorText(err)}`))
        .finally(() => shown?.end());
      void edit?.finish(work);
    },
    [setAdjustments],
  );

  const handlePasteAdjustments = useCallback(
    (paths?: string[]) => {
      if (!guardOfflineCommand(Invokes.ApplyAdjustmentsToPaths)) return;
      if (routeLookPaste()) return;
      const { selectedImage } = useEditorStore.getState();
      const { multiSelectedPaths } = useLibraryStore.getState();
      const targets =
        paths || (multiSelectedPaths.length > 0 ? multiSelectedPaths : selectedImage ? [selectedImage.path] : []);
      const paste = { targets, now: (path: string) => path };
      const run = (copied: CopiedAdjustments | null) => {
        if (copied?.copiedAdjustments) {
          paste.targets = paste.targets.map(paste.now);
          // An older paste that still waits must not land on top of this one.
          for (const older of waitingPastes) {
            if (older === paste) break;
            older.targets = older.targets.filter((p) => !paste.targets.includes(older.now(p)));
          }
          if (paste.targets.length > 0) pasteAdjustments(paste.targets, copied);
        }
        waitingPastes.delete(paste);
      };
      if (!runningCopy) return run(useEditorStore.getState());
      waitingPastes.add(paste);
      // Not an undo step yet: an undo drops it, and a rename gives its photos other names.
      const hold = holdAction();
      paste.now = hold.now;
      const notice = setTimeout(() => {
        if (!hold.isDropped()) toast.info(i18n.t('editor.stillCopying'), { toastId: STILL_COPYING });
      }, 1000);
      void runningCopy.then((copied) => {
        clearTimeout(notice);
        toast.dismiss(STILL_COPYING);
        run(hold.end() ? copied : null);
      });
    },
    [pasteAdjustments],
  );

  const handleCropOrientationToggle = useCallback(() => {
    const { selectedImage } = useEditorStore.getState();
    if (!selectedImage?.width || !selectedImage.height) return;
    setAdjustments((prev) => {
      const steps = prev.orientationSteps || 0;
      const currentRatio = resolveAspectRatio(prev.aspectRatio, selectedImage, steps);
      if (!currentRatio || !Number.isFinite(currentRatio) || currentRatio <= 0 || currentRatio === 1) {
        return prev;
      }
      const aspectRatio = 1 / currentRatio;
      const { width, height } = getOrientedDimensions(selectedImage.width, selectedImage.height, steps);
      const crop = prev.crop;
      const center = crop
        ? {
            x: (crop.x + crop.width / 2) * (crop.unit === '%' ? width / 100 : 1),
            y: (crop.y + crop.height / 2) * (crop.unit === '%' ? height / 100 : 1),
          }
        : undefined;
      return {
        ...prev,
        aspectRatio,
        crop: calculateCenteredCrop(
          selectedImage.width,
          selectedImage.height,
          steps,
          aspectRatio,
          prev.rotation || 0,
          center,
        ),
      };
    });
  }, [setAdjustments]);

  const handleZoomChange = useCallback((zoomValue: number, fitToWindow: boolean = false) => {
    if (programCanvas()) {
      const editorState = useEditorStore.getState();
      const { baseRenderSize } = editorState;
      const dpr = getDevicePixelRatio();
      let targetZoomPercent: number;

      const { width: contentWidth, height: contentHeight } = getZoomContentSize(editorState, programCanvas());

      if (fitToWindow) {
        if (contentWidth > 0 && contentHeight > 0 && baseRenderSize.width > 0 && baseRenderSize.height > 0) {
          const contentAspect = contentWidth / contentHeight;
          const baseAspect = baseRenderSize.width / baseRenderSize.height;
          targetZoomPercent =
            contentAspect > baseAspect ? baseRenderSize.width / contentWidth : baseRenderSize.height / contentHeight;
        } else {
          targetZoomPercent = 1.0;
        }
      } else {
        targetZoomPercent = zoomValue / dpr;
      }

      targetZoomPercent = Math.max(0.1 / dpr, Math.min(2.0, targetZoomPercent));

      let transformZoom = 1.0;
      if (contentWidth > 0 && contentHeight > 0 && baseRenderSize.width > 0 && baseRenderSize.height > 0) {
        const contentAspect = contentWidth / contentHeight;
        const baseAspect = baseRenderSize.width / baseRenderSize.height;
        if (contentAspect > baseAspect) {
          transformZoom = (targetZoomPercent * contentWidth) / baseRenderSize.width;
        } else {
          transformZoom = (targetZoomPercent * contentHeight) / baseRenderSize.height;
        }
      }
      useEditorStore.getState().setEditor({ zoom: transformZoom });
      return;
    }
    const { selectedImage, baseRenderSize, setEditor } = useEditorStore.getState();
    if (!selectedImage) return;
    const zoom =
      !fitToWindow && baseRenderSize.renderScale > 0
        ? transformFromPercent(zoomValue, baseRenderSize.renderScale, getDpr())
        : 1;
    setEditor({
      zoom,
      zoomRequest: { imagePath: selectedImage.path, percent: fitToWindow ? null : zoomValue },
    });
  }, []);

  return {
    setAdjustments,
    handleRotate,
    handleAutoAdjustments,
    handleAutoStraighten,
    handleAutoStraightenPaths,
    handleLutSelect,
    handleResetAdjustments,
    handleAutoLensCorrection,
    handleEnableAdjustments,
    handleCopyAdjustments,
    handlePasteAdjustments,
    handleZoomChange,
    handleCropOrientationToggle,
    toggleCompare,
    toggleBeforeAfter,
    selectCompareMode,
  };
}
