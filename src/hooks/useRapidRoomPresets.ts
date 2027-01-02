import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import { useUIStore } from '../store/useUIStore';
import type { Preset, SelectedImage } from '../types/editor';
import type { Adjustments } from '../utils/adjustments';
import { commitPresetApplication, preparePresetApplication, prepareStyleRemoval } from '../utils/presetApplication';
import {
  clearPresetHoverPreview,
  createDelayedHoverPreview,
  registerHoverPreviewClearer,
} from '../utils/presetHoverPreview';
import { savePresetDialog } from '../utils/rapidroom/presetFolder';
import { resolveRecentPresets, useRecentPresetsStore } from '../utils/rapidroom/recentPresets';
import { debouncedSetHistory, type useHoverPreview } from './useEditorActions';
import type { UserPreset } from './usePresets';
import { useAppliedPreset } from './useAppliedPreset';

type HoverPreview = ReturnType<typeof useHoverPreview>;
type HoverBuild = (adjustments: Adjustments) => Adjustments;
type SetAdjustments = (updater: (prev: Adjustments) => Adjustments, label?: string) => void;

// Delays hover-preview start so sweeping across preset rows does not trigger a render per row.
export function useRapidRoomDelayedHoverPreview(hoverPreview: HoverPreview): HoverPreview {
  const baseRef = useRef(hoverPreview);
  baseRef.current = hoverPreview;

  const controller = useMemo(
    () =>
      createDelayedHoverPreview<HoverBuild>({
        show: (build) => baseRef.current.show(build),
      }),
    [],
  );

  useEffect(() => {
    const unregister = registerHoverPreviewClearer(controller.cancel);
    return () => {
      unregister();
      controller.cancel();
    };
  }, [controller]);

  return useMemo(() => ({ show: controller.show, leave: controller.leave }), [controller]);
}

export function useRapidRoomRecentPresets(visiblePresets: UserPreset[], deletingItemId: string | null): Preset[] {
  const recentPresetIds = useRecentPresetsStore((s) => s.recentPresetIds);
  return useMemo(
    () => resolveRecentPresets(recentPresetIds, visiblePresets, deletingItemId),
    [recentPresetIds, visiblePresets, deletingItemId],
  );
}

// The applied preset or style stack for the open photo, and the Applied Styles section's open state.
export function useRapidRoomAppliedPresets() {
  const appliedPreset = useAppliedPreset();
  const appliedStyles = appliedPreset?.stack?.entries ?? [];
  const appliedPosition = (id: string) => {
    const index = appliedStyles.findIndex((entry) => entry.presetId === id);
    return index < 0 ? undefined : index + 1;
  };
  const [appliedExpanded, setAppliedExpanded] = useState(true);
  return { appliedPreset, appliedStyles, appliedPosition, appliedExpanded, setAppliedExpanded };
}

// Per-row applied/active state for a preset list item.
export const rapidRoomPresetRowState =
  (
    { appliedPreset, appliedStyles, appliedPosition }: ReturnType<typeof useRapidRoomAppliedPresets>,
    activePresetId: string | null,
    presetIntensity: number,
    isActivePresetExpanded: boolean,
  ) =>
  (id: string) => ({
    isActive: id === activePresetId && isActivePresetExpanded,
    isApplied: !!appliedPosition(id) || id === appliedPreset?.id,
    appliedPosition: appliedPosition(id),
    intensity:
      appliedStyles.find((entry) => entry.presetId === id)?.amount ??
      (id === activePresetId ? presetIntensity : id === appliedPreset?.id ? appliedPreset.amount : 100),
  });

