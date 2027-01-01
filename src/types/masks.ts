import type { LucideIcon } from 'lucide-react';
import type { PenPoint } from '../utils/maskShapes';

export enum Mask {
  AiDepth = 'ai-depth',
  AiForeground = 'ai-foreground',
  AiSky = 'ai-sky',
  AiSubject = 'ai-subject',
  AiText = 'ai-text',
  AiFace = 'ai-face',
  All = 'all',
  Brush = 'brush',
  Flow = 'flow',
  MatchBrush = 'match-brush',
  Color = 'color',
  Linear = 'linear',
  Luminance = 'luminance',
  Pen = 'pen',
  Polygon = 'polygon',
  QuickEraser = 'quick-eraser',
  Radial = 'radial',
  Rectangle = 'rectangle',
  Clone = 'clone',
  Heal = 'heal',
  Liquify = 'liquify',
  Retouch = 'retouch',
}

export enum SubMaskMode {
  Additive = 'additive',
  Subtractive = 'subtractive',
  Intersect = 'intersect',
}

export enum ToolType {
  AiSeletor = 'ai-selector',
  Brush = 'brush',
  Eraser = 'eraser',
  GenerativeReplace = 'generative-replace',
  SelectSubject = 'select-subject',
}

interface MaskLine {
  brushSize: number;
  feather?: number;
  flow?: number;
  points: Array<{ x: number; y: number }>;
  tool: ToolType;
}

/** A picked point of the uncropped photo; its colour is 8-bit sRGB, null to read it from the photo. */
export interface RangeSample {
  x: number;
  y: number;
  reference?: [number, number, number] | null;
}

export interface MaskParameters {
  aiSource?: unknown;
  parts?: Array<string>;
  prompt?: string;
  centerX?: number;
  centerY?: number;
  /** Feather fades along the outline instead of blurring the mask. Old feathered masks lack it. */
  edgeFeather?: boolean;
  endX?: number;
  endY?: number;
  feather?: number;
  flow?: number;
  flipHorizontal?: boolean;
  flipVertical?: boolean;
  grow?: number;
  isInitialDraw?: boolean;
  liquifyMode?: string;
  lines?: MaskLine[];
  maskDataBase64?: string | null;
  mask_data_base64?: string | null;
  maxDepth?: number;
  maxFade?: number;
  maxLuminance?: number;
  minDepth?: number;
  minFade?: number;
  minLuminance?: number;
  radiusX?: number;
  radiusY?: number;
  range?: number;
  rangeVersion?: number;
  reference?: [number, number, number] | null;
  refine?: number;
  samples?: RangeSample[];
  rotation?: number;
  sourceVariant?: number;
  /** The strokes that corrected an object mask. The mask already has them in it. */
  strokes?: Array<MaskLine>;
  sourceX?: number;
  sourceY?: number;
  startX?: number;
  startY?: number;
  targetX?: number;
  targetY?: number;
  tolerance?: number;
  orientationSteps?: number;
  plane?: unknown;
  points?: Array<PenPoint>;
  roundness?: number;
  width?: number;
  height?: number;
  pressure?: number;
  intensity?: number;
}

export interface MaskType {
  disabled: boolean;
  icon: LucideIcon;
  id?: string;
  /** The new mask starts inverted. */
  invert?: boolean;
  name: string;
  type: Mask;
}

export interface SubMask {
  id: string;
  invert: boolean;
  mode: SubMaskMode;
  name?: string;
  opacity: number;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  parameters?: any;
  type: Mask;
  visible: boolean;
}
