import { useCallback, useEffect, useRef, useState } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import {
  ExportPreset,
  ExportSettings,
  FileFormats,
  InstagramFrame,
  InstagramRatio,
  LAST_USED_PRESET_ID,
  OutputSharpening,
} from '../../../types/export';
import { Invokes } from '../../../types/invokes';
import { AppSettings } from '../../../types/settings';
import { debouncedSave, waitForPendingEditorSaves } from '../../../hooks/useEditorActions';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { photoEditorImage } from '../../../store/videoIntegration';
import type { PrintProfileOptions } from '../../../utils/rapidroom/printProfile';

export interface RapidRoomExportPanelParams {
  appSettings: AppSettings | null;
  onSettingsChange: (settings: AppSettings) => void;
  handleApplyPreset: (preset: ExportPreset) => void;
  currentSettingsObject: Omit<ExportPreset, 'id' | 'name'>;
  instagramRatio: InstagramRatio | null;
  fileFormat: string;
  dpi: number;
  dpiParsed: number | null;
  outputSharpening: OutputSharpening | null;
  stripPrivateMetadata: boolean;
  isVisible: boolean;
  isPanelReallyActive: boolean;
  onClose?: () => void;
  isAndroid: boolean;
}

export interface CapturedEditorEdit {
  path: string | null;
  adjustments: ReturnType<typeof useEditorStore.getState>['adjustments'] | null;
}

export function captureClickedEditorEdit(): CapturedEditorEdit {
  const clickedEditor = useEditorStore.getState();
  const path = photoEditorImage()?.path || null;
  const adjustments =
    path && clickedEditor.selectedImage?.path === path ? structuredClone(clickedEditor.adjustments) : null;
  return { path, adjustments };
}

export async function flushAndResolveCurrentEdit(
  captured: CapturedEditorEdit,
): Promise<ReturnType<typeof useEditorStore.getState>['adjustments'] | null> {
  debouncedSave.flush();
  await waitForPendingEditorSaves();
  const latestEditor = useEditorStore.getState();
  return captured.path &&
    photoEditorImage()?.path === captured.path &&
    latestEditor.selectedImage?.path === captured.path
    ? latestEditor.adjustments
    : captured.adjustments;
}