export function applyRapidRoomPhotoPreset(preset: Preset, setAdjustments: SetAdjustments): boolean {
  clearPresetHoverPreview();
  debouncedSetHistory.flush();
  try {
    const plan = preparePresetApplication(preset, 100);
    commitPresetApplication(plan, (next) => setAdjustments(() => next, plan.application.label));
    debouncedSetHistory.flush();
    if (plan.application.stack && !plan.application.stackChanged) {
      const message = i18n.t('editor.presets.alreadyApplied', { name: preset.name });
      const toastId = 'preset-already-applied';
      // A second message with the id of one on screen would be dropped, with the other Style's name left.
      if (toast.isActive(toastId)) toast.update(toastId, { render: message });
      else toast.info(message, { toastId });
    }
    return true;
  } catch (error) {
    toast.info(String(error instanceof Error ? error.message : error));
    return false;
  }
}

export function removeRapidRoomStyle(id: string, hoverPreview: HoverPreview, setAdjustments: SetAdjustments) {
  hoverPreview.show(null);
  debouncedSetHistory.flush();
  try {
    const plan = prepareStyleRemoval(id);
    commitPresetApplication(plan, (next) => setAdjustments(() => next, plan.application.label));
    debouncedSetHistory.flush();
  } catch (error) {
    toast.info(String(error instanceof Error ? error.message : error));
  }
}

interface PreviewResetInputs {
  adjustments: Adjustments;
  activeView: string;
  presets: unknown;
  query: string;
  compatibleOnly: boolean;
  selectedImage: SelectedImage | null;
  modalsOpen: [configure: boolean, addFolder: boolean, renameFolder: boolean];
}

// Rows can unmount under the pointer without a mouseleave, so any of these changes ends the preview.
export function useRapidRoomPresetPreviewReset(
  hoverPreview: HoverPreview,
  { adjustments, activeView, presets, query, compatibleOnly, selectedImage, modalsOpen }: PreviewResetInputs,
) {
  useEffect(() => {
    hoverPreview.show(null);
  }, [
    hoverPreview,
    adjustments,
    activeView,
    presets,
    query,
    compatibleOnly,
    selectedImage?.path,
    selectedImage?.isReady,
    selectedImage?.exif?.Model,
  ]);

  const [isConfigureOpen, isAddFolderOpen, isRenameFolderOpen] = modalsOpen;
  useEffect(() => {
    if (isConfigureOpen || isAddFolderOpen || isRenameFolderOpen) hoverPreview.show(null);
  }, [hoverPreview, isConfigureOpen, isAddFolderOpen, isRenameFolderOpen]);

  useEffect(() => {
    const endPreview = () => hoverPreview.show(null);
    window.addEventListener('blur', endPreview);
    return () => {
      window.removeEventListener('blur', endPreview);
      hoverPreview.show(null);
    };
  }, [hoverPreview]);
}

interface PresetXmpInputs {
  hoverPreview: HoverPreview;
  activeView: string;
  isImageReady: boolean | undefined;
  openNewPreset: () => void;
}

// Lightroom XMP export of a preset, and "new preset" requests from elsewhere that save straight to XMP.
export function useRapidRoomPresetXmp({ hoverPreview, activeView, isImageReady, openNewPreset }: PresetXmpInputs) {
  const { t } = useTranslation();

  const handleExportXmp = async (preset: Preset) => {
    try {
      const filePath = await savePresetDialog(`${preset.name}.xmp`, {
        filters: [{ name: t('editor.presets.lightroomXmp'), extensions: ['xmp'] }],
      });
      if (!filePath) return;
      const unsupported = await invoke<string[]>('export_lightroom_preset', { preset, filePath });
      if (unsupported.length) toast.info(t('editor.presets.xmpExportLimited', { keys: unsupported.join(', ') }));
      else toast.success(t('editor.presets.xmpSaved'));
    } catch (error) {
      toast.error(String(error));
    }
  };

  const presetCreationRequested = useUIStore((s) => s.presetCreationRequested);
  useEffect(() => {
    if (!presetCreationRequested || activeView !== 'editor' || !isImageReady) return;
    hoverPreview.show(null);
    openNewPreset();
    useUIStore.getState().setUI({ presetCreationRequested: false });
  }, [presetCreationRequested, activeView, isImageReady]);

  return { handleExportXmp };
}
