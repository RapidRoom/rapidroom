import { useState, useEffect, useRef, useMemo } from 'react';
import { save, open } from '@tauri-apps/plugin-dialog';
import { invoke } from '@tauri-apps/api/core';
import { FileInput, ChevronDown, ChevronLeft, ChevronRight, Film, Settings } from 'lucide-react';
import { motion, AnimatePresence } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import debounce from 'lodash.debounce';
import Switch from '../../ui/Switch';
import ExportButton from '../../ui/ExportButton';
import Dropdown from '../../ui/Dropdown';
import Slider from '../../ui/Slider';
import PanelSection from '../../ui/PanelSection';
import ColorField, { useParsedTextField } from '../../ui/ColorField';
import ValidatedNumberInput from '../../ui/ValidatedNumberInput';
import {
  BorderBasis,
  ConflictAction,
  ExportPreset,
  ExportSettings,
  FileFormat,
  FILE_FORMATS,
  FILENAME_VARIABLES,
  Status,
  ExportState,
  FileFormats,
  MAX_EXPORT_DPI,
  TiffBitDepth,
  JxlBitDepth,
  COLOR_SPACE_FILE_FORMATS,
  DEFAULT_HDR_HEADROOM,
  HDR_FILE_FORMATS,
  EXPORT_COLOR_SPACES,
  ExportColorSpace,
  LAST_USED_PRESET_ID,
} from '../../../types/export';
import { Invokes } from '../../../types/invokes';
import { SelectedImage } from '../../../types/editor';
import { AppSettings } from '../../../types/settings';
import { Panel } from '../../../types/ui';
import ExportPresetsList from './ExportPresetsList';
import RapidRoomExportOptions, {
  RapidRoomExportPrivacy,
  RapidRoomOutputSharpening,
} from '../../rapidroom/export/RapidRoomExportOptions';
import {
  captureClickedEditorEdit,
  flushAndResolveCurrentEdit,
  useRapidRoomExportPanel,
} from '../../rapidroom/export/useRapidRoomExportPanel';
import TickedExportPresets from '../../rapidroom/export/TickedExportPresets';
import VideoExportSection from './VideoExportSection';
import WatermarkSection from './WatermarkSection';
import { lastUsedPreset, saveLastUsedPreset, useExportSettings } from '../../../hooks/useExportSettings';
import { useOsPlatform } from '../../../hooks/useOsPlatform';
import { useDisplayStatus } from '../../../hooks/useDisplayStatus';
import Text from '../../ui/Text';
import PanelHeader from '../../ui/PanelHeader';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { isVideoPath, photoEditorImage, useVideoKind } from '../../../store/videoIntegration';
import {
  VideoExportTarget,
  changeVideoOutput,
  isVideoExportBusy,
  useVideoExportStore,
  videoOutputOf,
} from '../../../store/videoExport';
import ImmichExportOptions, { useImmichExportAvailable, useImmichExportChoice } from '../../immich/ImmichExportOptions';
import { prepareImmichExport } from '../../../utils/immichApi';
import { errorReason } from '../../../utils/errors';
import { formatBytes } from '../../../utils/formatBytes';
import { guardOfflineCommand } from '../../../utils/offlinePolicy';
import { confirmExportGpuLimit, confirmVersionsGpuLimit } from '../../../utils/rapidroom/exportGpuLimit';
import { prepareVersions } from '../../../utils/rapidroom/exportVersions';
import { cancelExport, waitForExportSave } from '../../../utils/rapidroom/exportCancellation';
import { watermarkExportSettings } from '../../../utils/watermark';
import { filtersByValues, guardPendingValues } from '../../../utils/rapidroom/pendingValues';
import { inShownOrder } from '../../../utils/rapidroom/shownOrder';
import { useLibraryStore } from '../../../store/useLibraryStore';

interface ExportPanelProps {
  exportState: ExportState;
  multiSelectedPaths: Array<string>;
  selectedImage: SelectedImage | null;
  setExportState(state: Partial<ExportState> | ((current: ExportState) => Partial<ExportState>)): void;
  appSettings: AppSettings | null;
  onSettingsChange: (settings: AppSettings) => void;
  rootPaths: string[];
  isVisible?: boolean;
  onClose?: () => void;
}

interface OutputFields {
  destination: string;
  subfolder: string;
  filenameTemplate: string;
  setDestination(value: string): void;
  setSubfolder(value: string): void;
  setFilenameTemplate(value: string): void;
}

const MAX_PAD_RATIO = 1000;

const FILE_FORMAT_OPTIONS = FILE_FORMATS.map((format: FileFormat) => ({ label: format.name, value: format.id }));

function parseRatio(value: string): number | null {
  const parsed = Number(value.trim().replace(',', '.'));
  return Number.isFinite(parsed) && parsed > 0 && parsed <= MAX_PAD_RATIO ? parsed : null;
}

const MAX_BORDER_PERCENT = 100;

function parsePercent(value: string): number | null {
  const parsed = Number(value.trim().replace(',', '.'));
  return Number.isFinite(parsed) && parsed >= 0 && parsed <= MAX_BORDER_PERCENT ? parsed : null;
}

const MAX_RESIZE_VALUE = 65535;

const wholeNumberParser =
  (max: number) =>
  (value: string): number | null => {
    const parsed = Number(value.trim());
    return Number.isInteger(parsed) && parsed > 0 && parsed <= max ? parsed : null;
  };

const parseDpi = wholeNumberParser(MAX_EXPORT_DPI);
const parseResizeValue = wholeNumberParser(MAX_RESIZE_VALUE);