export function useRapidRoomExportPanel({
  appSettings,
  onSettingsChange,
  handleApplyPreset,
  currentSettingsObject,
  instagramRatio,
  fileFormat,
  dpi,
  dpiParsed,
  outputSharpening,
  stripPrivateMetadata,
  isVisible,
  isPanelReallyActive,
  onClose,
  isAndroid,
}: RapidRoomExportPanelParams) {
  const { t } = useTranslation();
  const instagramExportRequest = useUIStore((state) => state.instagramExportRequest);
  const appliedInstagramRequest = useRef<number | null>(null);
  const [recipes, setRecipes] = useState<ExportPreset[] | null>(null);
  const [instagramFrames, setInstagramFrames] = useState<Record<string, InstagramFrame>>({});
  const [showInstagramFraming, setShowInstagramFraming] = useState(false);
  const [instagramFolder, setInstagramFolder] = useState('');
  // Session-only ICC conversion (#122 phase 1); applying any recipe turns it off.
  const [printProfile, setPrintProfile] = useState<PrintProfileOptions | null>(null);
  const [printProfileGeneration, setPrintProfileGeneration] = useState(0);

  const rememberRecipe = useCallback(
    (preset: ExportPreset, changes: Partial<AppSettings> = {}) => {
      setPrintProfile(null);
      setPrintProfileGeneration((generation) => generation + 1);
      useUIStore.getState().setUI({ instagramExportRequest: null });
      setShowInstagramFraming(false);
      handleApplyPreset(preset);
      if (!appSettings) return;
      const prior = appSettings.exportPresets?.find((p) => p.id === LAST_USED_PRESET_ID);
      const lastUsed: ExportPreset = {
        ...preset,
        id: LAST_USED_PRESET_ID,
        name: LAST_USED_PRESET_ID,
        lastExportPath: prior?.lastExportPath,
      };
      onSettingsChange({
        ...appSettings,
        lastSelectedExportPresetId: preset.id,
        lastInstagramExportPresetId: preset.instagramRatio ? preset.id : appSettings.lastInstagramExportPresetId,
        exportPresets: [...(appSettings.exportPresets ?? []).filter((p) => p.id !== LAST_USED_PRESET_ID), lastUsed],
        ...changes,
      });
    },
    [appSettings, handleApplyPreset, onSettingsChange],
  );

  useEffect(() => {
    invoke<ExportPreset[]>(Invokes.GetExportRecipes)
      .then(setRecipes)
      .catch((err) => {
        console.error('Failed to load export recipes:', err);
        setRecipes([]);
      });
  }, []);

  useEffect(() => {
    if (
      instagramExportRequest === null ||
      appSettings === null ||
      !isVisible ||
      (!onClose && !isPanelReallyActive) ||
      appliedInstagramRequest.current === instagramExportRequest
    )
      return;
    appliedInstagramRequest.current = instagramExportRequest;
    let cancelled = false;
    void invoke<ExportPreset[]>(Invokes.GetExportRecipes)
      .then((loadedRecipes) => {
        if (cancelled || useUIStore.getState().instagramExportRequest !== instagramExportRequest) return;
        const candidates = [...(appSettings.exportPresets ?? []), ...loadedRecipes];
        const recipe =
          candidates.find((p) => p.id === appSettings.lastInstagramExportPresetId && p.instagramRatio) ??
          loadedRecipes.find((p) => p.id === 'recipe-instagram-crop-3x4');
        if (!recipe) throw new Error('Instagram export recipe unavailable');
        // It asks for this one export, not for the presets ticked earlier.
        rememberRecipe(recipe, { tickedExportPresets: [] });
        useUIStore.getState().setUI({ instagramExportRequest: null });
      })
      .catch((error: unknown) => {
        if (cancelled || useUIStore.getState().instagramExportRequest !== instagramExportRequest) return;
        appliedInstagramRequest.current = null;
        console.error('Failed to open Instagram export:', error);
        toast.error(String(error));
      });
    return () => {
      cancelled = true;
      appliedInstagramRequest.current = null;
    };
  }, [instagramExportRequest, appSettings, isVisible, isPanelReallyActive, onClose, rememberRecipe]);

  useEffect(() => {
    setInstagramFrames({});
    setShowInstagramFraming(false);
  }, [instagramRatio]);

  useEffect(() => {
    if (!instagramRatio || !isVisible) return;
    let cancelled = false;
    void invoke<string>('instagram_export_folder', {
      folder: appSettings?.instagramExportFolder ?? null,
      create: false,
    })
      .then((folder) => {
        if (!cancelled) setInstagramFolder(folder);
      })
      .catch(() => {
        if (!cancelled) setInstagramFolder('');
      });
    return () => {
      cancelled = true;
    };
  }, [instagramRatio, isVisible, appSettings?.instagramExportFolder]);

  const chooseInstagramFolder = async () => {
    try {
      const folder = await open({
        directory: true,
        title: t('export.instagram.chooseFolder'),
        defaultPath: instagramFolder || undefined,
      });
      if (typeof folder === 'string' && appSettings)
        onSettingsChange({ ...appSettings, instagramExportFolder: folder });
    } catch (error) {
      toast.error(String(error));
    }
  };

  const resetInstagramFolder = () => {
    if (appSettings) onSettingsChange({ ...appSettings, instagramExportFolder: null });
  };

  const resolveInstagramExportFolder = async (): Promise<string> => {
    const folder = await invoke<string>('instagram_export_folder', {
      folder: appSettings?.instagramExportFolder ?? null,
      create: true,
    });
    setInstagramFolder(folder);
    return folder;
  };

  const onInstagramFrame = useCallback((path: string, frame: InstagramFrame) => {
    setInstagramFrames((frames) => ({ ...frames, [path]: frame }));
  }, []);

  const disableInstagram = () => rememberRecipe({ ...currentSettingsObject, id: '', name: '', instagramRatio: null });

  const supportsDpi = [FileFormats.Jpeg, FileFormats.Png, FileFormats.Tiff].includes(fileFormat as FileFormats);
  const isDpiValid = !supportsDpi || dpiParsed !== null;
  const isInstagramFolder = !!instagramRatio && !isAndroid;

  const exportSettingsExtras = (destination: string, subfolder: string): Partial<ExportSettings> => ({
    instagram: instagramRatio ? { ratio: instagramRatio, framesByPath: instagramFrames } : null,
    dpi: supportsDpi ? dpi : undefined,
    destinationType: isInstagramFolder ? 'customFolder' : destination,
    subfolder: isInstagramFolder ? '' : subfolder,
    outputSharpening,
    printProfile,
    stripPrivateMetadata,
  });

  const builtIns = (recipes ?? []).map((preset) => ({ label: preset.name, value: preset.id }));
  const builtIn = appSettings?.lastSelectedExportPresetId ?? '';
  const onApplyBuiltIn = (id: string) => {
    const recipe = recipes?.find((preset) => preset.id === id);
    if (recipe) rememberRecipe(recipe);
  };

  const tickedIds = isAndroid ? [] : (appSettings?.tickedExportPresets ?? []);
  const tickablePresets = [...(recipes ?? []), ...(appSettings?.exportPresets ?? [])].filter(
    ({ id }) => id !== LAST_USED_PRESET_ID,
  );
  // In the order of the list. A preset that was deleted takes its tick with it.
  const tickedPresets = tickablePresets.filter(({ id }) => tickedIds.includes(id));
  const setTickedIds = (ids: string[]) => appSettings && onSettingsChange({ ...appSettings, tickedExportPresets: ids });
  const untick = (ids: string[]) =>
    setTickedIds(tickedPresets.map((preset) => preset.id).filter((id) => !ids.includes(id)));
  const toggleTick = (id: string) =>
    tickedIds.includes(id) ? untick([id]) : setTickedIds([...tickedPresets.map((preset) => preset.id), id]);
  const framesOf = (preset: ExportPreset) => (preset.instagramRatio === instagramRatio ? instagramFrames : {});

  return {
    tickedPresets,
    // The built-in ones come a moment later than the settings.
    isWaitingForTicks: recipes === null && tickedIds.length > 0,
    untick,
    framesOf,
    instagramExportRequest,
    instagramRatio,
    instagramFrames,
    resolveInstagramExportFolder,
    isDpiValid,
    isInstagramFolder,
    exportSettingsExtras,
    printProfile,
    presetListProps: {
      onApplyPreset: rememberRecipe,
      builtIns,
      builtIn,
      onApplyBuiltIn,
      syncSelection: true,
      ticks: isAndroid
        ? undefined
        : { ids: tickedIds, names: tickedPresets.map((preset) => preset.name), onToggle: toggleTick },
    },
    optionsProps: {
      instagramExportRequest,
      instagramRatio,
      instagramFolder,
      hasCustomInstagramFolder: !!appSettings?.instagramExportFolder,
      showInstagramFraming,
      setShowInstagramFraming,
      chooseInstagramFolder,
      resetInstagramFolder,
      onInstagramFrame,
      disableInstagram,
      isAndroid,
      isFramingActive: isVisible && isPanelReallyActive,
      printProfile,
      setPrintProfile,
      printProfileGeneration,
    },
  };
}
