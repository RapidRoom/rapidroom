import { rememberAppliedStyleStack } from '../utils/appliedPreset';
import { guardOfflineCommand } from '../utils/offlinePolicy';
import { editorDraftWrite } from '../utils/savedHistory';
import { createResetAdjustmentsWithLensDefaults } from '../utils/rawLensDefaults';
import { captureAdjustments } from '../utils/adjustmentCapture';
import { normalizeLensPolicyVersion } from '../utils/lensPolicyVersion';
import { getDpr, transformFromPercent } from '../utils/zoom';
import { useCallback, useEffect, useMemo, useRef, type SyntheticEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import * as dialog from '@tauri-apps/plugin-dialog';
import debounce from 'lodash.debounce';
import { toast } from 'react-toastify';
import { convertToPixelCrop } from 'react-image-crop';
import { useTranslation } from 'react-i18next';
import { TFunction } from 'i18next';
import { SignalHigh, SignalLow, SignalMedium } from 'lucide-react';
import {
  useEditorStore,
  debouncedSetHistory,
  getZoomContentSize,
  isAwaitingRecipe,
  loadedRecipePath,
  resolvedCopiedDefaults,
} from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useProcessStore } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import {
  Adjustments,
  AutoAdjustMode,
  INITIAL_ADJUSTMENTS,
  isSameCropGeometry,
  COPYABLE_ADJUSTMENT_KEYS,
  PasteMode,
  CROP_GEOMETRY_KEYS,
  LensAdjustment,
  getActiveTools,
  mergeActiveTools,
  normalizeLoadedAdjustments,
  setToolActive,
} from '../utils/adjustments';
import { originalComparisonAdjustments } from '../utils/originalAdjustments';
import originalAdjustmentKeys from '../utils/originalAdjustmentKeys.json';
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
import { type SelectedImage } from '../types/editor';
import { globalImageCache } from '../utils/ImageLRUCache';
import { isPathInCardRoot } from '../utils/cardMode';
import i18n from 'i18next';
import {
  queuePhotoWrite,
  pausePhotoWrites,
  waitForPhotoWrites,
  pendingPhotoWriteDrafts,
} from '../utils/photoWriteQueue';
import { getDevicePixelRatio } from '../utils/displayScale';
import {
  photoEditorImage,
  programCanvas,
  routeLookCopy,
  routeLookPaste,
  routeLookPatch,
} from '../store/videoIntegration';

interface LoadedMetadata {
  adjustments: (Adjustments & { is_null?: boolean }) | null;
}

export interface BatchSidecarFailure {
  path: string;
  error: string;
}

export interface BatchSidecarResult {
  succeeded: string[];
  failed: BatchSidecarFailure[];
}

function resolveBatchResult(result: BatchSidecarResult | undefined, requestedPaths: string[]): BatchSidecarResult {
  if (!result || !Array.isArray(result.succeeded) || !Array.isArray(result.failed)) {
    return { succeeded: requestedPaths, failed: [] };
  }
  return result;
}

function formatBatchFailure(failed: BatchSidecarFailure[]): string {
  return failed.map((item) => item.error).join('\n');
}

let copyRequest = 0;

export { debouncedSetHistory };

let cardEditNoticeShownFor: string | null = null;
const pendingEditorSaves = new Set<Promise<unknown>>();
export interface XmpEditorDraft {
  path: string;
  adjustments: Adjustments;
}
let queuedEditorDraft: XmpEditorDraft | undefined;
let persistedEditorDraft: XmpEditorDraft | undefined;
let cleanEditorDraft: XmpEditorDraft | undefined;
let inFlightEditorDraft: (XmpEditorDraft & { save: Promise<unknown> }) | undefined;

const EDITOR_CLOSE_SAVE_WAIT_MS = 3000;
const CLOSE_TIMEOUT_MESSAGE =
  'Your latest photo edits are still saving and may not be saved if you close now. Close anyway?';
