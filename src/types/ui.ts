import type { ElementType } from 'react';
import type { LucideIcon } from 'lucide-react';

export const GLOBAL_KEYS = [
  ' ',
  'ArrowUp',
  'ArrowDown',
  'ArrowLeft',
  'ArrowRight',
  'f',
  'b',
  'a',
  's',
  'd',
  'r',
  'm',
  'k',
  'p',
  'i',
  'e',
  'x',
  'u',
  '0',
  '1',
  '2',
  '3',
  '4',
  '5',
  'Enter',
];

export const OPTION_SEPARATOR = 'separator';

export enum Panel {
  Adjustments = 'adjustments',
  Ai = 'ai',
  Crop = 'crop',
  Export = 'export',
  Masks = 'masks',
  Metadata = 'metadata',
  Presets = 'presets',
  FolderTree = 'folderTree',
  Tethering = 'tethering',
  Filmstrip = 'filmstrip',
  Terminal = 'terminal',
}

export type SidebarRegion = 'leftTop' | 'leftBottom' | 'rightTop' | 'rightBottom';
export type PanelRegion = SidebarRegion | 'bottom';
export type SavedRegions<T> = Record<SidebarRegion, T> & Partial<Record<'bottom', T>>;

export interface Option {
  color?: string;
  customComponent?: ElementType;
  customProps?: Record<string, unknown>;
  disabled?: boolean;
  icon?: LucideIcon;
  isDestructive?: boolean;
  label?: string;
  onClick?(): void;
  onRightClick?(): void;
  submenu?: Option[];
  type?: string;
}

export enum Orientation {
  Horizontal = 'horizontal',
  Vertical = 'vertical',
}

export interface UiVisibility {
  filmstrip: boolean;
  leftPanel: boolean;
  rightPanel: boolean;
  quickFilter?: boolean;
  dockedQuickFilter?: boolean;
}

export interface CollapsibleSectionsState {
  basic: boolean;
  color: boolean;
  curves: boolean;
  details: boolean;
  effects: boolean;
}
