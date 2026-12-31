import { useState, useMemo, useCallback, useEffect, useLayoutEffect } from 'react';
import debounce from 'lodash.debounce';
import {
  BorderBasis,
  ConflictAction,
  DEFAULT_EXPORT_DPI,
  DEFAULT_FILENAME_TEMPLATE,
  DEFAULT_HDR_HEADROOM,
  DEFAULT_STRIP_PRIVATE_METADATA,
  ExportColorSpace,
  ExportPreset,
  InstagramRatio,
  LAST_USED_PRESET_ID,
  MAX_EXPORT_DPI,
  OutputSharpening,
  sanitizeFilenameTemplate,
  TiffBitDepth,
  JxlBitDepth,
} from '../types/export';
import { AppSettings } from '../types/settings';
import { useSettingsStore } from '../store/useSettingsStore';
import { useWatermarkStore } from '../store/useWatermarkStore';
import { watermarkFromPreset, watermarkPresetFields } from '../utils/watermark';

type SessionSettings = Omit<ExportPreset, 'id' | 'name'>;

let sessionSettings: SessionSettings | null = null;

export const lastUsedPreset = (settings: AppSettings | null) =>
  settings?.exportPresets?.find((preset) => preset.id === LAST_USED_PRESET_ID);

export const saveLastUsedPreset = (changes: Partial<ExportPreset>) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (!appSettings) return;
  const lastUsed = lastUsedPreset(appSettings);
  if (lastUsed && Object.entries(changes).every(([key, value]) => lastUsed[key as keyof ExportPreset] === value))
    return;
  const preset = { ...lastUsed, ...changes, id: LAST_USED_PRESET_ID, name: LAST_USED_PRESET_ID } as ExportPreset;
  void handleSettingsChange({
    ...appSettings,
    exportPresets: [...(appSettings.exportPresets ?? []).filter((p) => p.id !== LAST_USED_PRESET_ID), preset],
  });
};

const rememberSettings = debounce(saveLastUsedPreset, 500);

export function resetExportSessionSettings() {
  sessionSettings = null;
}

