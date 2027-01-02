import type { KeepRuleSettings } from '../utils/duplicateKeepRules';
import type { CopyPasteSettings, InpaintMode } from '../utils/adjustments';
import type { WhiteBalanceMode } from '../utils/whiteBalance';
import type { ExportPreset } from './export';
import type { KeywordSet } from './organize';
import type { ImportPreset } from '../utils/importPresets';
import type { FilterCriteria, SortCriteria, SortDirection } from './library';
import type { CollapsibleSectionsState, Panel, PanelRegion, SavedRegions, UiVisibility } from './ui';
import type { CustomVideoExportPreset, MediaPoolView, SavedVideoExport } from './video';

export enum ExifOverlay {
  Off = 'off',
  Hover = 'hover',
  Always = 'always',
}

type FolderSortKey = 'name' | 'modified' | 'created' | 'imageCount';

export interface FolderTreeSort {
  key: FolderSortKey;
  order: SortDirection;
}

export enum Theme {
  Arctic = 'arctic',
  Blue = 'blue',
  Dark = 'dark',
  Grey = 'grey',
  Light = 'light',
  MutedGreen = 'muted-green',
  Sepia = 'sepia',
  Snow = 'snow',
  System = 'system',
}

export enum ThumbnailAspectRatio {
  Cover = 'cover',
  Contain = 'contain',
  Justified = 'justified',
}

export interface WorkspaceState {
  bottomPanelHeight?: number;
  leftPanelWidth: number;
  rightPanelWidth: number;
  leftTopHeight: number;
  rightTopHeight: number;
  panelLayout: SavedRegions<Panel[]>;
  activePanels: SavedRegions<Panel | null>;
  panelSwitcherPlacement: SavedRegions<'left' | 'right' | 'top' | 'bottom'>;
  bottomDockHeight?: number;
  layoutVersion?: number;
  filmstripColumns: number;
  filmstripShowFileInfo: boolean;
  timelineHeight?: number;
  timelineCollapsed?: boolean;
  viewerWidth?: number | null;
  portraitSplit?: number;
}

export interface CustomAspectRatio {
  width: number;
  height: number;
}

export enum EditInMode {
  Original = 'original',
  Rendered = 'rendered',
}

export interface EditInApp {
  name: string;
  path: string;
  args: string;
  mode: EditInMode;
}

export type GroupPreference = 'jpeg' | 'raw';

export type GroupingMode = 'off' | GroupPreference;

export type CompareView = 'off' | 'vertical' | 'horizontal' | 'sideBySide';

export type CompareMode = 'toggle' | Exclude<CompareView, 'off'>;

export type SliderResetTarget = 'neutral' | 'defaults';

export interface Camera {
  make: string;
  model: string;
}

export interface CameraDefaults extends Camera {
  presetId?: string | null;
}

export type DefaultsSource = 'factory' | 'allCameras' | 'camera';

export interface DevelopDefaultsSettings {
  presetId?: string | null;
  cameraMatch?: boolean;
  autoLensCorrection?: boolean;
  applyToNonRaw?: boolean;
  cameras?: CameraDefaults[];
}