const CLOSE_FAILED_MESSAGE =
  'Your latest photo edits could not be saved. Cancel to stay open and retry saving, or close anyway (unsaved edits will be lost).';

export interface CloseConfirmOptions {
  okLabel?: string;
  cancelLabel?: string;
}

async function confirmCloseWithPendingSave(message: string, options?: CloseConfirmOptions): Promise<boolean> {
  if (typeof dialog.ask === 'function') {
    return Boolean(
      await dialog.ask(message, {
        title: 'Unsaved edits',
        kind: 'warning',
        okLabel: options?.okLabel ?? 'Close anyway',
        cancelLabel: options?.cancelLabel ?? 'Cancel',
      }),
    );
  }
  return false;
}

export function markEditorDraftLoaded(path: string, adjustments: Adjustments): void {
  cleanEditorDraft = { path, adjustments };
}

export function markEditorDraftPersisted(path: string, adjustments: Adjustments): void {
  persistedEditorDraft = { path, adjustments };
  cleanEditorDraft = { path, adjustments };
}

useEditorStore.subscribe((state, prev) => {
  const image = state.selectedImage;
  if (!image?.isReady) return;
  if (image.path !== prev.selectedImage?.path || !prev.selectedImage?.isReady) {
    cleanEditorDraft = { path: image.path, adjustments: state.adjustments };
  }
});

let importSavePause: Map<string, XmpEditorDraft> | undefined;

const saveDebounce = debounce((path: string, adjustmentsToSave: Adjustments) => {
  queuedEditorDraft = undefined;
  const cardRoot = useLibraryStore.getState().cardBrowseRoot;
  if (isPathInCardRoot(path, cardRoot)) {
    if (cardEditNoticeShownFor !== cardRoot) {
      cardEditNoticeShownFor = cardRoot;
      toast.info(i18n.t('library.cardMode.editNotSaved'));
    }
    return;
  }
  const draft: XmpEditorDraft = { path, adjustments: adjustmentsToSave };
  const save = queuePhotoWrite(path, editorDraftWrite(path, adjustmentsToSave));
  const entry = { ...draft, save };
  inFlightEditorDraft = entry;
  pendingEditorSaves.add(save);
  void save.then(
    () => {
      pendingEditorSaves.delete(save);
      if (!cleanEditorDraft || cleanEditorDraft.path === path) {
        cleanEditorDraft = draft;
      }
      if (inFlightEditorDraft === entry) {
        inFlightEditorDraft = undefined;
      }
    },
    (err) => {
      pendingEditorSaves.delete(save);
      if (inFlightEditorDraft === entry) {
        inFlightEditorDraft = undefined;
      }
      if (persistedEditorDraft?.path === path && persistedEditorDraft.adjustments === adjustmentsToSave) {
        persistedEditorDraft = undefined;
      }
      console.error('Auto-save failed:', err);
      toast.error(`Failed to save changes: ${err}`);
    },
  );
  return save;
}, 300);

export const debouncedSave = Object.assign(
  (path: string, adjustments: Adjustments) => {
    const draft = { path, adjustments };
    if (persistedEditorDraft?.path === path) {
      if (persistedEditorDraft.adjustments === adjustments) return;
      persistedEditorDraft = undefined;
    }
    if (importSavePause) {
      importSavePause.set(path, draft);
      return;
    }
    queuedEditorDraft = draft;
    return saveDebounce(path, adjustments);
  },
  {
    cancel: () => {
      queuedEditorDraft = undefined;
      persistedEditorDraft = undefined;
      if (pendingEditorSaves.size === 0) inFlightEditorDraft = undefined;
      saveDebounce.cancel();
    },
    flush: () => saveDebounce.flush(),
  },
);

