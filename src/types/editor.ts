import type { ActiveChannel, Adjustments } from '../utils/adjustments';
import type { WhiteBalance } from '../utils/whiteBalance';
import type { Folder, ImageFile } from './library';
import type { ToolType } from './masks';
import type { Camera, DefaultsSource } from './settings';

export interface ImageDefaults {
  path: string;
  adjustments: Adjustments;
  camera: Camera | null;
  source: DefaultsSource;
}

export interface BrushSettings {
  feather: number;
  size: number;
  tool: ToolType;
}

/** A part of a Lightroom preset that RapidRoom has nothing for (rapidroom_preset_left_out.rs). */
export interface PresetLeftOut {
  key: string;
  name?: string;
}

export interface Preset {
  description?: string;
  adjustments: Partial<Adjustments>;
  folder?: Folder;
  id: string;
  name: string;
  includeMasks?: boolean;
  includeCropTransform?: boolean;
  presetType?: 'tool' | 'style';
  curvePreset?: boolean;
  favorite?: boolean;
  cameraModelRestriction?: string;
  unavailableReason?: string;
  leftOut?: PresetLeftOut[];
}

export interface SelectedImage {
  loadGeneration?: number;
  asShotWhiteBalance?: WhiteBalance;
  /** The file doesn't say its white balance. */
  isWhiteBalanceAssumed?: boolean;
  exif: ImageFile['exif'];
  group_id?: string | null;
  hasCameraMatch?: boolean;
  /** The camera as installed profiles name it. */
  cameraId?: string | null;
  height: number;
  isRaw: boolean;
  isReady: boolean;
  metadata?: unknown;
  original_base64?: string;
  path: string;
  thumbnailUrl: string;
  width: number;
}

type PersistedHistoryKind = 'edit' | 'paste' | 'preset' | 'reset' | 'auto' | 'snapshot' | 'import';

export interface PersistedHistoryStep {
  id: string;
  at: number;
  kind: PersistedHistoryKind;
  label?: string;
  keys: string[];
}

export interface HistoryRecord {
  historyKind: PersistedHistoryKind;
  historyLabel?: string;
}

export interface HistoryStep {
  id?: string;
  time?: number;
  undoneAt?: number;
}

export interface Snapshot {
  id: string;
  name: string;
  at: number;
}

export interface TransformState {
  positionX: number;
  positionY: number;
  scale: number;
}

export interface WaveformData {
  height: number;
  luma: ImageBitmap | null;
  rgb: ImageBitmap | null;
  parade: ImageBitmap | null;
  vectorscope: ImageBitmap | null;
  width: number;
}

export interface HistogramData {
  blue: number[];
  green: number[];
  luma: number[];
  red: number[];
}

interface ChannelConfig {
  [index: string]: ColorData;
  [ActiveChannel.Luma]: ColorData;
  [ActiveChannel.Red]: ColorData;
  [ActiveChannel.Green]: ColorData;
  [ActiveChannel.Blue]: ColorData;
}

interface ColorData {
  color: string;
  data: number[] | undefined;
}

export type OverlayMode =
  'none' | 'thirds' | 'goldenTriangle' | 'goldenSpiral' | 'phiGrid' | 'armature' | 'diagonal' | 'center';

export interface SpeedEditTarget {
  label: string | null;
  value: number;
  defaultValue: number;
  step: number;
  minPosition: number;
  maxPosition: number;
  format(value: number): string;
  toPosition(value: number): number;
  toValue(position: number): number;
  onChange(value: number): void;
  onDragStateChange(state: boolean): void;
}