export interface AppSettings {
  // `lightroom` (#197) and `classic-dark` (#820) are ids saved before they folded into Classic.
  // Read them through normalizeWorkspacePreset.
  workspacePreset?: 'rapidroom' | 'classic' | 'classic-dark' | 'lightroom';
  rapidroomWorkspaceBackup?: WorkspaceState;
  lightroomKeymap?: boolean;
  terminalSettings?: TerminalSettings;
  mcpEnabled?: boolean;
  aiCacheLimitGb?: number;
  aiMapsCacheLimitGb?: number;
  aiUpscaleCacheLimitGb?: number;
  aiShakeReductionCacheLimitGb?: number;
  thumbnailCacheLimitGb?: number;
  videoCacheLimitGb?: number;
  aiConnectorAddress?: string;
  aiGpuAcceleration?: boolean;
  aiInpaintMode?: InpaintMode;
  aiProvider?: string;
  decorations?: boolean;
  windowControls?: 'auto' | 'always' | 'hide';
  editorPreviewResolution?: number;
  smallThumbnailResolution?: number;
  mediumThumbnailResolution?: number;
  enableZoomHifi?: boolean;
  useFullDpiRendering?: boolean;
  uiScale?: number;
  highResZoomMultiplier?: number;
  enableLivePreviews?: boolean;
  livePreviewQuality?: string;
  exportWorkerThreads?: number;
  exportMemoryLimit?: number;
  enableAiTagging?: boolean;
  aiTagCount?: number;
  customAiTags?: string[];
  filterCriteria?: Partial<FilterCriteria>;
  lastPresetFolder?: string | null;
  lastFolderState?: {
    currentFolderPath?: string | null;
    expandedFolders?: string[];
    activeAlbumId?: string | null;
    expandedAlbumGroups?: string[];
  } | null;
  pinnedFolders?: string[];
  libraryFilter?: Array<string>;
  lastRootPath: string | null;
  rootFolders?: string[];
  libraryViewMode?: LibraryViewMode;
  sortCriteria?: SortCriteria;
  theme: Theme;
  thumbnailSize?: ThumbnailSize;
  thumbnailAspectRatio?: ThumbnailAspectRatio;
  uiVisibility?: UiVisibility;
  rawHighlightCompression?: number;
  processingBackend?: string;
  rawDecoding?: string;
  linuxGpuOptimization?: boolean;
  exportPresets?: ExportPreset[];
  lastSelectedExportPresetId?: string | null;
  lastInstagramExportPresetId?: string | null;
  tickedExportPresets?: string[];
  instagramExportFolder?: string | null;
  showInstagramGuide?: boolean;
  myLenses?: Array<{ maker: string; model: string }>;
  customAspectRatios?: CustomAspectRatio[];
  editInApps?: EditInApp[];
  adjustmentLayout?: AdjustmentLayout;
  adjustmentDensity?: 'comfortable' | 'compact';
  cropMaskOpacity?: number;
  enableFolderImageCounts?: boolean;
  enableOfflineBrowsing?: boolean;
  displayEditIcon?: boolean;
  removeHotPixels?: boolean;
  captureSharpening?: number;
  enableXmpSync?: boolean;
  createXmpIfMissing?: boolean;
  xmpNaming?: 'adobe' | 'darktable';
  xmpNewestWins?: boolean;
  writeJpegMetadata?: boolean;
  isWaveformVisible?: boolean;
  waveformHeight?: number;
  activeWaveformChannel?: string;
  useWgpuRenderer?: boolean;
  editorNeutralGreyBg?: boolean;
  /** Editor surround; `undefined` retains the old theme or neutral-grey behaviour. */
  editorCanvasBackground?: 'theme' | 'black' | 'dark-grey' | 'mid-grey' | 'white';
  focusPeakingSensitivity?: number;
  canvasInputMode?: 'mouse' | 'trackpad';
  compareMode?: CompareMode;
  whiteBalanceMode?: WhiteBalanceMode;
  zoomSpeedMultiplier?: number;
  zoomPhotoToPixelClick?: boolean;
  keybinds?: { [action: string]: string[] };
  speedEditAdjustments?: string[];
  enableBaselineExposure?: boolean;
  baselineExposure?: number;
  compensateHighlightPreservation?: boolean;
  hdrDisplay?: boolean;
  gainMapMode?: 'auto' | 'never';
  displayColorMode?: 'auto' | 'off' | 'custom';
  displayIccProfile?: string | null;
  wideGamutPreview?: boolean;
  tonemapperOverrideEnabled?: boolean;
  defaultRawTonemapper?: string;
  defaultNonRawTonemapper?: string;
  copyPasteSettings?: Partial<CopyPasteSettings>;
  developDefaults?: DevelopDefaultsSettings;
  sliderResetTarget?: SliderResetTarget;
  cardDetection?: boolean;
  ejectCardAfterImport?: boolean;
  importPresets?: ImportPreset[];
  importSecondCopy?: { on: boolean; folder: string };
  cardImportView?: 'grid' | 'list';
  maskFavorites?: string[];
  enableFocusMode?: boolean;
  enableToolFocusMode?: boolean;
  autoAdvanceOnRate?: boolean;
  hideCollapsedPanels?: boolean;
  checkForUpdates?: boolean;
  openTreeSections?: string[];
  folderIcons?: Record<string, string>;
  folderCaptureTimeShiftMinutes?: Record<string, number>;
  targetAlbumId?: string | null;
  exifOverlay?: ExifOverlay;
  exifOverlayDate?: boolean;
  shootingInfoVisibility?: 'always' | 'hover' | 'off';
  language?: string;
  fontFamily?: string;
  folderTreeSort?: FolderTreeSort;
  lightroomPathMappings?: Record<string, string>;
  taggingShortcuts?: string[];
  libraryDisplayMode?: LibraryDisplayMode;
  cullingSlots?: number;
  grouping?: GroupingMode;
  requireMatchingExif?: boolean;
  groupEditedFiles?: boolean;
  groupPreferredType?: GroupPreference; // legacy
  alwaysDecodeRawThumbnails?: boolean;
  workspace?: WorkspaceState;
  videoWorkspace?: WorkspaceState;
  videoPortraitWorkspace?: WorkspaceState;
  videoLayout?: 'landscape' | 'portrait';
  videoExport?: Partial<SavedVideoExport>;
  videoExportPresets?: Array<CustomVideoExportPreset>;
  videoMediaPool?: Partial<MediaPoolView>;
  immich?: ImmichSettings;
  keywordSets?: KeywordSet[];
  activeKeywordSet?: number;
  duplicateKeepRules?: KeepRuleSettings;
}

export interface TerminalTab {
  id: string;
  title: string;
  path: string;
}

export interface TerminalSettings {
  shell?: string;
  fontSize?: number;
  fontFamily?: string;
  startIn?: 'built-in' | 'external';
  tabs?: TerminalTab[];
  activeTab?: string | null;
}

export enum LibraryViewMode {
  Flat = 'flat',
  Recursive = 'recursive',
}

export enum LibraryDisplayMode {
  Grid = 'grid',
  Cull = 'cull',
  List = 'list',
}

export enum ThumbnailSize {
  ExtraLarge = 'extraLarge',
  Large = 'large',
  Medium = 'medium',
  SmallMedium = 'smallMedium',
  Small = 'small',
  ExtraSmall = 'extraSmall',
}

export const THUMBNAIL_SIZE_STEPS: Array<{ id: ThumbnailSize; size: number }> = [
  { id: ThumbnailSize.ExtraSmall, size: 120 },
  { id: ThumbnailSize.Small, size: 160 },
  { id: ThumbnailSize.SmallMedium, size: 200 },
  { id: ThumbnailSize.Medium, size: 240 },
  { id: ThumbnailSize.Large, size: 320 },
  { id: ThumbnailSize.ExtraLarge, size: 400 },
];

export interface AdjustmentLayout {
  collapsedTools?: string[];
  hiddenSections?: string[];
  hiddenTools?: string[];
  openSections?: Partial<CollapsibleSectionsState>;
  sectionOrder?: string[];
  toolOrder?: Record<string, string[]>;
}

export interface ImmichSettings {
  serverUrl: string;
  cacheLimitGb: number;
  exportAlbum: string;
  exportWithOriginal: boolean;
}