export function flushEditorDraft(): void {
  const selectedImage = photoEditorImage();
  let flushedDraft: XmpEditorDraft | undefined;
  // Once the photo's own recipe has loaded, an edit made while it still decodes is this photo's too.
  if (selectedImage && (selectedImage.isReady || loadedRecipePath() === selectedImage.path)) {
    const { adjustments } = useEditorStore.getState();
    const { path } = selectedImage;
    const matches = (draft: XmpEditorDraft | undefined) => draft?.path === path && draft.adjustments === adjustments;
    const committedOrInFlight = inFlightEditorDraft?.path === path ? inFlightEditorDraft : cleanEditorDraft;

    if (queuedEditorDraft?.path === path) {
      if (!matches(queuedEditorDraft)) {
        if (matches(committedOrInFlight) || matches(persistedEditorDraft)) {
          // The user undid back to what is already on disk / in flight: drop the stale queued edit.
          queuedEditorDraft = undefined;
          saveDebounce.cancel();
        } else {
          debouncedSave(path, adjustments);
          if (!importSavePause) flushedDraft = { path, adjustments };
        }
      }
    } else if (!matches(committedOrInFlight) && !matches(persistedEditorDraft)) {
      debouncedSave(path, adjustments);
      if (!importSavePause) flushedDraft = { path, adjustments };
    }
  }
  debouncedSave.flush();
  if (flushedDraft) {
    persistedEditorDraft = flushedDraft;
  }
}