export function useExportSettings(settings?: AppSettings | null) {
  const [instagramRatio, setInstagramRatio] = useState<InstagramRatio | null>(null);
  const [restored] = useState(() => sessionSettings);
  const [ready, setReady] = useState(false);
  const storedSettings = useSettingsStore((state) => state.appSettings);
  const resolvedSettings = settings === undefined ? storedSettings : settings;
  const lastUsed = lastUsedPreset(resolvedSettings);
  const settingsLoaded = resolvedSettings !== null;
  const [fileFormat, setFileFormat] = useState('jpeg');
  const [jpegQuality, setJpegQuality] = useState(90);
  const [tiffBitDepth, setTiffBitDepth] = useState<TiffBitDepth>(16);
  const [jxlBitDepth, setJxlBitDepth] = useState<JxlBitDepth>(8);
  const [colorSpace, setColorSpace] = useState<ExportColorSpace>(ExportColorSpace.Srgb);
  const [hdr, setHdr] = useState(false);
  const [hdrHeadroom, setHdrHeadroom] = useState(DEFAULT_HDR_HEADROOM);
  const [dpi, setDpi] = useState(DEFAULT_EXPORT_DPI);
  const [enableResize, setEnableResize] = useState(false);
  const [resizeMode, setResizeMode] = useState('longEdge');
  const [resizeValue, setResizeValue] = useState(2048);
  const [dontEnlarge, setDontEnlarge] = useState(true);
  const [enablePad, setEnablePad] = useState(false);
  const [padRatioWidth, setPadRatioWidth] = useState(1);
  const [padRatioHeight, setPadRatioHeight] = useState(1);
  const [padColor, setPadColor] = useState('#ffffff');
  const [enableBorder, setEnableBorder] = useState(false);
  const [borderBasis, setBorderBasis] = useState<BorderBasis>(BorderBasis.LongEdge);
  const [borderHorizontalPercent, setBorderHorizontalPercent] = useState(2);
  const [borderVerticalPercent, setBorderVerticalPercent] = useState(2);
  const [borderColor, setBorderColor] = useState('#ffffff');
  const [keepMetadata, setKeepMetadata] = useState(true);
  const [preserveTimestamps, setPreserveTimestamps] = useState(false);
  const [stripGps, setStripGps] = useState(true);
  const [stripPrivateMetadata, setStripPrivateMetadata] = useState(DEFAULT_STRIP_PRIVATE_METADATA);
  const [exportMasks, setExportMasks] = useState(false);
  const [exportOriginal, setExportOriginal] = useState(false);
  const [originalCrop, setOriginalCrop] = useState(true);
  const [originalKeepExposure, setOriginalKeepExposure] = useState(false);
  const [preserveFolders, setPreserveFolders] = useState(false);
  const [filenameTemplate, setFilenameTemplate] = useState(DEFAULT_FILENAME_TEMPLATE);
  const watermark = useWatermarkStore((state) => state.watermark);
  const [destinationType, setDestinationType] = useState<string>('customFolder');
  const [subfolder, setSubfolder] = useState<string>('');
  const [outputSharpening, setOutputSharpening] = useState<OutputSharpening | null>(null);
  const [onConflict, setOnConflict] = useState<ConflictAction>(ConflictAction.CreateUnique);

  const handleApplyPreset = useCallback((preset: SessionSettings) => {
    setInstagramRatio(preset.instagramRatio ?? null);
    setFileFormat(preset.fileFormat);
    setJpegQuality(preset.jpegQuality);
    setTiffBitDepth(preset.tiffBitDepth ?? 16);
    setJxlBitDepth(preset.jxlBitDepth ?? 8);
    const savedDpi = preset.dpi;
    setDpi(
      typeof savedDpi === 'number' && Number.isInteger(savedDpi) && savedDpi > 0 && savedDpi <= MAX_EXPORT_DPI
        ? savedDpi
        : DEFAULT_EXPORT_DPI,
    );
    setColorSpace(preset.colorSpace ?? ExportColorSpace.Srgb);
    setHdr(preset.hdr ?? false);
    setHdrHeadroom(preset.hdrHeadroom ?? DEFAULT_HDR_HEADROOM);
    setEnableResize(preset.enableResize);
    setResizeMode(preset.resizeMode);
    setResizeValue(preset.resizeValue);
    setDontEnlarge(preset.dontEnlarge);
    setEnablePad(preset.enablePad ?? false);
    setPadRatioWidth(preset.padRatioWidth ?? 1);
    setPadRatioHeight(preset.padRatioHeight ?? 1);
    setPadColor(preset.padColor ?? '#ffffff');
    setEnableBorder(preset.enableBorder ?? false);
    setBorderBasis((preset.borderBasis as BorderBasis) ?? BorderBasis.LongEdge);
    setBorderHorizontalPercent(preset.borderHorizontalPercent ?? 2);
    setBorderVerticalPercent(preset.borderVerticalPercent ?? 2);
    setBorderColor(preset.borderColor ?? '#ffffff');
    setKeepMetadata(preset.keepMetadata);
    setPreserveTimestamps(preset.preserveTimestamps ?? false);
    setStripGps(preset.stripGps);
    // Older saved presets and __last_used__ settings used the off default.
    setStripPrivateMetadata(preset.stripPrivateMetadata ?? false);
    setExportMasks(preset.exportMasks ?? false);
    setExportOriginal(preset.exportOriginal ?? false);
    setOriginalCrop(preset.originalCrop ?? true);
    setOriginalKeepExposure(preset.originalKeepExposure ?? false);
    setPreserveFolders(preset.preserveFolders ?? false);
    setFilenameTemplate(sanitizeFilenameTemplate(preset.filenameTemplate));
    useWatermarkStore.getState().setWatermark(watermarkFromPreset(preset));
    setDestinationType(preset.destinationType || 'customFolder');
    setSubfolder(preset.subfolder || '');
    setOutputSharpening(preset.outputSharpening ?? null);
    setOnConflict(preset.onConflict ?? ConflictAction.CreateUnique);
  }, []);

  const currentSettingsObject = useMemo(
    () => ({
      instagramRatio,
      fileFormat,
      jpegQuality,
      tiffBitDepth,
      jxlBitDepth,
      colorSpace,
      hdr,
      hdrHeadroom,
      dpi,
      enableResize,
      resizeMode,
      resizeValue,
      dontEnlarge,
      enablePad,
      padRatioWidth,
      padRatioHeight,
      padColor,
      enableBorder,
      borderBasis,
      borderHorizontalPercent,
      borderVerticalPercent,
      borderColor,
      keepMetadata,
      preserveTimestamps,
      stripGps,
      stripPrivateMetadata,
      exportMasks,
      exportOriginal,
      originalCrop,
      originalKeepExposure,
      preserveFolders,
      filenameTemplate,
      ...watermarkPresetFields(watermark),
      destinationType,
      subfolder,
      outputSharpening,
      onConflict,
    }),
    [
      instagramRatio,
      fileFormat,
      jpegQuality,
      tiffBitDepth,
      jxlBitDepth,
      colorSpace,
      hdr,
      hdrHeadroom,
      dpi,
      enableResize,
      resizeMode,
      resizeValue,
      dontEnlarge,
      enablePad,
      padRatioWidth,
      padRatioHeight,
      padColor,
      enableBorder,
      borderBasis,
      borderHorizontalPercent,
      borderVerticalPercent,
      borderColor,
      keepMetadata,
      preserveTimestamps,
      stripGps,
      stripPrivateMetadata,
      exportMasks,
      exportOriginal,
      originalCrop,
      originalKeepExposure,
      preserveFolders,
      filenameTemplate,
      watermark,
      destinationType,
      subfolder,
      outputSharpening,
      onConflict,
    ],
  );

  useLayoutEffect(() => {
    if (ready || (!restored && !settingsLoaded)) return;
    const source = restored
      ? { ...restored, ...watermarkPresetFields(useWatermarkStore.getState().watermark) }
      : lastUsed;
    if (source) handleApplyPreset(source);
    setReady(true);
  }, [ready, restored, settingsLoaded, lastUsed, handleApplyPreset]);

  useEffect(() => {
    if (!ready) return;
    sessionSettings = currentSettingsObject;
    rememberSettings(currentSettingsObject);
  }, [ready, currentSettingsObject]);

  return {
    instagramRatio,
    setInstagramRatio,
    restored: restored !== null,
    fileFormat,
    setFileFormat,
    jpegQuality,
    setJpegQuality,
    tiffBitDepth,
    setTiffBitDepth,
    jxlBitDepth,
    setJxlBitDepth,
    colorSpace,
    setColorSpace,
    hdr,
    setHdr,
    hdrHeadroom,
    setHdrHeadroom,
    dpi,
    setDpi,
    enableResize,
    setEnableResize,
    resizeMode,
    setResizeMode,
    resizeValue,
    setResizeValue,
    dontEnlarge,
    setDontEnlarge,
    enablePad,
    setEnablePad,
    padRatioWidth,
    setPadRatioWidth,
    padRatioHeight,
    setPadRatioHeight,
    padColor,
    setPadColor,
    enableBorder,
    setEnableBorder,
    borderBasis,
    setBorderBasis,
    borderHorizontalPercent,
    setBorderHorizontalPercent,
    borderVerticalPercent,
    setBorderVerticalPercent,
    borderColor,
    setBorderColor,
    keepMetadata,
    setKeepMetadata,
    preserveTimestamps,
    setPreserveTimestamps,
    stripGps,
    setStripGps,
    stripPrivateMetadata,
    setStripPrivateMetadata,
    exportMasks,
    setExportMasks,
    exportOriginal,
    setExportOriginal,
    originalCrop,
    setOriginalCrop,
    originalKeepExposure,
    setOriginalKeepExposure,
    preserveFolders,
    setPreserveFolders,
    filenameTemplate,
    setFilenameTemplate,
    watermark,
    destinationType,
    setDestinationType,
    subfolder,
    setSubfolder,
    outputSharpening,
    setOutputSharpening,
    onConflict,
    setOnConflict,
    handleApplyPreset,
    currentSettingsObject,
  };
}
