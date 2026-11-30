import type { LucideIcon } from 'lucide-react';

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
  QuickEraser = 'quick-eraser',
  Radial = 'radial',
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

export interface MaskLine {
  brushSize: number;
  feather?: number;
  flow?: number;
  points: Array<{ x: number; y: number }>;
  tool: ToolType;
}

export interface MaskParameters {
  aiSource?: unknown;
  parts?: Array<string>;
  prompt?: string;
  centerX?: number;
  centerY?: number;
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
  minDepth?: number;
  minFade?: number;
  radiusX?: number;
  radiusY?: number;
  range?: number;
  rotation?: number;
  sourceVariant?: number;
  sourceX?: number;
  sourceY?: number;
  startX?: number;
  startY?: number;
  targetX?: number;
  targetY?: number;
  tolerance?: number;
  orientationSteps?: number;
  pressure?: number;
  intensity?: number;
}

export interface MaskType {
  disabled: boolean;
  icon: LucideIcon;
  id?: string;
  name: string;
  type: Mask;
}

export interface SubMask {
  id: string;
  invert: boolean;
  mode: SubMaskMode;
  name?: string;
  opacity: number;
  parameters?: MaskParameters;
  type: Mask;
  visible: boolean;
}