export async function editorCloseGuard(
  confirmClose: (message: string, options?: CloseConfirmOptions) => Promise<boolean> = confirmCloseWithPendingSave,
): Promise<boolean> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    flushEditorDraft();
    const outcome = await Promise.race<'saved' | 'failed' | 'timeout'>([
      waitForPendingEditorSaves().then(
        () => 'saved' as const,
        () => 'failed' as const,
      ),
      new Promise<'timeout'>((resolve) => {
        timer = setTimeout(() => resolve('timeout'), EDITOR_CLOSE_SAVE_WAIT_MS);
      }),
    ]);
    if (outcome === 'saved') return true;
    if (outcome === 'failed') {
      return await confirmClose(CLOSE_FAILED_MESSAGE, {
        okLabel: 'Close anyway (unsaved edits will be lost)',
        cancelLabel: 'Cancel',
      }).catch(() => false);
    }
    return await confirmClose(CLOSE_TIMEOUT_MESSAGE, {
      okLabel: 'Close anyway (unsaved edits will be lost)',
      cancelLabel: 'Cancel',
    }).catch(() => false);
  } catch (err) {
    console.error('Failed to flush pending edits before closing:', err);
    return await confirmClose(CLOSE_FAILED_MESSAGE, {
      okLabel: 'Close anyway (unsaved edits will be lost)',
      cancelLabel: 'Cancel',
    }).catch(() => false);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

export async function waitForPendingEditorSaves(): Promise<void> {
  let failure: PromiseRejectedResult | undefined;
  while (pendingEditorSaves.size) {
    const results = await Promise.allSettled([...pendingEditorSaves]);
    for (const result of results) {
      if (result.status === 'rejected') failure ??= result;
    }
  }
  if (failure) throw failure.reason;
}

function captureEditorDraft(): XmpEditorDraft | undefined {
  const state = useEditorStore.getState();
  return state.selectedImage ? { path: state.selectedImage.path, adjustments: state.adjustments } : undefined;
}

export interface XmpImportSavePause {
  draft?: XmpEditorDraft;
  hasNewerDraft(path: string): boolean;
  finish(consumedPaths: string[]): void;
}

export async function prepareEditorDraftForXmpImport(targetPath?: string): Promise<XmpImportSavePause> {
  if (importSavePause) throw new Error('An XMP import is already in progress');
  const buffered = new Map<string, XmpEditorDraft>();
  const captured = new Map<string, XmpEditorDraft>();
  // Active snapshots supply import data; only pending edits need resuming.
  const queuedBeforePause = queuedEditorDraft;
  if (queuedBeforePause) captured.set(queuedBeforePause.path, queuedBeforePause);
  for (const draft of pendingPhotoWriteDrafts()) captured.set(draft.path, draft);
  const before = captureEditorDraft();
  if (before) captured.set(before.path, before);
  // Pause new requests synchronously, before waiting for existing writes. Never
  // flush a queued autosave into the incoming XMP packet.
  importSavePause = buffered;
  const resumePhotoWrites = pausePhotoWrites();
  debouncedSave.cancel();
  let finished = false;
  const finish = (consumedPaths: string[]) => {
    if (finished) return;
    finished = true;
    const current = captureEditorDraft();
    const writes = new Map<string, XmpEditorDraft>();
    if (queuedBeforePause && !consumedPaths.includes(queuedBeforePause.path)) {
      writes.set(queuedBeforePause.path, current?.path === queuedBeforePause.path ? current : queuedBeforePause);
    }
    for (const [path, draft] of buffered) {
      if (consumedPaths.includes(path) && draft.adjustments === captured.get(path)?.adjustments) continue;
      writes.set(path, current?.path === path ? current : draft);
    }
    importSavePause = undefined;
    resumePhotoWrites(
      (path, snapshot) =>
        !consumedPaths.includes(path) ||
        !snapshot ||
        (captured.has(path)
          ? snapshot !== captured.get(path)!.adjustments
          : buffered.get(path)?.adjustments === snapshot),
    );
    const entries = [...writes.values()];
    entries.forEach((draft, index) => {
      debouncedSave(draft.path, draft.adjustments);
      // The ordinary debounce has one slot; retain buffered writes to other photos.
      if (index < entries.length - 1) debouncedSave.flush();
    });
  };
  try {
    await waitForPendingEditorSaves();
    await waitForPhotoWrites();
    debouncedSetHistory.flush();
    for (const draft of pendingPhotoWriteDrafts()) captured.set(draft.path, draft);
    for (const [path, bufferedDraft] of buffered) captured.set(path, bufferedDraft);
    const active = captureEditorDraft();
    if (active) captured.set(active.path, active);
    const draft = targetPath ? captured.get(targetPath) : active;
    const hasNewerDraft = (path: string) => {
      const active = captureEditorDraft();
      const snapshot = captured.get(path);
      if (active?.path === path && snapshot && active.adjustments !== snapshot.adjustments) return true;
      return buffered.has(path) && buffered.get(path)?.adjustments !== snapshot?.adjustments;
    };
    return { draft, hasNewerDraft, finish };
  } catch (error) {
    finish([]);
    throw error;
  }
}
const waitForImageReady = (path: string) =>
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

const FRAME_KEYS = [
  ...new Set([
    ...CROP_GEOMETRY_KEYS,
    ...originalAdjustmentKeys.crop,
    'lensCorrectionMode',
    'lensMaker',
    'lensModel',
    'lensDistortionAmount',
    'lensDistortionEnabled',
  ]),
] as Array<keyof Adjustments>;

const HOVER_LEAVE_DELAY_MS = 150;

const withFrameOf = (next: Adjustments, frame: Adjustments): Adjustments => ({
  ...next,
  ...Object.fromEntries(FRAME_KEYS.map((key) => [key, frame[key]])),
});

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

const getCompareState = (mode: CompareMode, adjustments: Adjustments) =>
  mode === 'toggle'
    ? { showOriginal: true, previewOverride: originalComparisonAdjustments(adjustments), compareView: 'off' as const }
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
    (value: Partial<Adjustments> | ((prev: Adjustments) => Adjustments), label?: string) => {
      // A labelled action gets its own history step instead of merging with pending slider edits.
      if (label) debouncedSetHistory.flush();
      setEditor((state) => {
        if (isAwaitingRecipe(state)) return state;
        const prev = state.adjustments;
        const newAdjustments = typeof value === 'function' ? value(prev) : { ...prev, ...value };
        if (newAdjustments === prev) return state;
        if (importSavePause && state.selectedImage) {
          importSavePause.set(state.selectedImage.path, {
            path: state.selectedImage.path,
            adjustments: newAdjustments,
          });
        }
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
    async (mode: AutoAdjustMode = AutoAdjustMode.Normal) => {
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
        setAdjustments(
          (prev: Adjustments) => ({
            ...prev,
            ...autoAdjustments,
            activeTools: mergeActiveTools(prev, autoAdjustments),
          }),
          'Auto adjustments',
        );
      } catch (err) {
        toast.error(`Failed to apply auto adjustments: ${err}`);
      }
    },
    [setAdjustments],
  );

  const handleAutoStraighten = useCallback(async () => {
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
      setAdjustments((prev: Adjustments) => withRotation(prev, loadedImage, rotation));
    } catch (err) {
      toast.error(t('editor.crop.autoStraightenFailed', { error: String(err) }));
    } finally {
      setEditor({ isAutoStraightening: false });
    }
  }, [setAdjustments, setEditor, t]);

  const toggleCompare = useCallback(() => {
    const mode = useSettingsStore.getState().appSettings?.compareMode ?? 'toggle';
    setEditor((state) =>
      state.showOriginal || state.compareView !== 'off'
        ? { showOriginal: false, previewOverride: null, compareView: 'off' }
        : getCompareState(mode, state.adjustments),
    );
  }, [setEditor]);

  // Lightroom's Y: side-by-side Before/After without changing the saved compare mode.
  const toggleBeforeAfter = useCallback(() => {
    setEditor((state) =>
      state.compareView === 'sideBySide'
        ? { showOriginal: false, previewOverride: null, compareView: 'off' }
        : getCompareState('sideBySide', state.adjustments),
    );
  }, [setEditor]);

  const selectCompareMode = useCallback(
    (mode: CompareMode) => {
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      if (appSettings) handleSettingsChange({ ...appSettings, compareMode: mode });
      setEditor((state) => getCompareState(mode, state.adjustments));
    },
    [setEditor],
  );

  const handleLutSelect = useCallback(
    async (path: string, isBuiltIn: boolean = false) => {
      const isAndroid = useSettingsStore.getState().osPlatform === 'android';
      try {
        const result: { size: number } = await invoke('load_and_parse_lut', { path });
        const name =
          isAndroid && path.startsWith('content://')
            ? await invoke<string>('resolve_android_content_uri_name', { uriStr: path })
            : path.split(/[\\/]/).pop() || 'LUT';
        setAdjustments((prev: Adjustments) => withLut(prev, { path, name, isBuiltIn, size: result.size }));
      } catch (err) {
        toast.error(`Failed to load LUT: ${err}`);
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
      const before = useEditorStore.getState().adjustments;
      const active = selectedImage?.isReady && pathsToReset.includes(selectedImage.path) ? selectedImage : null;
      const otherPaths = pathsToReset.filter((path) => path !== active?.path);
      const resetTarget = (image: Parameters<typeof createResetAdjustmentsWithLensDefaults>[0]) =>
        toNeutral
          ? Promise.resolve({ ...structuredClone(INITIAL_ADJUSTMENTS), aiPatches: [] })
          : createResetAdjustmentsWithLensDefaults(image);
      const operations: Promise<void>[] = [];
      if (active) {
        operations.push(
          resetTarget(active).then((reset) => {
            const current = useEditorStore.getState();
            if (current.selectedImage !== active || !current.selectedImage.isReady || current.adjustments !== before)
              return;
            void rememberAppliedStyleStack(active.path, null, reset);
            setAdjustments(() => reset, 'Reset adjustments');
            debouncedSetHistory.flush();
            if (useLibraryStore.getState().libraryActivePath === active.path)
              setLibrary({ libraryActiveAdjustments: reset });
          }),
        );
      }
      if (otherPaths.length) {
        operations.push(
          invoke<BatchSidecarResult | undefined>(Invokes.ResetAdjustmentsForPaths, {
            paths: otherPaths,
            toNeutral,
          }).then(async (raw) => {
            const { succeeded, failed } = resolveBatchResult(raw, otherPaths);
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
            if (failed.length) {
              toast.error(`Failed to reset adjustments: ${formatBatchFailure(failed)}`);
            }
          }),
        );
      }
      void Promise.all(operations).catch((error) => toast.error(`Failed to reset adjustments: ${error}`));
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
      const before = useEditorStore.getState().adjustments;
      const active = selectedImage?.isReady && pathsToUpdate.includes(selectedImage.path) ? selectedImage : null;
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
            if (current.selectedImage !== active || !current.selectedImage.isReady || current.adjustments !== before)
              return;
            const next: Adjustments = {
              ...before,
              lensCorrectionMode: 'auto',
              cameraLensCorrectionVersion: 1,
              lensDistortionEnabled: true,
              lensTcaEnabled: true,
              lensVignetteEnabled: true,
              lensMaker: lens.lensMaker ?? null,
              lensModel: lens.lensModel ?? null,
              lensDistortionParams: lens.lensDistortionParams ?? null,
            };
            setAdjustments(next, 'Auto lens correction');
            debouncedSetHistory.flush();
            if (useLibraryStore.getState().libraryActivePath === active.path)
              setLibrary({ libraryActiveAdjustments: next });
          }),
        );
      }
      if (otherPaths.length) {
        operations.push(
          invoke<BatchSidecarResult | undefined>('apply_auto_lens_correction_to_paths', { paths: otherPaths }).then(
            async (raw) => {
              const { succeeded, failed } = resolveBatchResult(raw, otherPaths);
              if (libraryActivePath && succeeded.includes(libraryActivePath)) {
                const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: libraryActivePath });
                if (
                  useLibraryStore.getState().libraryActivePath === libraryActivePath &&
                  meta.adjustments &&
                  !meta.adjustments.is_null
                )
                  setLibrary({ libraryActiveAdjustments: normalizeLoadedAdjustments(meta.adjustments) });
              }
              if (failed.length) {
                toast.error(`Failed to apply auto lens correction: ${formatBatchFailure(failed)}`);
              }
            },
          ),
        );
      }
      void Promise.all(operations).catch((error) => toast.error(`Failed to apply auto lens correction: ${error}`));
    },
    [setAdjustments],
  );

  const handleAutoStraightenPaths = useCallback(
    (paths: string[]) => {
      const beforeBatch = useEditorStore.getState();
      const { selectedImage } = beforeBatch;
      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = paths.filter((path) => path !== editingPath);
      if (batchPaths.length < paths.length) {
        handleAutoStraighten();
      }
      if (batchPaths.length === 0) return;
      batchPaths.forEach((p) => globalImageCache.delete(p));
      invoke(Invokes.ApplyAutoStraightenToPaths, { paths: batchPaths })
        .then(() =>
          reloadAdjustmentsForPaths(batchPaths, { path: selectedImage?.path, adjustments: beforeBatch.adjustments }),
        )
        .catch((err) => toast.error(t('editor.crop.autoStraightenFailed', { error: String(err) })));
    },
    [handleAutoStraighten, t],
  );

  const handleEnableAdjustments = useCallback(
    (paths: string[], patch: Partial<Adjustments>) => {
      if (routeLookPatch(patch)) return;
      const beforeBatch = useEditorStore.getState();
      const { selectedImage } = beforeBatch;
      const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
      const batchPaths = paths.filter((path) => path !== editingPath);
      if (batchPaths.length < paths.length) {
        setAdjustments((prev: Adjustments) => ({ ...prev, ...patch }));
      }
      if (batchPaths.length === 0) return;
      batchPaths.forEach((p) => globalImageCache.delete(p));
      invoke<BatchSidecarResult | undefined>(Invokes.ApplyAdjustmentsToPaths, {
        paths: batchPaths,
        adjustments: patch,
      })
        .then(async (raw) => {
          const { succeeded, failed } = resolveBatchResult(raw, batchPaths);
          if (succeeded.length) {
            await reloadAdjustmentsForPaths(succeeded, {
              path: selectedImage?.path,
              adjustments: beforeBatch.adjustments,
            });
          }
          if (failed.length) {
            toast.error(`Failed to apply adjustments: ${formatBatchFailure(failed)}`);
          }
        })
        .catch((err) => toast.error(`Failed to apply adjustments: ${err}`));
    },
    [setAdjustments],
  );

  const handleCopyAdjustments = useCallback(async (pathOrEvent?: string | SyntheticEvent) => {
    if (!guardOfflineCommand(Invokes.LoadMetadata)) return;
    if (routeLookCopy()) return;
    const request = ++copyRequest;
    const pathOverride = typeof pathOrEvent === 'string' ? pathOrEvent : undefined;
    const { selectedImage, adjustments } = useEditorStore.getState();
    const library = useLibraryStore.getState();
    const { libraryActivePath, multiSelectedPaths } = library;
    const settings = useSettingsStore.getState().appSettings;
    let sourceAdjustments: Adjustments | null = null;

    const editingPath = useUIStore.getState().activeView === 'editor' ? selectedImage?.path : undefined;
    const pathToCopyFrom =
      pathOverride || editingPath || libraryActivePath || multiSelectedPaths[0] || selectedImage?.path;
    if (!pathToCopyFrom) return;
    const editorSource = selectedImage?.path === pathToCopyFrom;
    const editorSnapshot = editorSource ? JSON.stringify(adjustments) : null;
    const isCurrent = () => {
      const current = useEditorStore.getState();
      const activeLibrary = useLibraryStore.getState();
      return (
        request === copyRequest &&
        current.selectedImage === selectedImage &&
        useSettingsStore.getState().appSettings === settings &&
        (editorSource
          ? current.adjustments === adjustments && JSON.stringify(current.adjustments) === editorSnapshot
          : activeLibrary.libraryActivePath === libraryActivePath &&
            activeLibrary.multiSelectedPaths === multiSelectedPaths &&
            activeLibrary.currentFolderPath === library.currentFolderPath &&
            activeLibrary.libraryActiveAdjustments === library.libraryActiveAdjustments)
      );
    };

    if (selectedImage && pathToCopyFrom === selectedImage.path) {
      sourceAdjustments = structuredClone(adjustments);
    } else if (pathToCopyFrom) {
      try {
        const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: pathToCopyFrom });
        if (meta?.adjustments && !meta.adjustments.is_null) {
          sourceAdjustments = normalizeLoadedAdjustments(meta.adjustments);
        }
      } catch (err) {
        if (isCurrent()) toast.error(`Failed to load metadata for copying: ${err}`);
        return;
      }
    }

    if (!isCurrent()) return;
    const source = sourceAdjustments ? structuredClone(sourceAdjustments) : null;
    const file = library.imageList.find((item) => item.path === pathToCopyFrom);
    let defaults: Adjustments;
    try {
      defaults = await createResetAdjustmentsWithLensDefaults(
        editorSource
          ? selectedImage
          : {
              path: pathToCopyFrom,
              width: 0,
              height: 0,
              isRaw: file?.is_raw,
            },
      );
    } catch (err) {
      if (isCurrent()) toast.error(`Failed to load metadata for copying: ${err}`);
      return;
    }
    if (!isCurrent()) return;
    // Unopened photos with no saved recipe use the same resolved fresh defaults
    // as their comparison baseline; saved objects keep their own interpretation.
    const adjustmentsToCopy = captureAdjustments(source ?? defaults, COPYABLE_ADJUSTMENT_KEYS);
    useEditorStore.getState().setEditor({
      copiedAdjustments: adjustmentsToCopy,
      copiedAdjustmentDefaults: { adjustments: adjustmentsToCopy, defaults: structuredClone(defaults) },
    });
    useProcessStore.getState().setProcess({ isCopied: true });
  }, []);

  const handlePasteAdjustments = useCallback(
    (paths?: string[]) => {
      if (!guardOfflineCommand(Invokes.ApplyAdjustmentsToPaths)) return;
      if (routeLookPaste()) return;
      const editorState = useEditorStore.getState();
      const { copiedAdjustments, selectedImage, adjustments } = editorState;
      const { multiSelectedPaths } = useLibraryStore.getState();
      const { appSettings } = useSettingsStore.getState();
      const { setProcess } = useProcessStore.getState();

      if (!copiedAdjustments || !appSettings) return;

      const mode = appSettings.copyPasteSettings?.mode ?? PasteMode.Merge;
      const includedAdjustments = appSettings.copyPasteSettings?.includedAdjustments ?? COPYABLE_ADJUSTMENT_KEYS;
      // Old/programmatically supplied clipboards have no source provenance;
      // retain their previous baseline instead of borrowing the target photo's.
      const defaults = resolvedCopiedDefaults(editorState);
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

      if (Object.keys(adjustmentsToApply).length === 0) {
        setProcess({ isPasted: true });
        return;
      }

      let pathsToUpdate =
        paths || (multiSelectedPaths.length > 0 ? multiSelectedPaths : selectedImage ? [selectedImage.path] : []);
      // The open photo's recipe has not loaded: its sidecar may be read before or after the backend
      // write, and `adjustments` is still the previous photo's. Leave it out and say so.
      if (selectedImage && isAwaitingRecipe(editorState) && pathsToUpdate.includes(selectedImage.path)) {
        pathsToUpdate = pathsToUpdate.filter((p) => p !== selectedImage.path);
        toast.info(i18n.t('editor.pasteSkippedLoading'));
      }
      if (pathsToUpdate.length === 0) return;

      pathsToUpdate.forEach((p) => globalImageCache.delete(p));

      const openPath = selectedImage && pathsToUpdate.includes(selectedImage.path) ? selectedImage.path : null;
      if (openPath) {
        setAdjustments(
          normalizeLensPolicyVersion(
            { ...adjustments, ...adjustmentsToApply },
            adjustmentsToApply,
            adjustments,
          ) as Adjustments,
          'Paste adjustments',
        );
      }
      const pastedSnapshot = openPath ? useEditorStore.getState().adjustments : null;
      const prePaste = adjustments as unknown as Record<string, unknown>;

      invoke<BatchSidecarResult | undefined>(Invokes.ApplyAdjustmentsToPaths, {
        paths: pathsToUpdate,
        adjustments: adjustmentsToApply,
      })
        .then(async (raw) => {
          const { succeeded, failed } = resolveBatchResult(raw, pathsToUpdate);
          if (succeeded.length > 0) {
            setProcess({ isPasted: true });
          }
          if (failed.length > 0) {
            toast.error(`Failed to paste adjustments: ${formatBatchFailure(failed)}`);
          }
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
          const meta = await invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: openPath });
          const loaded = meta.adjustments;
          const { selectedImage: current, adjustments: latest } = useEditorStore.getState();
          if (!loaded || loaded.is_null || current?.path !== openPath) return;
          const onDisk = normalizeLoadedAdjustments(loaded) as unknown as Record<string, unknown>;
          const now = latest as unknown as Record<string, unknown>;
          const pasted = pastedSnapshot as unknown as Record<string, unknown>;
          const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
          const keys = [...Object.keys(adjustmentsToApply), 'lensMaker', 'lensModel', 'lensDistortionParams'];
          const changes = Object.fromEntries(
            keys
              .filter(
                (key) =>
                  key in onDisk &&
                  same(now[key], pasted[key]) &&
                  !same(onDisk[key], now[key]) &&
                  !same(onDisk[key], prePaste[key]),
              )
              .map((key) => [key, onDisk[key]]),
          );
          if (Object.keys(changes).length === 0) return;
          setAdjustments((prev) => ({ ...prev, ...changes }) as Adjustments, 'Paste adjustments');
        })
        .catch((err) => toast.error(`Failed to paste adjustments: ${err}`));
    },
    [setAdjustments],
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