export default function ExportPanel({
  exportState,
  multiSelectedPaths,
  selectedImage,
  setExportState,
  appSettings,
  onSettingsChange,
  rootPaths,
  isVisible = true,
  onClose,
}: ExportPanelProps) {
  const { t, i18n } = useTranslation();

  const resizeModeOptions = useMemo(
    () => [
      { label: t('export.resize.modes.longEdge'), value: 'longEdge' },
      { label: t('export.resize.modes.shortEdge'), value: 'shortEdge' },
      { label: t('export.resize.modes.width'), value: 'width' },
      { label: t('export.resize.modes.height'), value: 'height' },
    ],
    [t],
  );

  const borderBasisOptions = useMemo(
    () => [
      { label: t('export.border.bases.longEdge'), value: BorderBasis.LongEdge },
      { label: t('export.border.bases.shortEdge'), value: BorderBasis.ShortEdge },
      { label: t('export.border.bases.eachEdge'), value: BorderBasis.EachEdge },
    ],
    [t],
  );

  const tiffBitDepthOptions = useMemo(
    () => [
      { label: t('export.file.tiffBitDepth8'), value: '8' },
      { label: t('export.file.tiffBitDepth16'), value: '16' },
    ],
    [t],
  );

  const onConflictOptions = useMemo(
    () => [
      { label: t('export.conflict.createUnique'), value: ConflictAction.CreateUnique },
      { label: t('export.conflict.overwrite'), value: ConflictAction.Overwrite },
      { label: t('export.conflict.overwriteIfChanged'), value: ConflictAction.OverwriteIfChanged },
      { label: t('export.conflict.skip'), value: ConflictAction.Skip },
    ],
    [t],
  );

  const {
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
    filenameTemplate,
    setFilenameTemplate,
    watermark,
    preserveFolders,
    setPreserveFolders,
    handleApplyPreset,
    currentSettingsObject,
    destinationType,
    setDestinationType,
    subfolder,
    setSubfolder,
    outputSharpening,
    setOutputSharpening,
    instagramRatio,
    onConflict,
    setOnConflict,
  } = useExportSettings(appSettings);

  const adjustmentsRef = useRef(useEditorStore.getState().adjustments);

  const [isAdvancedExpanded, setIsAdvancedExpanded] = useState(false);
  const exportPresets = appSettings?.exportPresets ?? [];
  const lastExportPath = lastUsedPreset(appSettings)?.lastExportPath ?? null;
  const rememberExport = (folder: string | null) =>
    saveLastUsedPreset(
      !instagramRatio && folder ? { ...currentSettingsObject, lastExportPath: folder } : currentSettingsObject,
    );

  const padRatioWidthField = useParsedTextField(padRatioWidth, setPadRatioWidth, parseRatio);
  const padRatioHeightField = useParsedTextField(padRatioHeight, setPadRatioHeight, parseRatio);

  const padRatioWidthValue = padRatioWidthField.parsed;
  const padRatioHeightValue = padRatioHeightField.parsed;
  const isPadValid = !enablePad || (padRatioWidthValue !== null && padRatioHeightValue !== null);
  const padSettings =
    enablePad && padRatioWidthValue !== null && padRatioHeightValue !== null
      ? { ratioWidth: padRatioWidthValue, ratioHeight: padRatioHeightValue, color: padColor }
      : null;

  const dpiField = useParsedTextField(dpi, setDpi, parseDpi);
  const resizeValueField = useParsedTextField(resizeValue, setResizeValue, parseResizeValue);
  const isResizeValid = !enableResize || resizeValueField.parsed !== null;

  const borderHorizontalField = useParsedTextField(borderHorizontalPercent, setBorderHorizontalPercent, parsePercent);
  const borderVerticalField = useParsedTextField(borderVerticalPercent, setBorderVerticalPercent, parsePercent);

  const borderHorizontalValue = borderHorizontalField.parsed;
  const borderVerticalValue = borderVerticalField.parsed;
  const isBorderValid = !enableBorder || (borderHorizontalValue !== null && borderVerticalValue !== null);
  const borderSettings =
    enableBorder && borderHorizontalValue !== null && borderVerticalValue !== null
      ? {
          basis: borderBasis,
          horizontalPercent: borderHorizontalValue,
          verticalPercent: borderVerticalValue,
          color: borderColor,
        }
      : null;

  const [estimatedSize, setEstimatedSize] = useState<number | null>(null);
  const [isEstimating, setIsEstimating] = useState<boolean>(false);
  const estimateRequestIdRef = useRef(0);
  const filenameInputRef = useRef<HTMLInputElement>(null);
  const osPlatform = useOsPlatform();
  const displayStatus = useDisplayStatus();
  const hdrPreviewHint = !displayStatus
    ? null
    : !displayStatus.hdrActive
      ? t('export.file.hdrNoPreview')
      : !appSettings?.hdrDisplay
        ? t('export.file.hdrPreviewOff')
        : null;
  const isAndroid = osPlatform === 'android';
  const canExportToImmich = useImmichExportAvailable() && !isAndroid;
  const usableDestination = (type: string) => (type === 'immich' && !canExportToImmich ? 'customFolder' : type);
  const destination = usableDestination(destinationType);
  const videoOutput = useVideoExportStore(useShallow(videoOutputOf));
  const videoLastExportPath = useVideoExportStore((state) => state.lastExportPath);
  const immichExport = useImmichExportChoice();
  const activePanels = useUIStore((state) => state.activePanels);
  const isPanelReallyActive = Object.values(activePanels).includes(Panel.Export);

  const { status, progress, errorMessage, exportedCount, skippedCount, versions } = exportState;
  const isExporting = [Status.Exporting, Status.Cancelling].includes(status);
  const isLibraryContext = !!onClose;

  const rapidRoom = useRapidRoomExportPanel({
    appSettings,
    onSettingsChange,
    handleApplyPreset,
    currentSettingsObject,
    instagramRatio,
    fileFormat,
    dpi,
    dpiParsed: dpiField.parsed,
    outputSharpening,
    stripPrivateMetadata,
    isVisible,
    isPanelReallyActive,
    onClose,
    isAndroid,
  });

  const areFieldsValid = rapidRoom.isDpiValid && isResizeValid && isPadValid && isBorderValid;
  const { tickedPresets } = rapidRoom;
  const hasTicks = tickedPresets.length > 0 || rapidRoom.isWaitingForTicks;
  // The settings below belong to the ticked presets then.
  const isLocked = hasTicks || !!instagramRatio;
  const lockedClassName = (isOff: boolean) => (isOff ? 'opacity-50 pointer-events-none' : '');

  const selectionPaths = useMemo(() => {
    return isLibraryContext
      ? multiSelectedPaths
      : multiSelectedPaths.length > 0
        ? multiSelectedPaths
        : selectedImage
          ? [selectedImage.path]
          : [];
  }, [isLibraryContext, multiSelectedPaths, selectedImage?.path]);

  const isEditorView = useUIStore((state) => state.activeView === 'editor');
  const isVideoProject = useVideoKind() === 'project' && isEditorView;
  const isVideoExporting = useVideoExportStore((state) => isVideoExportBusy(state.status));
  const [videoChoice, setVideoChoice] = useState<Array<string> | null>(null);
  const videoPaths = useMemo(() => selectionPaths.filter(isVideoPath), [selectionPaths]);

  const videoTarget = useMemo<VideoExportTarget | null>(() => {
    if (isVideoProject) return { kind: 'project' };
    const onlyVideos = videoPaths.length === selectionPaths.length;
    return videoPaths.length > 0 && (onlyVideos || videoChoice === selectionPaths)
      ? { kind: 'videos', paths: videoPaths }
      : null;
  }, [isVideoProject, videoPaths, selectionPaths, videoChoice]);

  const pathsToExport = useMemo(
    () => (videoTarget ? [] : selectionPaths.filter((path) => !videoPaths.includes(path))),
    [videoTarget, selectionPaths, videoPaths],
  );

  const numImages = pathsToExport.length;

  const debouncedEstimateSize = useMemo(
    () =>
      debounce(async (requestId, paths, currentAdj, currentPath, exportSettings, format) => {
        if (paths.length === 0 || !isVisible) {
          setEstimatedSize(null);
          setIsEstimating(false);
          return;
        }
        setIsEstimating(true);
        try {
          const size: number | null = await invoke(Invokes.EstimateExportSizes, {
            paths,
            exportSettings,
            outputFormat: format,
            currentEditPath: currentPath || null,
            currentEditAdjustments: currentAdj || null,
          });
          if (requestId !== estimateRequestIdRef.current || size === null) return;
          setEstimatedSize(size);
          setIsEstimating(false);
        } catch {
          if (requestId !== estimateRequestIdRef.current) return;
          setEstimatedSize(null);
          setIsEstimating(false);
        }
      }, 500),
    [isVisible],
  );

  useEffect(() => {
    if (!isPanelReallyActive || hasTicks || instagramRatio || rapidRoom.instagramExportRequest !== null) {
      debouncedEstimateSize.cancel();
      setIsEstimating(false);
      setEstimatedSize(null);
      return;
    }

    const exportSettings: ExportSettings = {
      filenameTemplate,
      jpegQuality,
      tiffBitDepth,
      jxlBitDepth,
      colorSpace,
      hdr,
      hdrHeadroom,
      keepMetadata,
      preserveTimestamps,
      preserveFolders,
      destinationType: destination,
      subfolder,
      resize: enableResize ? { mode: resizeMode, value: resizeValue, dontEnlarge } : null,
      border: borderSettings,
      pad: padSettings,
      stripGps,
      exportMasks: exportMasks,
      watermark: watermarkExportSettings(watermark),
      ...rapidRoom.exportSettingsExtras(destination, subfolder),
    };
    const format = FILE_FORMATS.find((f: FileFormat) => f.id === fileFormat)?.extensions[0] || 'jpeg';
    const runEstimate = () =>
      debouncedEstimateSize(
        ++estimateRequestIdRef.current,
        pathsToExport,
        adjustmentsRef.current,
        photoEditorImage()?.path,
        exportSettings,
        format,
      );

    runEstimate();

    let { adjustments: prevAdjustments, originalSize: prevOriginalSize } = useEditorStore.getState();
    const unsubscribe = useEditorStore.subscribe((state) => {
      if (state.adjustments === prevAdjustments && state.originalSize === prevOriginalSize) return;
      prevAdjustments = state.adjustments;
      prevOriginalSize = state.originalSize;
      adjustmentsRef.current = state.adjustments;
      runEstimate();
    });

    return () => {
      unsubscribe();
      debouncedEstimateSize.cancel();
    };
  }, [
    isPanelReallyActive,
    hasTicks,
    rapidRoom.instagramExportRequest,
    instagramRatio,
    rapidRoom.instagramFrames,
    rapidRoom.printProfile,
    pathsToExport,
    selectedImage?.path,
    fileFormat,
    jpegQuality,
    tiffBitDepth,
    jxlBitDepth,
    dpi,
    colorSpace,
    hdr,
    hdrHeadroom,
    enableResize,
    resizeMode,
    resizeValue,
    dontEnlarge,
    enablePad,
    padRatioWidthField.text,
    padRatioHeightField.text,
    padColor,
    enableBorder,
    borderBasis,
    borderHorizontalField.text,
    borderVerticalField.text,
    borderColor,
    keepMetadata,
    preserveTimestamps,
    stripGps,
    stripPrivateMetadata,
    filenameTemplate,
    watermark,
    debouncedEstimateSize,
    exportMasks,
    preserveFolders,
    outputSharpening,
    isLibraryContext,
  ]);

  const handleVariableClick = (variable: string, setFilenameTemplate: (value: string) => void) => {
    if (!filenameInputRef.current) return;
    const input: HTMLInputElement = filenameInputRef.current;
    const start = Number(input.selectionStart);
    const end = Number(input.selectionEnd);
    const currentValue = input.value;
    const newValue = currentValue.substring(0, start) + variable + currentValue.substring(end);
    setFilenameTemplate(newValue);
    setTimeout(() => {
      input.focus();
      input.setSelectionRange(start + variable.length, start + variable.length);
    }, 0);
  };

  const submittingExport = useRef(false);
  const renderOutputSections = (
    output: OutputFields,
    disabled: boolean,
    source: 'photos' | VideoExportTarget['kind'],
  ) => (
    <>
      {(source !== 'project' || canExportToImmich) && !(source === 'photos' && instagramRatio && !isAndroid) && (
        <PanelSection title={t('export.sections.destination')}>
          <div className="space-y-3">
            <Dropdown
              options={[
                { label: t('export.destination.customFolder'), value: 'customFolder' },
                ...(source !== 'project'
                  ? [{ label: t('export.destination.originalFolder'), value: 'originalFolder' }]
                  : []),
                ...(canExportToImmich ? [{ label: t('immich.export.destination'), value: 'immich' }] : []),
              ]}
              value={output.destination || 'customFolder'}
              onChange={(val) => output.setDestination(val as string)}
              disabled={disabled}
              className="w-full"
            />

            {output.destination === 'immich' && (
              <ImmichExportOptions disabled={disabled} showOriginal={source === 'photos'} />
            )}

            {output.destination === 'originalFolder' && (
              <div className="flex items-center gap-3 pl-2 border-l-2 border-surface">
                <Text variant={TextVariants.label} className="whitespace-nowrap min-w-[70px]">
                  {t('export.destination.subfolder')}
                </Text>
                <input
                  className="w-full bg-surface border border-transparent rounded-md px-3 py-2 text-sm text-text-primary focus:outline-hidden truncate"
                  disabled={disabled}
                  onChange={(e) => output.setSubfolder(e.target.value)}
                  type="text"
                  value={output.subfolder}
                  placeholder={t('export.destination.subfolderPlaceholder')}
                />
              </div>
            )}
          </div>
        </PanelSection>
      )}

      {source !== 'project' && (
        <PanelSection title={t('export.sections.fileNaming')}>
          <input
            className="w-full bg-surface border border-surface rounded-md p-2 text-sm text-text-primary focus:ring-accent focus:border-accent"
            disabled={disabled}
            onChange={(e) => output.setFilenameTemplate(e.target.value)}
            ref={filenameInputRef}
            type="text"
            value={output.filenameTemplate}
          />
          <div className="flex flex-wrap gap-2 mt-2">
            {FILENAME_VARIABLES.map((variable: string) => (
              <button
                className="px-2 py-1 bg-surface text-text-secondary text-xs rounded-md hover:bg-card-active transition-colors disabled:opacity-50 break-all"
                disabled={disabled}
                key={variable}
                onClick={() => handleVariableClick(variable, output.setFilenameTemplate)}
              >
                {variable}
              </button>
            ))}
          </div>
        </PanelSection>
      )}
    </>
  );
  const exportTicked = async () => {
    const paths = inShownOrder(pathsToExport);
    const clickedEdit = captureClickedEditorEdit();
    const prepared = await prepareVersions(tickedPresets, canExportToImmich, rapidRoom.framesOf, {
      confirm: (versions) =>
        confirmVersionsGpuLimit(versions, {
          paths,
          currentEditPath: clickedEdit.path,
          currentEditAdjustments: clickedEdit.adjustments,
          t,
          locale: i18n?.language,
        }),
      askFolder: () =>
        open({
          title: t('export.dialog.selectFolderTitle', { count: numImages }),
          directory: true,
          defaultPath: lastExportPath ?? undefined,
        }) as Promise<string | null>,
      immichFolder: () => prepareImmichExport(immichExport.album, immichExport.withOriginal),
      instagramFolder: rapidRoom.resolveInstagramExportFolder,
    });
    if (!prepared) return;
    const { versions, askedFolder } = prepared;

    if (askedFolder) saveLastUsedPreset({ ...currentSettingsObject, lastExportPath: askedFolder });
    setExportState({
      destination: askedFolder,
      isOriginalFolder: versions.some(({ exportSettings }) => exportSettings.destinationType === 'originalFolder'),
      errorMessage: '',
      progress: { current: 0, total: numImages * versions.length, photos: 0 },
      status: Status.Exporting,
      exportedCount: undefined,
      skippedCount: undefined,
      versions: versions.length,
    });
    const currentEditAdjustments = await waitForExportSave(flushAndResolveCurrentEdit(clickedEdit));
    if (currentEditAdjustments === undefined) return setExportState({ status: Status.Cancelled });
    await invoke(Invokes.ExportImageVersions, {
      paths,
      versions,
      baseOriginFolders: rootPaths,
      currentEditPath: clickedEdit.path,
      currentEditAdjustments,
    });
  };

  const handleExport = async () => {
    if (!guardOfflineCommand(Invokes.ExportImages)) return;
    const { filterCriteria, searchCriteria } = useLibraryStore.getState();
    if (isLibraryContext && filtersByValues(filterCriteria, searchCriteria.tags) && !guardPendingValues()) return;
    if (
      numImages === 0 ||
      submittingExport.current ||
      isExporting ||
      rapidRoom.instagramExportRequest !== null ||
      rapidRoom.isWaitingForTicks ||
      (!hasTicks && !areFieldsValid)
    )
      return;

    if (hasTicks) {
      submittingExport.current = true;
      try {
        await exportTicked();
      } catch (error) {
        setExportState({
          errorMessage: typeof error === 'string' ? error : t('export.status.failed'),
          progress,
          status: Status.Error,
        });
      } finally {
        submittingExport.current = false;
      }
      return;
    }

    const exportSettings: ExportSettings = {
      filenameTemplate,
      jpegQuality,
      tiffBitDepth,
      jxlBitDepth,
      colorSpace,
      hdr,
      hdrHeadroom,
      keepMetadata,
      preserveTimestamps,
      preserveFolders,
      destinationType: destination,
      subfolder,
      onConflict: isAndroid ? ConflictAction.CreateUnique : onConflict,
      resize: enableResize ? { mode: resizeMode, value: resizeValue, dontEnlarge } : null,
      border: borderSettings,
      pad: padSettings,
      stripGps,
      exportMasks: exportMasks,
      exportOriginal: exportOriginal ? { crop: originalCrop, keepExposure: originalKeepExposure } : null,
      watermark: watermarkExportSettings(watermark),
      ...rapidRoom.exportSettingsExtras(destination, subfolder),
    };

    const paths = inShownOrder(pathsToExport);
    submittingExport.current = true;
    const clickedEdit = captureClickedEditorEdit();

    try {
      const selectedFormat: FileFormat = FILE_FORMATS.find((format) => format.id === fileFormat) ?? FILE_FORMATS[0];

      if (
        !(await confirmExportGpuLimit({
          paths,
          exportSettings,
          outputFormat: selectedFormat.extensions[0],
          currentEditPath: clickedEdit.path,
          currentEditAdjustments: clickedEdit.adjustments,
          t,
          locale: i18n?.language,
        }))
      )
        return;

      let outputFolderOrFile = '';
      const isOriginalFolder = !rapidRoom.isInstagramFolder && destination === 'originalFolder';
      const isImmich = !rapidRoom.isInstagramFolder && destination === 'immich';
      const shouldChooseOutputFile =
        !rapidRoom.isInstagramFolder && numImages === 1 && !preserveFolders && !isOriginalFolder && !isImmich;

      if (rapidRoom.isInstagramFolder) {
        outputFolderOrFile = await rapidRoom.resolveInstagramExportFolder();
      } else if (isImmich) {
        exportSettings.preserveFolders = false;
        exportSettings.exportOriginal = null;
        exportSettings.exportMasks = false;
        exportSettings.onConflict = ConflictAction.CreateUnique;
        outputFolderOrFile = await prepareImmichExport(immichExport.album, immichExport.withOriginal);
      } else if (isOriginalFolder) {
        outputFolderOrFile = 'originalFolderDummy';
      } else if (shouldChooseOutputFile) {
        if (!isAndroid) exportSettings.onConflict = ConflictAction.Overwrite;
        const suggestedName = await invoke<string>(Invokes.ResolveExportFileStem, {
          path: paths[0],
          filenameTemplate,
        });
        const outputFileName = `${suggestedName}.${selectedFormat.extensions[0]}`;

        outputFolderOrFile = isAndroid
          ? outputFileName
          : ((await save({
              title: t('export.dialog.saveEditedImageTitle'),
              defaultPath: lastExportPath ? `${lastExportPath}/${outputFileName}` : outputFileName,
              filters: [
                { name: selectedFormat.name, extensions: selectedFormat.extensions },
                ...FILE_FORMATS.filter((f: FileFormat) => !instagramRatio && f.id !== fileFormat).map(
                  (f: FileFormat) => ({
                    name: f.name,
                    extensions: f.extensions,
                  }),
                ),
              ],
            })) as string);
      } else {
        outputFolderOrFile = isAndroid
          ? ''
          : ((await open({
              title: t('export.dialog.selectFolderTitle', { count: numImages }),
              directory: true,
              defaultPath: lastExportPath ?? undefined,
            })) as string);
      }

      if (isAndroid || outputFolderOrFile) {
        if (!isAndroid) {
          rememberExport(
            isOriginalFolder || isImmich
              ? null
              : shouldChooseOutputFile
                ? outputFolderOrFile.substring(
                    0,
                    Math.max(outputFolderOrFile.lastIndexOf('/'), outputFolderOrFile.lastIndexOf('\\')),
                  )
                : outputFolderOrFile,
          );
        }

        setExportState({
          destination: isOriginalFolder || isImmich || isAndroid ? null : outputFolderOrFile,
          isOriginalFolder,
          errorMessage: '',
          progress: { current: 0, total: numImages },
          status: Status.Exporting,
          exportedCount: undefined,
          skippedCount: undefined,
          versions: undefined,
        });
        const currentEditAdjustments = await waitForExportSave(flushAndResolveCurrentEdit(clickedEdit));
        if (currentEditAdjustments === undefined) return setExportState({ status: Status.Cancelled });
        await invoke(Invokes.ExportImages, {
          paths,
          outputFolderOrFile: outputFolderOrFile,
          isExplicitFilePath: shouldChooseOutputFile,
          baseOriginFolders: rootPaths,
          exportSettings,
          outputFormat: selectedFormat.extensions[0],
          currentEditPath: clickedEdit.path,
          currentEditAdjustments,
        });
      }
    } catch (error) {
      const message = typeof error === 'string' ? error : t('export.status.failed');
      setExportState({
        errorMessage: message.includes('immich:') ? errorReason(message) : message,
        progress,
        status: Status.Error,
      });
    } finally {
      submittingExport.current = false;
    }
  };

  const handleCancel = async () => {
    setExportState((current: ExportState) =>
      current.status === Status.Exporting ? { status: Status.Cancelling } : {},
    );
    try {
      await cancelExport();
    } catch (error) {
      console.error('Failed to cancel:', error);
      setExportState((current: ExportState) =>
        current.status === Status.Cancelling ? { status: Status.Exporting } : {},
      );
    }
  };

  const canExport =
    rapidRoom.instagramExportRequest === null &&
    numImages > 0 &&
    !rapidRoom.isWaitingForTicks &&
    (hasTicks || areFieldsValid);
  const isLut = !hasTicks && fileFormat === FileFormats.Cube;
  const withVersions = (label: string) =>
    tickedPresets.length > 1
      ? `${label}, ${t(numImages > 1 ? 'export.versions.each' : 'export.versions.count', { versions: tickedPresets.length })}`
      : label;
  const itemLabel = isLut ? t('export.labels.lut') : t('export.labels.image');
  const itemLabelPlural = isLut ? t('export.labels.lut_plural') : t('export.labels.image_plural');
  const panelClassName = onClose ? 'h-full bg-bg-secondary rounded-lg flex flex-col' : 'flex flex-col h-full';
  const panelHeader = <PanelHeader title={t('export.title')} />;

  if (videoTarget) {
    const videoType = usableDestination(videoOutput.destinationType);
    const videoDestination =
      videoType === 'immich' || (videoType === 'originalFolder' && videoTarget.kind === 'videos')
        ? videoType
        : 'customFolder';
    return (
      <div className={panelClassName}>
        {panelHeader}
        <VideoExportSection
          target={videoTarget}
          output={{
            destination: videoDestination,
            subfolder: videoOutput.subfolder,
            filenameTemplate: videoOutput.filenameTemplate,
            lastExportPath: videoLastExportPath,
            immichAlbum: immichExport.album,
          }}
          notice={
            videoTarget.kind === 'videos' &&
            videoPaths.length < selectionPaths.length && (
              <button
                className="flex items-center gap-1 text-sm text-text-secondary hover:text-text-primary transition-colors disabled:opacity-50"
                disabled={isVideoExporting}
                onClick={() => setVideoChoice(null)}
              >
                <ChevronLeft size={16} />
                {t('video.export.backToPhotos')}
              </button>
            )
          }
        >
          {renderOutputSections(
            {
              ...videoOutput,
              destination: videoDestination,
              setDestination: (destinationType) => changeVideoOutput({ destinationType }),
              setSubfolder: (subfolder) => changeVideoOutput({ subfolder }),
              setFilenameTemplate: (filenameTemplate) => changeVideoOutput({ filenameTemplate }),
            },
            isVideoExporting,
            videoTarget.kind,
          )}
        </VideoExportSection>
      </div>
    );
  }

  return (
    <div className={panelClassName}>
      {panelHeader}
      <div className="grow overflow-y-auto p-3 space-y-8">
        {numImages > 0 ? (
          <>
            {videoPaths.length > 0 && (
              <div className="flex items-center gap-3 p-3 rounded-md bg-surface">
                <Film size={16} className="shrink-0 text-text-secondary" />
                <Text variant={TextVariants.small} className="flex-1 min-w-0">
                  {t('video.export.mixedNote', { count: videoPaths.length })}
                </Text>
                <button
                  className="shrink-0 px-2 py-1 rounded-md text-xs font-medium bg-bg-secondary text-text-primary hover:bg-card-active transition-colors"
                  onClick={() => setVideoChoice(selectionPaths)}
                >
                  {t('video.export.exportVideos')}
                </button>
              </div>
            )}
            <div className={isExporting ? 'opacity-50 pointer-events-none' : ''}>
              <Text variant={TextVariants.heading} className="mb-2">
                {t('ui.exportPresets.heading')}
              </Text>
              <ExportPresetsList<ExportPreset>
                presets={exportPresets.filter((preset) => preset.id !== LAST_USED_PRESET_ID)}
                currentSettings={currentSettingsObject}
                onPresetsChange={(presets) =>
                  appSettings &&
                  onSettingsChange({
                    ...appSettings,
                    exportPresets: [...presets, ...exportPresets.filter((preset) => preset.id === LAST_USED_PRESET_ID)],
                  })
                }
                {...rapidRoom.presetListProps}
              />
              {tickedPresets.length > 0 && (
                <TickedExportPresets
                  canExportToImmich={canExportToImmich}
                  instagramFolder={appSettings?.instagramExportFolder ?? null}
                  onUntick={rapidRoom.untick}
                  presets={tickedPresets}
                />
              )}
            </div>

            {!hasTicks && (
              <RapidRoomExportOptions
                {...rapidRoom.optionsProps}
                pathsToExport={pathsToExport}
                isExporting={isExporting}
              />
            )}

            <fieldset disabled={isLocked} className={lockedClassName(isLocked)}>
              <PanelSection title={t('export.sections.format')}>
                <Dropdown
                  options={FILE_FORMAT_OPTIONS}
                  value={fileFormat}
                  onChange={setFileFormat}
                  disabled={isExporting}
                  className="w-full"
                />
                {[FileFormats.Jpeg, FileFormats.Webp, FileFormats.Jxl, FileFormats.Avif].includes(
                  fileFormat as FileFormats,
                ) && (
                  <div className={isExporting ? 'opacity-50 pointer-events-none' : ''}>
                    <Slider
                      defaultValue={90}
                      label={
                        fileFormat === FileFormats.Jxl && jpegQuality === 100 && !hdr
                          ? t('export.file.qualityLossless')
                          : t('export.file.quality')
                      }
                      max={100}
                      min={1}
                      // A typed 90.5 would be refused by the export and by the settings save.
                      onChange={(e) => setJpegQuality(Math.round(Number(e.target.value)))}
                      step={1}
                      value={jpegQuality}
                      fillOrigin="min"
                    />
                  </div>
                )}
                {fileFormat === FileFormats.Tiff && (
                  <div className={isExporting ? 'opacity-50 pointer-events-none' : ''}>
                    <Text variant={TextVariants.label} className="mb-1">
                      {t('export.file.tiffBitDepth')}
                    </Text>
                    <Dropdown
                      options={tiffBitDepthOptions}
                      value={String(tiffBitDepth)}
                      onChange={(value) => setTiffBitDepth(Number(value) as TiffBitDepth)}
                      disabled={isExporting}
                      className="w-full"
                    />
                  </div>
                )}
                {isLut && <Text variant={TextVariants.small}>{t('export.file.lutContents')}</Text>}
                {/* HDR JXL is made from float pixels, so there is no depth to choose. */}
                {fileFormat === FileFormats.Jxl && !hdr && (
                  <div className={isExporting ? 'opacity-50 pointer-events-none' : ''}>
                    <Text variant={TextVariants.label} className="mb-1">
                      {t('export.file.jxlBitDepth')}
                    </Text>
                    <Dropdown
                      options={tiffBitDepthOptions}
                      value={String(jxlBitDepth)}
                      onChange={(value) => setJxlBitDepth(Number(value) as JxlBitDepth)}
                      disabled={isExporting}
                      className="w-full"
                    />
                  </div>
                )}
              </PanelSection>
            </fieldset>

            <fieldset disabled={hasTicks} className={`space-y-8 ${lockedClassName(hasTicks)}`}>
              {renderOutputSections(
                {
                  destination,
                  subfolder,
                  filenameTemplate,
                  setDestination: setDestinationType,
                  setSubfolder,
                  setFilenameTemplate,
                },
                isExporting,
                'photos',
              )}
            </fieldset>

            {fileFormat !== FileFormats.Cube && (
              <fieldset disabled={isLocked} className={lockedClassName(isLocked)}>
                <PanelSection title={t('export.sections.imageSizing')}>
                  <Switch
                    label={t('export.border.addBorder')}
                    checked={enableBorder}
                    onChange={setEnableBorder}
                    disabled={isExporting}
                    trackClassName="bg-surface"
                  />
                  {enableBorder && (
                    <div className="space-y-4 pl-2 border-l-2 border-surface">
                      <div>
                        <Text variant={TextVariants.label} className="mb-2 block">
                          {t('export.border.basis')}
                        </Text>
                        <Dropdown
                          options={borderBasisOptions}
                          value={borderBasis}
                          onChange={setBorderBasis}
                          disabled={isExporting}
                          className="w-full"
                        />
                      </div>
                      <div className="flex items-center gap-2">
                        <Text variant={TextVariants.label} className="flex-1">
                          {t('export.border.leftRight')}
                        </Text>
                        <ValidatedNumberInput
                          ariaLabel={t('export.border.leftRight')}
                          disabled={isExporting}
                          field={borderHorizontalField}
                          max={MAX_BORDER_PERCENT}
                        />
                        <Text variant={TextVariants.label}>{t('export.border.percent')}</Text>
                      </div>
                      <div className="flex items-center gap-2">
                        <Text variant={TextVariants.label} className="flex-1">
                          {t('export.border.topBottom')}
                        </Text>
                        <ValidatedNumberInput
                          ariaLabel={t('export.border.topBottom')}
                          disabled={isExporting}
                          field={borderVerticalField}
                          max={MAX_BORDER_PERCENT}
                        />
                        <Text variant={TextVariants.label}>{t('export.border.percent')}</Text>
                      </div>
                      {!isBorderValid && (
                        <Text variant={TextVariants.label} className="text-red-500">
                          {t('export.border.invalidPercent')}
                        </Text>
                      )}
                      <ColorField
                        label={t('export.border.color')}
                        value={borderColor}
                        onChange={setBorderColor}
                        disabled={isExporting}
                      />
                    </div>
                  )}
                  <Switch
                    label={t('export.pad.padToAspectRatio')}
                    checked={enablePad}
                    onChange={setEnablePad}
                    disabled={isExporting}
                    trackClassName="bg-surface"
                  />
                  {enablePad && (
                    <div className="space-y-4 pl-2 border-l-2 border-surface">
                      <div className="flex flex-wrap items-center gap-2">
                        <Text variant={TextVariants.label} className="flex-1">
                          {t('export.pad.aspectRatio')}
                        </Text>
                        <div className="flex min-w-0 items-center gap-2">
                          <ValidatedNumberInput
                            ariaLabel={t('export.pad.ratioWidth')}
                            disabled={isExporting}
                            field={padRatioWidthField}
                          />
                          <Text variant={TextVariants.label}>:</Text>
                          <ValidatedNumberInput
                            ariaLabel={t('export.pad.ratioHeight')}
                            disabled={isExporting}
                            field={padRatioHeightField}
                          />
                        </div>
                      </div>
                      {!isPadValid && (
                        <Text variant={TextVariants.label} className="text-red-500">
                          {t('export.pad.invalidRatio')}
                        </Text>
                      )}
                      <ColorField
                        label={t('export.pad.backgroundColor')}
                        value={padColor}
                        onChange={setPadColor}
                        disabled={isExporting}
                      />
                    </div>
                  )}
                  <Switch
                    label={t('export.resize.resizeToFit')}
                    checked={enableResize}
                    onChange={setEnableResize}
                    disabled={isExporting}
                    trackClassName="bg-surface"
                  />
                  {enableResize && (
                    <div className="space-y-4 pl-2 border-l-2 border-surface">
                      <div className="flex flex-wrap items-center gap-2">
                        <Dropdown
                          options={resizeModeOptions}
                          value={resizeMode}
                          onChange={setResizeMode}
                          disabled={isExporting}
                          className="min-w-24 flex-1"
                        />
                        <div className="flex min-w-0 items-center gap-2">
                          <ValidatedNumberInput
                            ariaLabel={t('export.resize.pixels')}
                            disabled={isExporting}
                            field={resizeValueField}
                            max={MAX_RESIZE_VALUE}
                          />
                          <Text variant={TextVariants.label}>{t('export.resize.pixels')}</Text>
                        </div>
                      </div>
                      <Switch
                        checked={dontEnlarge}
                        disabled={isExporting}
                        label={t('export.resize.dontEnlarge')}
                        onChange={setDontEnlarge}
                        trackClassName="bg-surface"
                      />
                    </div>
                  )}
                  <RapidRoomOutputSharpening
                    outputSharpening={outputSharpening}
                    setOutputSharpening={setOutputSharpening}
                    disabled={isExporting}
                  />
                </PanelSection>

                {[FileFormats.Jpeg, FileFormats.Png, FileFormats.Tiff, FileFormats.Webp, FileFormats.Jxl].includes(
                  fileFormat as FileFormats,
                ) && (
                  <PanelSection title={t('export.sections.metadata')}>
                    <Switch
                      checked={keepMetadata}
                      disabled={isExporting}
                      label={t('export.metadata.saveWithMetadata')}
                      onChange={setKeepMetadata}
                      trackClassName="bg-surface"
                    />
                    {keepMetadata && (
                      <div className="space-y-4 pl-2 border-l-2 border-surface">
                        <Switch
                          label={t('export.metadata.removeGps')}
                          checked={stripGps}
                          onChange={setStripGps}
                          disabled={isExporting}
                          trackClassName="bg-surface"
                        />
                        <RapidRoomExportPrivacy
                          stripPrivateMetadata={stripPrivateMetadata}
                          setStripPrivateMetadata={setStripPrivateMetadata}
                          disabled={isExporting}
                        />
                      </div>
                    )}
                  </PanelSection>
                )}

                <WatermarkSection
                  disabled={isExporting}
                  layout={{ border: borderSettings, pad: padSettings }}
                  previewPaths={isEditorView ? null : pathsToExport}
                />
              </fieldset>
            )}

            <fieldset disabled={hasTicks} className={lockedClassName(hasTicks)}>
              <Text variant={TextVariants.heading} className="mb-2">
                {t('export.sections.advanced')}
              </Text>
              <div className="bg-surface rounded-xl overflow-hidden">
                <button
                  onClick={() => setIsAdvancedExpanded(!isAdvancedExpanded)}
                  disabled={isExporting}
                  className="w-full flex items-center justify-between p-3.5 hover:bg-card-active transition-colors"
                >
                  <Text
                    as="span"
                    variant={TextVariants.label}
                    color={TextColors.primary}
                    className="flex items-center gap-2"
                  >
                    <Settings size={16} /> {t('export.advanced.title')}
                  </Text>
                  <Text color={TextColors.secondary}>
                    {isAdvancedExpanded ? <ChevronDown size={16} /> : <ChevronRight size={16} />}
                  </Text>
                </button>
                <AnimatePresence initial={false}>
                  {isAdvancedExpanded && (
                    <motion.div
                      initial={{ height: 0, opacity: 0 }}
                      animate={{ height: 'auto', opacity: 1 }}
                      exit={{ height: 0, opacity: 0 }}
                      transition={{ duration: 0.25, ease: [0.4, 0, 0.2, 1] }}
                      className="overflow-hidden"
                    >
                      <div className="px-4 pb-4 pt-2 border-t border-surface/50 flex flex-col gap-4">
                        {HDR_FILE_FORMATS.includes(fileFormat) && (
                          <Switch
                            label={t('export.file.hdr')}
                            tooltip={t(
                              fileFormat === FileFormats.Jpeg ? 'export.file.hdrJpegHint' : 'export.file.hdrJxlHint',
                            )}
                            checked={hdr}
                            onChange={setHdr}
                            disabled={isExporting}
                          />
                        )}
                        {HDR_FILE_FORMATS.includes(fileFormat) && hdr && (
                          <div className="pl-2 border-l-2 border-card-active">
                            <Slider
                              label={
                                <span
                                  data-tooltip={[t('export.file.hdrHeadroomHint'), hdrPreviewHint]
                                    .filter(Boolean)
                                    .join(' ')}
                                >
                                  {t('export.file.hdrHeadroom')}
                                </span>
                              }
                              min={1}
                              max={4}
                              step={0.1}
                              value={hdrHeadroom}
                              defaultValue={DEFAULT_HDR_HEADROOM}
                              onChange={(e) => setHdrHeadroom(Number(e.target.value))}
                              fillOrigin="min"
                              suffix=" EV"
                              disabled={isExporting}
                            />
                          </div>
                        )}
                        {COLOR_SPACE_FILE_FORMATS.includes(fileFormat) && !(hdr && fileFormat === FileFormats.Jxl) && (
                          <div className={isExporting ? 'opacity-50 pointer-events-none' : ''}>
                            <Text variant={TextVariants.label} className="mb-1">
                              {t('export.file.colorSpace')}
                            </Text>
                            <Dropdown
                              options={EXPORT_COLOR_SPACES}
                              value={colorSpace}
                              onChange={(value) => setColorSpace(value as ExportColorSpace)}
                              disabled={isExporting}
                              className="w-full"
                            />
                          </div>
                        )}
                        {!isAndroid && destination !== 'immich' && (
                          <div className={isExporting ? 'opacity-50 pointer-events-none' : ''}>
                            <Text variant={TextVariants.label} className="mb-1">
                              {t('export.conflict.label')}
                            </Text>
                            <Dropdown
                              options={onConflictOptions}
                              value={onConflict}
                              onChange={(value) => setOnConflict(value as ConflictAction)}
                              disabled={isExporting}
                              className="w-full"
                            />
                          </div>
                        )}
                        {destination !== 'immich' && destination !== 'originalFolder' && (
                          <Switch
                            label={t('export.advanced.preserveFolders')}
                            checked={preserveFolders}
                            onChange={setPreserveFolders}
                            disabled={isExporting}
                          />
                        )}
                        {fileFormat !== FileFormats.Cube && (
                          <Switch
                            checked={preserveTimestamps}
                            disabled={isExporting}
                            label={t('export.advanced.preserveTimestamps')}
                            onChange={setPreserveTimestamps}
                          />
                        )}
                        {fileFormat !== FileFormats.Cube && destination !== 'immich' && (
                          <>
                            <Switch
                              label={t('export.advanced.exportOriginal')}
                              checked={exportOriginal}
                              onChange={setExportOriginal}
                              disabled={isExporting}
                            />
                            {exportOriginal && (
                              <div className="pl-2 border-l-2 border-card-active flex flex-col gap-4">
                                <Switch
                                  label={t('export.advanced.originalCrop')}
                                  checked={originalCrop}
                                  onChange={setOriginalCrop}
                                  disabled={isExporting}
                                />
                                <Switch
                                  label={t('export.advanced.originalKeepExposure')}
                                  checked={originalKeepExposure}
                                  onChange={setOriginalKeepExposure}
                                  disabled={isExporting}
                                />
                              </div>
                            )}
                          </>
                        )}
                        {fileFormat !== FileFormats.Cube && destination !== 'immich' && (
                          <Switch
                            label={t('export.advanced.exportMasks')}
                            checked={exportMasks}
                            onChange={setExportMasks}
                            disabled={isExporting}
                          />
                        )}
                        {[FileFormats.Jpeg, FileFormats.Png, FileFormats.Tiff].includes(fileFormat as FileFormats) && (
                          <div className="flex items-center gap-2">
                            <Text variant={TextVariants.label} className="flex-1">
                              {t('export.file.resolution')}
                            </Text>
                            <ValidatedNumberInput
                              ariaLabel={t('export.file.resolution')}
                              background="bg-bg-secondary"
                              disabled={isExporting}
                              field={dpiField}
                              max={MAX_EXPORT_DPI}
                            />
                            <Text variant={TextVariants.label}>{t('export.file.dpi')}</Text>
                          </div>
                        )}
                      </div>
                    </motion.div>
                  )}
                </AnimatePresence>
              </div>
            </fieldset>
          </>
        ) : (
          <div className="flex items-center justify-center h-full">
            <Text
              variant={TextVariants.heading}
              color={TextColors.secondary}
              weight={TextWeights.normal}
              className="text-center"
            >
              {isLibraryContext ? t('export.status.noImagesSelected') : t('export.status.noImageSelected')}
            </Text>
          </div>
        )}
      </div>

      <div className="p-3 border-t border-surface shrink-0 space-y-2">
        {!isLocked && (
          <Text as="div" variant={TextVariants.small} color={TextColors.primary} className="text-center">
            {isEstimating ? (
              <span className="italic">{t('export.status.estimatingSize')}</span>
            ) : estimatedSize !== null ? (
              <span>
                {numImages > 1
                  ? t('export.status.estimatedTotalSize', { size: formatBytes(estimatedSize, t) }) ||
                    t('export.status.estimatedSize', { size: formatBytes(estimatedSize, t) })
                  : t('export.status.estimatedSize', { size: formatBytes(estimatedSize, t) })}
                {numImages > 1 && ` (~${formatBytes(estimatedSize / numImages, t)})`}
              </span>
            ) : null}
          </Text>
        )}
        <ExportButton
          status={status}
          progress={isExporting && progress.total > 1 ? (progress.current ?? 0) / progress.total : null}
          canExport={canExport}
          icon={FileInput}
          label={withVersions(
            numImages > 1
              ? t('export.status.exportMultiple', { count: numImages, label: itemLabelPlural })
              : t('export.status.exportSingle', { label: itemLabel }),
          )}
          progressLabel={
            (versions ?? 1) > 1 && progress.total > (versions ?? 1)
              ? t('export.versions.progress', {
                  current: progress.photos ?? 0,
                  total: progress.total / (versions ?? 1),
                  versions,
                })
              : progress.total > 1
                ? t('export.status.exportingProgress', { current: progress.current, total: progress.total })
                : t('export.status.exporting')
          }
          successLabel={
            !skippedCount
              ? undefined
              : exportedCount
                ? t('export.status.successWithSkipped', { exported: exportedCount, skipped: skippedCount })
                : t('export.status.allSkipped')
          }
          errorLabel={errorMessage || undefined}
          warning={!!skippedCount && !exportedCount}
          onExport={handleExport}
          onCancel={handleCancel}
        />
      </div>
    </div>
  );
}
