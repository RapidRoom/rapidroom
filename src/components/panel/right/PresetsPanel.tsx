import { useState, useEffect, useCallback, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import {
  DndContext,
  DragOverlay,
  PointerSensor,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
  type DragEndEvent,
  type DragStartEvent,
} from '@dnd-kit/core';
import type { MouseEvent as ReactMouseEvent, ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import {
  PresetImportFailure,
  PresetImportWarning,
  PresetListType,
  usePresets,
  UserPreset,
} from '../../../hooks/usePresets';
import { useContextMenu } from '../../../context/ContextMenuContext';
import {
  CopyPlus,
  Edit,
  FileDown,
  FileUp,
  Folder as FolderIcon,
  FolderOpen,
  FolderPlus,
  ImageOff,
  Loader2,
  Plus,
  SortAsc,
  Trash2,
  Users,
  Layers,
  Layers2,
  Crop,
  Save,
  Wrench,
  Star,
  Settings2,
  Check,
  X,
  Camera as CameraIcon,
} from 'lucide-react';
import { motion, AnimatePresence } from 'framer-motion';
import ConfigurePresetModal from '../../modals/ConfigurePresetModal';
import CreateFolderModal from '../../modals/CreateFolderModal';
import RenameFolderModal from '../../modals/RenameFolderModal';
import Button from '../../ui/Button';
import Text from '../../ui/Text';
import PanelHeader from '../../ui/PanelHeader';
import Slider from '../../ui/Slider';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { Adjustments, INITIAL_ADJUSTMENTS, ADJUSTMENT_GROUPS, MaskContainer } from '../../../utils/adjustments';
import { hasAiSubMasks, mergeAiMaskResults, stripAiMaskResults } from '../../../utils/maskUtils';
import { Invokes } from '../../../types/invokes';
import { cameraDisplayName, isSameCamera } from '../../../utils/developDefaults';
import { useSettingsStore } from '../../../store/useSettingsStore';
import type { CameraDefaults, DevelopDefaultsSettings } from '../../../types/settings';
import { OPTION_SEPARATOR, type Option } from '../../../types/ui';
import { Preset } from '../../../types/editor';
import type { Folder } from '../../../types/library';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { debouncedSave, debouncedSetHistory, useEditorActions, useHoverPreview } from '../../../hooks/useEditorActions';
import {
  usePresetApplication,
  preparePresetApplication,
  commitPresetApplication,
  prepareStyleRemoval,
} from '../../../utils/presetApplication';
import { useAppliedPreset } from '../../../hooks/useAppliedPreset';
import { presetUnavailableReason, filterPresetLibrary } from '../../../utils/presetBrowser';
import {
  MenuEntry,
  clearPresetSource,
  editorMenu,
  routeLookPatch,
  routeSelectionLook,
  useEditorTargetId,
  useInstalledFrame,
  usePresetSource,
} from '../../../store/videoIntegration';

interface DroppableFolderItemProps {
  children: ReactNode;
  folder: FolderWithId;
  isExpanded: boolean;
  isVirtual?: boolean;
  onContextMenu(event: ReactMouseEvent, item: UserPreset): void;
  onToggle(id: string): void;
}

interface DraggablePresetItemProps {
  onApply(preset: Preset): void;
  onHover(preset: Preset): void;
  onLeave(): void;
  onContextMenu(event: ReactMouseEvent, item: UserPreset): void;
  onToggleFavorite(): void;
  preset: Preset;
  previewUrl?: string | null;
  dndId?: string;
  disabled?: boolean;
  isActive?: boolean;
  isApplied?: boolean;
  appliedPosition?: number;
  intensity?: number;
  onIntensityChange?: (val: number) => void;
  onDragStateChange?: (isDragging: boolean) => void;
}

interface FolderProps {
  folder: Folder;
}

type FolderWithId = Folder & { id: string };
type FolderPresetItem = UserPreset & { folder: FolderWithId };
type UserPresetItem = UserPreset & { preset: Preset };

const isFolderPresetItem = (item: UserPreset): item is FolderPresetItem => Boolean(item.folder?.id);
const isUserPresetItem = (item: UserPreset): item is UserPresetItem => Boolean(item.preset);

interface FolderState {
  isOpen: boolean;
  folder: FolderWithId | null;
}

type ActivePresetItem = { type: PresetListType.Preset; data: Preset };
type ActiveFolderItem = { type: PresetListType.Folder; data: FolderWithId };
type ActiveItem = ActivePresetItem | ActiveFolderItem;

interface ModalState {
  isOpen: boolean;
  preset: Preset | null;
}

interface PresetItemDisplayProps {
  preset: Preset;
  onToggleFavorite?: () => void;
  previewUrl?: string | null;
  isActive?: boolean;
  isApplied?: boolean;
  appliedPosition?: number;
  intensity?: number;
  onIntensityChange?: (val: number) => void;
  onDragStateChange?: (isDragging: boolean) => void;
}

interface PresetsPanelProps {
  onNavigateToCommunity(): void;
}

const FAVORITES_FOLDER_ID = 'favorites';

const itemVariants = {
  hidden: { opacity: 0, x: -15 },
  visible: (i: number) => ({
    opacity: 1,
    x: 0,
    transition: {
      duration: 0.25,
      delay: i * 0.05,
    },
  }),
  exit: { opacity: 0, x: -15, transition: { duration: 0.2 } },
};

interface ImageLayer {
  id: string;
  url: string;
  opacity: number;
}

function PreviewImage({ src, alt }: { src: string; alt: string }) {
  const [layers, setLayers] = useState<ImageLayer[]>([]);

  useEffect(() => {
    if (!src) {
      setLayers([]);
      return;
    }

    setLayers((prev) => {
      if (prev.some((l) => l.id === src)) return prev;

      return [...prev, { id: src, url: src, opacity: 0 }];
    });
  }, [src]);

  useEffect(() => {
    const layerToFadeIn = layers.find((l) => l.opacity === 0);
    if (layerToFadeIn) {
      const frame = requestAnimationFrame(() => {
        setLayers((prev) => prev.map((l) => (l.id === layerToFadeIn.id ? { ...l, opacity: 1 } : l)));
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [layers]);

  const handleTransitionEnd = useCallback((finishedId: string) => {
    setLayers((prev) => {
      const finishedIndex = prev.findIndex((l) => l.id === finishedId);
      if (finishedIndex < 0 || prev.length <= 1) return prev;
      return prev.slice(finishedIndex);
    });
  }, []);

  return (
    <div className="absolute inset-0 w-full h-full overflow-hidden rounded-md">
      {layers.map((layer) => (
        <div
          key={layer.id}
          className="absolute inset-0 w-full h-full"
          style={{
            opacity: layer.opacity,
            transition: 'opacity 300ms ease-in-out',
          }}
          onTransitionEnd={() => handleTransitionEnd(layer.id)}
        >
          <img src={layer.url} alt={alt} className="w-full h-full object-cover rounded-md pointer-events-none" />
        </div>
      ))}
    </div>
  );
}

// Rows are dnd-kit drag handles without a keyboard sensor, so Enter and Space activate them instead.
const handleActivationKey = (event: React.KeyboardEvent, activate: () => void) => {
  if (event.key !== 'Enter' && event.key !== ' ') return;
  if ((event.target as HTMLElement).closest('button, input, textarea, select')) return;
  event.preventDefault();
  activate();
};

const evaluateCurveY = (curve: Array<{ x: number; y: number }>, targetX: number): number => {
  const len = curve.length;
  if (len === 1) return curve[0].y;
  if (targetX <= curve[0].x) return curve[0].y;
  if (targetX >= curve[len - 1].x) return curve[len - 1].y;

  for (let i = 0; i < len - 1; i++) {
    const p2 = curve[i + 1];
    if (targetX <= p2.x) {
      const p1 = curve[i];
      const range = p2.x - p1.x;
      return range === 0 ? p1.y : p1.y + ((targetX - p1.x) / range) * (p2.y - p1.y);
    }
  }
  return targetX;
};

const presetPatch = (preset: Preset): Partial<Adjustments> => {
  const presetMasks = preset.adjustments.masks || [];
  return {
    ...preset.adjustments,
    ...(hasAiSubMasks(presetMasks) ? { masks: stripAiMaskResults(presetMasks) } : {}),
  };
};

const applyPresetAdjustments = (adjustments: Adjustments, preset: Preset): Adjustments => ({
  ...adjustments,
  ...presetPatch(preset),
});

const mixAdjustments = (presetObj: any, intensity: number, initialObj: any = INITIAL_ADJUSTMENTS): any => {
  const fraction = intensity / 100;

  if (fraction === 1) return { ...presetObj };

  const result: any = {};
  const keys = Object.keys(presetObj);

  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    const presetVal = presetObj[key];
    const initialVal = initialObj[key] !== undefined ? initialObj[key] : (INITIAL_ADJUSTMENTS as any)[key];

    if (fraction === 0) {
      result[key] = initialVal;
    } else if (typeof presetVal === 'number') {
      result[key] = typeof initialVal === 'number' ? initialVal + (presetVal - initialVal) * fraction : presetVal;
    } else if (Array.isArray(presetVal)) {
      if (!Array.isArray(initialVal)) {
        result[key] = fraction > 0 ? presetVal : initialVal;
        continue;
      }

      if (presetVal.length > 0 && presetVal[0].x !== undefined && presetVal[0].y !== undefined) {
        const xVals: number[] = [];
        let p1 = 0,
          p2 = 0;
        const len1 = initialVal.length,
          len2 = presetVal.length;

        while (p1 < len1 && p2 < len2) {
          const x1 = initialVal[p1].x,
            x2 = presetVal[p2].x;
          if (x1 < x2) {
            xVals.push(x1);
            p1++;
          } else if (x1 > x2) {
            xVals.push(x2);
            p2++;
          } else {
            xVals.push(x1);
            p1++;
            p2++;
          }
        }
        while (p1 < len1) xVals.push(initialVal[p1++].x);
        while (p2 < len2) xVals.push(presetVal[p2++].x);

        const newCurve = new Array(xVals.length);

        for (let j = 0; j < xVals.length; j++) {
          const x = xVals[j];
          const yInit = evaluateCurveY(initialVal, x);
          const yPreset = evaluateCurveY(presetVal, x);
          const yInterp = yInit + (yPreset - yInit) * fraction;

          newCurve[j] = {
            x,
            y: yInterp < 0 ? 0 : yInterp > 255 ? 255 : yInterp,
          };
        }
        result[key] = newCurve;
      } else {
        result[key] = fraction > 0 ? presetVal : initialVal;
      }
    } else if (presetVal !== null && typeof presetVal === 'object') {
      result[key] = mixAdjustments(presetVal, intensity, initialVal || {});
    } else {
      result[key] = fraction > 0 ? presetVal : initialVal;
    }
  }
  return result;
};

function PresetItemDisplay({
  preset,
  onToggleFavorite,
  previewUrl,
  isActive,
  isApplied,
  appliedPosition,
  intensity,
  onIntensityChange,
  onDragStateChange,
}: PresetItemDisplayProps) {
  const { t } = useTranslation();
  const geometryKeys = ADJUSTMENT_GROUPS.geometry.flatMap((g) => g.keys);

  const supportsMasks = preset.includeMasks ?? (preset.adjustments?.masks && preset.adjustments.masks.length > 0);
  const supportsGeometry =
    preset.includeCropTransform ?? geometryKeys.some((key) => preset.adjustments?.[key] !== undefined);
  const isTool = preset.presetType === 'tool';
  const developDefaults = useSettingsStore((state) => state.appSettings?.developDefaults);
  const defaultForLabel = useMemo(() => {
    const labels: string[] = [];
    if (developDefaults?.presetId === preset.id) labels.push(t('editor.presets.defaultForAllCameras'));
    for (const rule of developDefaults?.cameras ?? []) {
      if (rule.presetId === preset.id) {
        labels.push(t('editor.presets.defaultForCamera', { camera: cameraDisplayName(rule) }));
      }
    }
    return labels.length > 0 ? labels.join(', ') : null;
  }, [developDefaults, preset.id, t]);
  const tooltipContent = useMemo(() => {
    const features = [];
    if (supportsMasks) features.push(t('editor.presets.supports.masks'));
    if (supportsGeometry) features.push(t('editor.presets.supports.cropTransform'));

    if (features.length === 0) return undefined;
    return t('editor.presets.supports.label', { features: features.join(' + ') });
  }, [supportsMasks, supportsGeometry, t]);

  return (
    <div className={`group flex flex-col p-2 rounded-lg cursor-grabbing ${isApplied ? 'bg-primary/10 ring-1 ring-inset ring-primary/50' : 'bg-surface'}`}>
      <div className="flex items-center gap-3">
        <div
          className="w-20 h-14 bg-bg-tertiary rounded-md flex items-center justify-center shrink-0 relative overflow-hidden"
          data-tooltip={tooltipContent}
        >
          {previewUrl ? (
            <PreviewImage src={previewUrl} alt={`${preset.name} preview`} />
          ) : previewUrl === null ? (
            <ImageOff size={20} className="text-text-secondary" />
          ) : (
            <Loader2 size={20} className="animate-spin text-text-secondary" />
          )}

          {(supportsMasks || supportsGeometry) && (
            <>
              <div className="absolute top-0 right-0 w-1/2 h-1/2 bg-linear-to-bl from-black/30 via-black/0 to-transparent pointer-events-none z-0" />

              <div className="absolute top-1 right-1 bg-primary rounded-full px-1.5 py-0.5 flex items-center gap-1.5 backdrop-blur-xs shadow-xs z-10 pointer-events-none">
                {supportsMasks && <Layers size={11} className="text-white" />}
                {supportsGeometry && <Crop size={11} className="text-white" />}
              </div>
            </>
          )}
        </div>

        <div className="grow min-w-0 flex flex-col justify-center">
          <div className="flex items-center gap-1.5 min-w-0">
            <Text color={TextColors.primary} className="truncate">
              {preset.name}
            </Text>
            {defaultForLabel && (
              <span className="shrink-0 text-accent" data-tooltip={defaultForLabel}>
                <Star size={12} fill="currentColor" />
              </span>
            )}
          </div>
          {preset.description && <p className="text-xs text-text-secondary truncate">{preset.description}</p>}
        </div>
        {isApplied && (
          <span className="flex items-center gap-1 shrink-0 text-primary text-xs">
            {appliedPosition ? (
              <span
                aria-label={`Applied Style ${appliedPosition}`}
                className="rounded-full bg-primary/20 min-w-5 h-5 text-center leading-5"
              >
                {appliedPosition}
              </span>
            ) : (
              <Check size={14} aria-label={t('editor.presets.applied')} />
            )}
            {intensity !== undefined && intensity !== 100 && <span>{intensity}%</span>}
          </span>
        )}
        {(isTool || supportsMasks || supportsGeometry) && (
          <div className="flex items-center gap-1.5 shrink-0 text-text-secondary" data-tooltip={tooltipContent}>
            {isTool && <Wrench size={12} aria-label={t('editor.presets.types.tool')} />}
            {supportsMasks && <Layers size={12} />}
            {supportsGeometry && <Crop size={12} />}
          </div>
        )}
        {(onToggleFavorite || preset.favorite) && (
          <button
            type="button"
            aria-label={
              preset.favorite ? t('editor.presets.tooltips.unfavorite') : t('editor.presets.tooltips.favorite')
            }
            className={`shrink-0 self-stretch -my-1.5 -mr-2.5 px-2.5 flex items-center cursor-pointer text-text-secondary hover:text-text-primary transition-opacity ${
              preset.favorite ? '' : 'opacity-0 group-hover:opacity-100 focus-visible:opacity-100'
            }`}
            onClick={(e) => {
              e.stopPropagation();
              onToggleFavorite?.();
            }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <Star size={12} className={preset.favorite ? 'fill-current text-primary' : ''} />
          </button>
        )}
      </div>

      <AnimatePresence initial={false}>
        {isActive && onIntensityChange && (
          <motion.div
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ duration: 0.25, ease: 'easeInOut' }}
            className="w-full cursor-auto overflow-hidden"
            onClick={(e) => e.stopPropagation()}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div className="mt-2 pb-1">
              <Slider
                min={0}
                max={200}
                defaultValue={100}
                value={intensity ?? 100}
                onChange={(e) => onIntensityChange(Number(e.target.value))}
                onDragStateChange={onDragStateChange}
                label={t('editor.presets.amount')}
                step={1}
              />
            </div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

function FolderItemDisplay({ folder }: FolderProps) {
  return (
    <div className="flex items-center gap-2 p-2 rounded-lg bg-surface cursor-grabbing w-full">
      <div className="p-1">
        <FolderIcon size={18} />
      </div>
      <Text color={TextColors.primary} weight={TextWeights.medium} className="grow truncate select-none">
        {folder.name}
      </Text>
      <Text as="span" weight={TextWeights.medium} className="ml-auto pr-1">
        {folder.children?.length || 0}
      </Text>
    </div>
  );
}

function DraggablePresetItem({
  preset,
  onApply,
  onHover,
  onLeave,
  onContextMenu,
  onToggleFavorite,
  dndId,
  disabled,
  isActive,
  isApplied,
  appliedPosition,
  intensity,
  onIntensityChange,
  onDragStateChange,
}: DraggablePresetItemProps) {
  const {
    attributes,
    listeners,
    setNodeRef: setDraggableNodeRef,
    isDragging,
  } = useDraggable({
    id: dndId ?? preset.id,
    data: { type: PresetListType.Preset, preset },
    disabled,
  });

  const { setNodeRef: setDroppableNodeRef, isOver } = useDroppable({
    data: { type: PresetListType.Preset, preset },
    id: dndId ?? preset.id,
    disabled,
  });

  const setCombinedRef = useCallback(
    (node: HTMLElement | null) => {
      setDraggableNodeRef(node);
      setDroppableNodeRef(node);
    },
    [setDraggableNodeRef, setDroppableNodeRef],
  );

  const cameraModel = useEditorStore((s) => s.selectedImage?.exif?.Model);
  const unavailable = presetUnavailableReason(preset, cameraModel);
  const style = {
    borderRadius: '6px',
    opacity: isDragging || unavailable ? 0.4 : 1,
    outline: isOver ? '2px solid var(--color-primary)' : '2px solid transparent',
    outlineOffset: '-2px',
    touchAction: 'none',
  };

  return (
    <div
      title={unavailable || undefined}
      aria-disabled={!!unavailable}
      onClick={() => !unavailable && onApply(preset)}
      onKeyDown={(e) => handleActivationKey(e, () => !unavailable && onApply(preset))}
      onMouseEnter={() => !unavailable && onHover(preset)}
      onMouseLeave={onLeave}
      onContextMenu={(e) => onContextMenu(e, { preset })}
      ref={setCombinedRef}
      style={style}
    >
      <motion.div
        {...listeners}
        {...attributes}
        className="cursor-grab"
        whileTap={{ scale: isActive ? 1 : 0.98 }}
        transition={{ type: 'spring', stiffness: 400, damping: 17 }}
      >
        <PresetItemDisplay
          preset={preset}
          onToggleFavorite={onToggleFavorite}
          isActive={isActive}
          isApplied={isApplied}
          appliedPosition={appliedPosition}
          intensity={intensity}
          onIntensityChange={onIntensityChange}
          onDragStateChange={onDragStateChange}
        />
      </motion.div>
    </div>
  );
}

function DroppableFolderItem({
  folder,
  onContextMenu,
  children,
  onToggle,
  isExpanded,
  isVirtual,
}: DroppableFolderItemProps) {
  const {
    attributes,
    listeners,
    setNodeRef: setDraggableNodeRef,
    isDragging,
  } = useDraggable({
    data: { type: PresetListType.Folder, folder },
    id: folder.id,
    disabled: isVirtual,
  });

  const { setNodeRef: setDroppableNodeRef, isOver } = useDroppable({
    data: { type: PresetListType.Folder, folder },
    id: folder.id,
    disabled: isVirtual,
  });

  const style = {
    opacity: isDragging ? 0.4 : 1,
    touchAction: 'none',
  };

  const hasChildren = folder.children && folder.children.length > 0;
  const Icon = isVirtual ? Star : isExpanded ? FolderOpen : FolderIcon;

  return (
    <div
      className={`rounded-lg transition-colors ${isOver ? 'bg-surface-hover' : ''}`}
      ref={setDroppableNodeRef}
      style={style}
    >
      <div
        className={`flex items-center gap-2 p-2 rounded-lg bg-surface ${isVirtual ? 'cursor-pointer' : 'cursor-grab'}`}
        onClick={() => onToggle(folder.id)}
        onKeyDown={(e) => handleActivationKey(e, () => onToggle(folder.id))}
        onContextMenu={isVirtual ? undefined : (e) => onContextMenu(e, { folder })}
        ref={setDraggableNodeRef}
        {...listeners}
        {...attributes}
      >
        <Icon className={`m-1 shrink-0 ${isExpanded ? 'text-primary' : 'text-text-secondary'}`} size={18} />
        <Text color={TextColors.primary} weight={TextWeights.medium} className="grow truncate select-none">
          {folder.name}
        </Text>
        <Text as="span" variant={TextVariants.small} color={TextColors.secondary} className="ml-auto pr-1">
          {folder.children?.length || 0}
        </Text>
      </div>
      <AnimatePresence>
        {isExpanded && hasChildren && (
          <motion.div
            animate={{ height: 'auto', opacity: 1 }}
            className="ml-4 pl-2 border-l-[1.5px] border-border-color/50 space-y-1 overflow-hidden pt-1"
            exit={{ height: 0, opacity: 0 }}
            initial={{ height: 0, opacity: 0 }}
          >
            {children}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

function RootDroppableArea({
  children,
  onContextMenu,
}: {
  children: React.ReactNode;
  onContextMenu: (e: ReactMouseEvent<HTMLDivElement>) => void;
}) {
  const { setNodeRef, isOver } = useDroppable({ id: 'root' });

  return (
    <div
      className={`grow overflow-y-auto p-3 pr-0.5 [scrollbar-gutter:stable] space-y-1 rounded-lg transition-colors ${isOver ? 'bg-surface-hover' : ''}`}
      onContextMenu={onContextMenu}
      ref={setNodeRef}
    >
      {children}
    </div>
  );
}

export default function PresetsPanel({ onNavigateToCommunity }: PresetsPanelProps) {
  const { t } = useTranslation();
  const selectedImage = useEditorStore((s) => s.selectedImage);
  const appliedPreset = useAppliedPreset();
  const appliedStyles = appliedPreset?.stack?.entries ?? [];
  const appliedPosition = (id: string) => {
    const index = appliedStyles.findIndex((entry) => entry.presetId === id);
    return index < 0 ? undefined : index + 1;
  };
  const [appliedExpanded, setAppliedExpanded] = useState(true);
  const adjustments = useEditorStore((s) => s.adjustments);
  const editorTarget = useEditorTargetId();
  const previewKey = selectedImage ? `${selectedImage.path}#${editorTarget ?? ''}` : null;
  const installedFrame = useInstalledFrame();
  const previewSource = previewKey && installedFrame !== null ? `${previewKey}@${installedFrame}` : previewKey;
  const presetSource = usePresetSource((s) => s.source);
  const setEditor = useEditorStore((s) => s.setEditor);
  const { setAdjustments } = useEditorActions();
  const hoverPreview = useHoverPreview();

  const {
    addFolder,
    addPreset,
    configurePreset,
    deleteItem,
    duplicatePreset,
    exportPresetsToFile,
    importPresetsFromFiles,
    isLoading,
    movePreset,
    overwritePreset,
    presets,
    renameItem,
    reorderItems,
    sortAllPresetsAlphabetically,
    toggleFavorite,
  } = usePresets(presetSource ?? adjustments);
  const { showContextMenu } = useContextMenu();
  const [configureModalState, setConfigureModalState] = useState<ModalState>({ isOpen: false, preset: null });
  const [isAddFolderModalOpen, setIsAddFolderModalOpen] = useState(false);
  const [renameFolderState, setRenameFolderState] = useState<FolderState>({ isOpen: false, folder: null });
  const [expandedFolders, setExpandedFolders] = useState(new Set<string>([FAVORITES_FOLDER_ID]));
  const [previews, setPreviews] = useState<Record<string, string | null>>({});
  const previewsRef = useRef(previews);
  previewsRef.current = previews;
  const expandedFoldersRef = useRef(expandedFolders);
  expandedFoldersRef.current = expandedFolders;
  const previewQueue = useRef<Array<any>>([]);
  const isProcessingQueue = useRef(false);
  const currentImagePathRef = useRef<string | null>(selectedImage?.path || null);
  const [activeItem, setActiveItem] = useState<ActiveItem | null>(null);
  const [deletingItemId, setDeletingItemId] = useState<string | null>(null);

  const [query, setQuery] = useState('');
  const [compatibleOnly, setCompatibleOnly] = useState(false);
  const exportNewXmp = useRef(false);
  const application = usePresetApplication((state) => state.application);

  const activePresetId = application?.stack ? null : (application?.preset.id ?? null);
  const presetIntensity = application?.amount ?? 100;
  const [isActivePresetExpanded, setIsActivePresetExpanded] = useState(true);

  const activeView = useUIStore((s) => s.activeView);

  // Rows can unmount under the pointer without a mouseleave, so any of these changes ends the preview.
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

  useEffect(() => {
    if (configureModalState.isOpen || isAddFolderModalOpen || renameFolderState.isOpen) hoverPreview.show(null);
  }, [hoverPreview, configureModalState.isOpen, isAddFolderModalOpen, renameFolderState.isOpen]);

  useEffect(() => {
    const endPreview = () => hoverPreview.show(null);
    window.addEventListener('blur', endPreview);
    return () => {
      window.removeEventListener('blur', endPreview);
      hoverPreview.show(null);
    };
  }, [hoverPreview]);
  const previewKeyRef = useRef<string | null>(previewSource);

  useEffect(() => {
    if (presetSource) setConfigureModalState({ isOpen: true, preset: null });
  }, [presetSource]);

  const closeConfigureModal = () => {
    setConfigureModalState({ isOpen: false, preset: null });
    clearPresetSource();
  };

  const handleDragStateChange = useCallback(
    (isDragging: boolean) => {
      setEditor({ isSliderDragging: isDragging });
      if (!isDragging) debouncedSetHistory.flush();
    },
    [setEditor],
  );

  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: {
        distance: 10,
      },
    }),
  );

  const allItemsMap = useMemo(() => {
    const map = new Map<string, ActiveItem>();
    presets.forEach((item) => {
      if (item.preset) {
        map.set(item.preset.id, { type: PresetListType.Preset, data: item.preset });
      } else if (isFolderPresetItem(item)) {
        map.set(item.folder.id, { type: PresetListType.Folder, data: item.folder });
        item.folder.children.forEach((preset) => map.set(preset.id, { type: PresetListType.Preset, data: preset }));
      }
    });
    return map;
  }, [presets]);

  const itemParentMap = useMemo(() => {
    const map = new Map<string, string | null>();
    presets.forEach((item) => {
      if (item.preset) {
        map.set(item.preset.id, null);
      } else if (isFolderPresetItem(item)) {
        map.set(item.folder.id, null);
        item.folder.children.forEach((p) => {
          map.set(p.id, item.folder.id);
        });
      }
    });
    return map;
  }, [presets]);

  const processPreviewQueue = useCallback(async () => {
    if (isProcessingQueue.current || previewQueue.current.length === 0) {
      return;
    }

    isProcessingQueue.current = true;

    while (previewQueue.current.length > 0) {
      const itemPath = previewKeyRef.current;

      const item = previewQueue.current.shift();
      if (!item) break;
      const { preset, folderId } = item;

      if (folderId && !expandedFoldersRef.current.has(folderId)) {
        continue;
      }

      if (previewsRef.current[preset.id] !== undefined) {
        continue;
      }

      try {
        const fullPresetAdjustments = { ...INITIAL_ADJUSTMENTS, ...preset.adjustments };
        const imageData: Uint8Array = await invoke(Invokes.GeneratePresetPreview, {
          jsAdjustments: fullPresetAdjustments,
        });

        if (itemPath !== previewKeyRef.current) {
          continue;
        }

        const blob = new Blob([new Uint8Array(imageData)], { type: 'image/jpeg' });
        const url = URL.createObjectURL(blob);
        setPreviews((prev: Record<string, string | null>) => {
          const oldUrl = prev[preset.id];
          if (oldUrl && oldUrl.startsWith('blob:')) {
            URL.revokeObjectURL(oldUrl);
          }
          return { ...prev, [preset.id]: url };
        });
      } catch (error) {
        const errStr = String(error);
        if (errStr.includes('No original image loaded') || errStr.includes('cancelled')) {
          if (itemPath !== previewKeyRef.current) {
            continue;
          }
          previewQueue.current = [];
          break;
        }

        console.error(`Failed to generate preview for preset ${preset.name}:`, error);
        if (itemPath === previewKeyRef.current) {
          setPreviews((prev: Record<string, string | null>) => ({ ...prev, [preset.id]: null }));
        }
      }
    }

    isProcessingQueue.current = false;
  }, []);

  const enqueuePreviews = useCallback(
    (presetsToGenerate: Array<UserPreset>, folderId: string | null = null) => {
      const newItems = presetsToGenerate
        .filter((p: any) => previewsRef.current[p?.id] === undefined)
        .map((p: UserPreset) => ({ preset: p, folderId }));
      if (newItems.length > 0) {
        previewQueue.current.push(...newItems);
        processPreviewQueue();
      }
    },
    [processPreviewQueue],
  );

  const toggleFolder = (folderId: string) => {
    setExpandedFolders((prev: Set<string>) => {
      const newSet = new Set(prev);
      if (newSet.has(folderId)) {
        newSet.delete(folderId);
      } else {
        newSet.add(folderId);
      }
      return newSet;
    });
  };

  const handleRemoveStyle = (id: string) => {
    hoverPreview.show(null);
    debouncedSetHistory.flush();
    try {
      const plan = prepareStyleRemoval(id);
      commitPresetApplication(plan, (next) => setAdjustments(() => next, plan.application.label));
      debouncedSetHistory.flush();
    } catch (error) {
      toast.info(String(error instanceof Error ? error.message : error));
    }
  };

  const generateSinglePreview = useCallback(
    async (preset: Preset) => {
      if (!selectedImage?.isReady || !preset) {
        return;
      }

      const pathAtStart = previewKeyRef.current;

      try {
        const fullPresetAdjustments: any = { ...INITIAL_ADJUSTMENTS, ...preset.adjustments };
        const imageData: Uint8Array = await invoke(Invokes.GeneratePresetPreview, {
          jsAdjustments: fullPresetAdjustments,
        });

        if (pathAtStart !== previewKeyRef.current) return;

        const blob = new Blob([new Uint8Array(imageData)], { type: 'image/jpeg' });
        const url = URL.createObjectURL(blob);

        setPreviews((prev: Record<string, string | null>) => {
          const oldUrl = prev[preset.id];
          if (oldUrl && oldUrl.startsWith('blob:')) {
            URL.revokeObjectURL(oldUrl);
          }
          return { ...prev, [preset.id]: url };
        });
      } catch (error) {
        const errStr = String(error);
        if (!errStr.includes('No original image loaded') && !errStr.includes('cancelled')) {
          console.error(`Failed to generate preview for preset ${preset.name}:`, error);
          if (pathAtStart === previewKeyRef.current) {
            setPreviews((prev: Record<string, string | null>) => ({ ...prev, [preset.id]: null }));
          }
        }
      }
    },
    [selectedImage?.isReady],
  );

  const generateFolderPreviews = useCallback(
    async (folderId: string) => {
      if (!selectedImage?.isReady) {
        return;
      }

      const folder = presets.find((item: any) => item.folder && item.folder.id === folderId);
      if (!folder?.folder?.children?.length) {
        return;
      }

      const presetsToGenerate = folder.folder.children.filter((p: any) => previewsRef.current[p.id] === undefined);
      if (presetsToGenerate.length > 0) {
        enqueuePreviews(presetsToGenerate, folderId);
      }
    },
    [selectedImage?.isReady, presets, enqueuePreviews],
  );

  const generateRootPreviews = useCallback(async () => {
    if (!selectedImage?.isReady) {
      return;
    }

    const rootPresets = presets.filter((item: UserPreset) => item.preset).map((item) => item.preset);
    const presetsToGenerate: any = rootPresets.filter((p: any) => previewsRef.current[p.id] === undefined);

    if (presetsToGenerate.length > 0) {
      enqueuePreviews(presetsToGenerate);
    }
  }, [selectedImage?.isReady, presets, enqueuePreviews]);

  useEffect(() => {
    const isKeyChanged = previewSource !== previewKeyRef.current;

    if (isKeyChanged || !selectedImage?.isReady) {
      Object.values(previewsRef.current).forEach((url) => {
        if (url && url.startsWith('blob:')) {
          URL.revokeObjectURL(url);
        }
      });

      previewsRef.current = {};
      previewQueue.current = [];

      setPreviews({});

      if (isKeyChanged && previewSource) {
        previewKeyRef.current = previewSource;
      }
    }

    if (selectedImage?.isReady && presets.length > 0) {
      generateRootPreviews();
      expandedFolders.forEach((folderId: string) => {
        generateFolderPreviews(folderId);
      });
    }
  }, [
    selectedImage?.isReady,
    previewKey,
    previewSource,
    presets.length,
    generateRootPreviews,
    generateFolderPreviews,
    expandedFolders,
  ]);

  const resolvePresetAiMasks = useCallback(
    (presetMasks: Array<MaskContainer>) => {
      const path = useEditorStore.getState().selectedImage?.path;
      if (!path) return;

      debouncedSave.flush();
      invoke(Invokes.ApplyAdjustmentsToPaths, { paths: [path], adjustments: { masks: presetMasks } })
        .then(() => invoke<any>(Invokes.LoadMetadata, { path }))
        .then((meta) => {
          if (!meta?.adjustments?.masks || useEditorStore.getState().selectedImage?.path !== path) return;
          setEditor((state) => ({
            adjustments: {
              ...state.adjustments,
              masks: mergeAiMaskResults(state.adjustments.masks || [], meta.adjustments.masks),
            },
          }));
        })
        .catch((err) => console.error('Failed to resolve preset AI masks:', err));
    },
    [setEditor],
  );

  const handlePresetHover = (preset: Preset) => {
    if (
      activeItem ||
      preset.id === activePresetId ||
      appliedPosition(preset.id) ||
      presetUnavailableReason(preset, selectedImage?.exif?.Model)
    ) {
      hoverPreview.show(null);
      return;
    }
    hoverPreview.show((current) => applyPresetAdjustments(current, preset));
  };

  const handleApplyPreset = (preset: Preset) => {
    if (!selectedImage?.isReady || presetUnavailableReason(preset, selectedImage.exif?.Model)) return;
    hoverPreview.show(null);
    if (routeLookPatch(presetPatch(preset))) return;
    if (appliedPosition(preset.id)) {
      handleRemoveStyle(preset.id);
      return;
    }
    if (preset.presetType === 'tool' && activePresetId === preset.id) {
      setIsActivePresetExpanded((expanded) => !expanded);
      return;
    }
    debouncedSetHistory.flush();
    try {
      const plan = preparePresetApplication(preset, 100);
      commitPresetApplication(plan, (next) => setAdjustments(() => next, plan.application.label));
      setAppliedExpanded(true);
      setIsActivePresetExpanded(true);
      debouncedSetHistory.flush();
    } catch (error) {
      toast.info(String(error instanceof Error ? error.message : error));
    }
  };

  const handleIntensityChange = useCallback(
    (preset: Preset, intensity: number) => {
      try {
        const plan = preparePresetApplication(preset, intensity);
        commitPresetApplication(plan, (next) => setAdjustments(() => next, plan.application.label));
      } catch (error) {
        toast.info(String(error instanceof Error ? error.message : error));
      }
    },
    [setAdjustments],
  );

  const handleSaveConfiguredPreset = async (
    name: string,
    includeMasks: boolean,
    includeCropTransform: boolean,
    presetType: 'tool' | 'style',
  ) => {
    if (configureModalState.preset) {
      configurePreset(configureModalState.preset.id, name, includeMasks, includeCropTransform, presetType);
    } else {
      const preset = await addPreset(name, null, includeMasks, includeCropTransform, presetType);
      if (!preset) return;
      if (exportNewXmp.current) {
        exportNewXmp.current = false;
        await handleExportXmp(preset);
      }
    }
    closeConfigureModal();
  };

  const handleAddFolder = (name: string) => {
    addFolder(name);
    setIsAddFolderModalOpen(false);
  };

  const handleRenameFolderSave = (newName: string) => {
    if (renameFolderState.folder) {
      renameItem(renameFolderState.folder.id, newName);
    }
    setRenameFolderState({ isOpen: false, folder: null });
  };

  const handleDeleteItem = (id: string | null, isFolder = false) => {
    setDeletingItemId(id);
    if (!id) {
      return;
    }

    setTimeout(() => {
      deleteItem(id);
      if (isFolder) {
        setExpandedFolders((prev: Set<string>) => {
          const newSet = new Set(prev);
          newSet.delete(id);
          return newSet;
        });
      }
    }, 300);
  };

  const handleDragStart = (event: DragStartEvent) => {
    hoverPreview.show(null);
  };

  const handleDragEnd = (event: DragEndEvent) => {
    const { active, over } = event;
    setActiveItem(null);

    const activeId = String(active.id);
    const activeParentId = itemParentMap.get(activeId);
    const activeType = active.data.current?.type;

    if (!over) {
      if (activeParentId !== null) {
        movePreset(activeId, null, null);
      }
      return;
    }

    if (active.id === over.id) {
      return;
    }

    const overId = String(over.id);
    const overParentId = itemParentMap.get(overId);
    const overType = over.data.current?.type;

    const targetFolderId = overType === PresetListType.Folder ? overId : overParentId;

    if (activeType === PresetListType.Folder) {
      if (targetFolderId && targetFolderId !== activeId) {
        reorderItems(activeId, targetFolderId);
      }
      return;
    }

    if (activeType === PresetListType.Preset && targetFolderId) {
      if (activeParentId !== targetFolderId) {
        movePreset(activeId, targetFolderId);
        setExpandedFolders((prev: Set<string>) => new Set(prev).add(targetFolderId));
      } else {
        reorderItems(activeId, overId);
      }
      return;
    }

    if (activeParentId !== null && !targetFolderId) {
      movePreset(activeId, null, overId);
      return;
    }

    if (activeParentId === null && !targetFolderId) {
      reorderItems(activeId, overId);
      return;
    }
  };

  const handleImportPresets = async () => {
    try {
      const isAndroid = useSettingsStore.getState().osPlatform === 'android';
      const selectedPaths = await openDialog({
        filters: isAndroid
          ? []
          : [
              { name: t('editor.presets.dialog.allPresetFiles'), extensions: ['rrpreset', 'xmp', 'lrtemplate'] },
              { name: t('editor.presets.dialog.rapidRawPreset'), extensions: ['rrpreset'] },
              { name: t('editor.presets.dialog.legacyPreset'), extensions: ['xmp', 'lrtemplate'] },
            ],
        multiple: true,
        title: t('editor.presets.dialog.importPresetsTitle'),
      });

      if (!selectedPaths) {
        return;
      }

      const paths = Array.isArray(selectedPaths) ? selectedPaths : [selectedPaths];
      if (paths.length === 0) {
        return;
      }

      const { failures, warnings } = await importPresetsFromFiles(paths);

      failures.forEach((failure: PresetImportFailure) => {
        console.error(`Failed to import ${failure.fileName}: ${failure.error}`);
        toast.error(t('editor.presets.toasts.importFailed', { fileName: failure.fileName, error: failure.error }));
      });
      warnings.forEach((warning: PresetImportWarning) => console.warn(`${warning.fileName}: ${warning.message}`));
    } catch (error) {
      console.error('Failed to import presets:', error);
    }
  };

  const handleExport = async (item: UserPreset) => {
    const isFolder = !!item.folder;
    const name = isFolder ? item.folder?.name : item.preset?.name;
    const itemsToExport = [item];

    try {
      const filePath = await saveDialog({
        defaultPath: `${name}.rrpreset`.replace(/[<>:"/\\|?*]/g, '_'),
        filters: [{ name: t('editor.presets.dialog.presetFile'), extensions: ['rrpreset'] }],
        title: t('editor.presets.dialog.exportTitle', {
          type: isFolder ? t('editor.presets.types.folder') : t('editor.presets.types.preset'),
        }),
      });

      if (filePath) {
        await exportPresetsToFile(itemsToExport, filePath);
      }
    } catch (error) {
      console.error(`Failed to export ${isFolder ? PresetListType.Folder : PresetListType.Preset}:`, error);
    }
  };

  const handleExportXmp = async (preset: Preset) => {
    try {
      const filePath = await saveDialog({
        defaultPath: `${preset.name.replace(/[<>:"/\\|?*]/g, '_')}.xmp`,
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
    if (!presetCreationRequested || activeView !== 'editor' || !selectedImage?.isReady) return;
    hoverPreview.show(null);
    exportNewXmp.current = true;
    setConfigureModalState({ isOpen: true, preset: null });
    useUIStore.getState().setUI({ presetCreationRequested: false });
  }, [presetCreationRequested, activeView, selectedImage?.isReady]);

  const handleExportAllPresets = async () => {
    if (presets.length === 0) {
      return;
    }
    try {
      const filePath = await saveDialog({
        defaultPath: 'all_presets.rrpreset',
        filters: [{ name: t('editor.presets.dialog.presetFile'), extensions: ['rrpreset'] }],
        title: t('editor.presets.dialog.exportAllTitle'),
      });

      if (filePath) {
        await exportPresetsToFile(presets, filePath);
      }
    } catch (error) {
      console.error('Failed to export all presets:', error);
    }
  };

  const defaultPresetOptions = (presetId: string | undefined): Option[] => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (!presetId || !appSettings) return [];
    const developDefaults: DevelopDefaultsSettings = appSettings.developDefaults ?? {};
    const saveDefaults = (patch: Partial<DevelopDefaultsSettings>) =>
      handleSettingsChange({ ...appSettings, developDefaults: { ...developDefaults, ...patch } });

    const isAllCamerasDefault = developDefaults.presetId === presetId;
    const options: Option[] = [
      {
        icon: Star,
        label: isAllCamerasDefault
          ? t('editor.presets.menu.unsetDefaultAllCameras')
          : t('editor.presets.menu.setDefaultAllCameras'),
        onClick: () => saveDefaults({ presetId: isAllCamerasDefault ? null : presetId }),
      },
    ];

    const camera = useEditorStore.getState().imageDefaults?.camera;
    if (camera) {
      const rules = developDefaults.cameras ?? [];
      const ruleIndex = rules.findIndex((rule) => isSameCamera(rule, camera));
      const rule: CameraDefaults | undefined = rules[ruleIndex];
      const isCameraDefault = rule?.presetId === presetId;
      const name = cameraDisplayName(camera);
      options.push({
        icon: CameraIcon,
        label: isCameraDefault
          ? t('editor.presets.menu.unsetDefaultForCamera', { camera: name })
          : t('editor.presets.menu.setDefaultForCamera', { camera: name }),
        onClick: () => {
          let cameras: CameraDefaults[];
          if (!rule) {
            cameras = [...rules, { ...camera, presetId }];
          } else if (isCameraDefault) {
            cameras = rules.filter((_, i) => i !== ruleIndex);
          } else {
            cameras = rules.map((r, i) => (i === ruleIndex ? { ...r, presetId } : r));
          }
          saveDefaults({ cameras });
        },
      });
    }
    return options;
  };

const handleContextMenu = (event: ReactMouseEvent, item: UserPreset) => {
    event.preventDefault();
    hoverPreview.show(null);
    event.stopPropagation();

    const isFolder = !!item.folder;
    const data = isFolder ? item.folder : item.preset;

    let options: Array<MenuEntry>;
    if (isFolder) {
      options = [
        {
          icon: Edit,
          label: t('editor.presets.menu.renameFolder'),
          onClick: () => {
            if (isFolderPresetItem(item)) setRenameFolderState({ isOpen: true, folder: item.folder });
          },
        },
        {
          icon: FileDown,
          label: t('editor.presets.menu.exportFolder'),
          onClick: () => handleExport(item),
        },
        { type: OPTION_SEPARATOR },
        {
          icon: Trash2,
          isDestructive: true,
          label: t('editor.presets.menu.deleteFolder'),
          onClick: () => handleDeleteItem(data?.id ?? null, true),
        },
      ];
    } else {
      options = [
        {
          projectOnly: true,
          icon: Layers2,
          label: t('video.presets.applyToSelection'),
          onClick: () => routeSelectionLook(presetPatch(data as Preset)),
        },
        { projectOnly: true, type: OPTION_SEPARATOR },
        {
          icon: Save,
          label: t('editor.presets.menu.overwrite'),
          onClick: async () => {
            const updated = overwritePreset(data?.id ?? null);
            if (updated) {
              await generateSinglePreview(updated);
            }
          },
        },
        {
          icon: Settings2,
          label: t('editor.presets.menu.configurePreset'),
          onClick: () => setConfigureModalState({ isOpen: true, preset: (data as Preset) ?? null }),
        },
        { type: OPTION_SEPARATOR },
        ...defaultPresetOptions(data?.id),
        { type: OPTION_SEPARATOR },
        {
          icon: CopyPlus,
          label: t('editor.presets.menu.duplicatePreset'),
          onClick: async () => {
            const duplicated = duplicatePreset(data?.id ?? null);
            if (duplicated) {
              await generateSinglePreview(duplicated);
            }
          },
        },
        {
          icon: FileDown,
          label: t('editor.presets.menu.exportPreset'),
          onClick: () => handleExport(item),
        },
        { label: t('editor.presets.lightroomXmp'), onClick: () => item.preset && handleExportXmp(item.preset) },
        { type: OPTION_SEPARATOR },
        {
          icon: Trash2,
          isDestructive: true,
          label: t('editor.presets.menu.deletePreset'),
          onClick: () => handleDeleteItem(data?.id ?? null, false),
        },
      ];
    }

    showContextMenu(event.clientX, event.clientY, editorMenu(options));
  };

    const handleBackgroundContextMenu = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)) {
      return;
    }
    event.preventDefault();
    hoverPreview.show(null);
    const options = [
      {
        icon: Plus,
        label: t('editor.presets.menu.newPreset'),
        onClick: () => setConfigureModalState({ isOpen: true, preset: null }),
      },
      {
        icon: FolderPlus,
        label: t('editor.presets.menu.newFolder'),
        onClick: () => setIsAddFolderModalOpen(true),
      },
      { type: OPTION_SEPARATOR },
      {
        disabled: presets.length === 0,
        icon: SortAsc,
        label: t('editor.presets.menu.sortAll'),
        onClick: sortAllPresetsAlphabetically,
      },
    ];
    showContextMenu(event.clientX, event.clientY, options);
  };

  const visiblePresets = useMemo(
    () => filterPresetLibrary(presets, query, compatibleOnly, selectedImage?.exif?.Model),
    [presets, query, compatibleOnly, selectedImage?.exif?.Model],
  );
  const folders = useMemo(() => visiblePresets.filter(isFolderPresetItem), [visiblePresets]);
  const rootPresets = useMemo(() => visiblePresets.filter(isUserPresetItem), [visiblePresets]);
  const favoritesFolder = useMemo(
    () => ({
      id: FAVORITES_FOLDER_ID,
      name: t('editor.presets.favorites'),
      children: visiblePresets
        .flatMap((item: UserPreset) => (item.folder ? item.folder.children : item.preset ? [item.preset] : []))
        .filter((p: Preset) => p.favorite && p.id !== deletingItemId),
    }),
    [visiblePresets, deletingItemId, t],
  );

  return (
    <DndContext id="presets-panel-dnd" sensors={sensors} onDragStart={handleDragStart} onDragEnd={handleDragEnd}>
      <div className="flex flex-col h-full">
        <PanelHeader title={t('editor.presets.title')}>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            onClick={onNavigateToCommunity}
            data-tooltip={t('editor.presets.tooltips.explore')}
          >
            <Users size={18} />
          </button>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={isLoading}
            onClick={handleImportPresets}
            data-tooltip={t('editor.presets.tooltips.import')}
          >
            <FileUp size={18} />
          </button>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={presets.length === 0 || isLoading}
            onClick={handleExportAllPresets}
            data-tooltip={t('editor.presets.tooltips.export')}
          >
            <FileDown size={18} />
          </button>
          <button
            className="px-2 py-1 rounded hover:bg-surface text-xs"
            disabled={!selectedImage?.isReady || isLoading}
            data-tooltip={t('editor.presets.newXmp')}
            onClick={() => {
              exportNewXmp.current = true;
              setConfigureModalState({ isOpen: true, preset: null });
            }}
          >
            XMP
          </button>
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={isLoading}
            onClick={() => {
              exportNewXmp.current = false;
              setConfigureModalState({ isOpen: true, preset: null });
            }}
            data-tooltip={t('editor.presets.tooltips.saveNew')}
          >
            <Plus size={18} />
          </button>
        </PanelHeader>

        <div className="px-3 py-2 space-y-2">
          <input
            aria-label={t('editor.presets.search')}
            placeholder={t('editor.presets.search')}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            className="w-full rounded bg-surface px-2 py-1 text-sm"
          />
          <label className="flex items-center gap-2 text-xs">
            <input type="checkbox" checked={compatibleOnly} onChange={(e) => setCompatibleOnly(e.target.checked)} />
            {t('editor.presets.compatibleOnly')}
          </label>
        </div>
        {appliedStyles.length > 0 && (
          <section
            aria-label="Applied Styles"
            className="mx-3 mb-2 rounded-lg border border-border-color bg-surface shrink-0 max-h-[45%] overflow-y-auto"
          >
            <button
              type="button"
              className="flex items-center gap-2 w-full p-2 text-left"
              aria-expanded={appliedExpanded}
              onClick={() => setAppliedExpanded((expanded) => !expanded)}
            >
              {appliedExpanded ? <FolderOpen size={18} /> : <FolderIcon size={18} />}
              <span className="grow font-medium">{t('editor.presets.appliedFolder')}</span>
              <span>{appliedStyles.length}/3</span>
            </button>
            {appliedExpanded && (
              <div className="pl-3 pr-2 pb-2 space-y-2">
                {appliedStyles.map((entry, index) => (
                  <div key={entry.presetId} data-applied-style={entry.presetId} className="rounded-md bg-card p-2">
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        className="flex items-center gap-2 grow min-w-0 text-left"
                        aria-label={`Remove Style ${index + 1}: ${entry.name}`}
                        onClick={() => handleRemoveStyle(entry.presetId)}
                      >
                        <span className="shrink-0 rounded-full bg-primary/20 min-w-5 h-5 text-center leading-5 text-primary">
                          {index + 1}
                        </span>
                        <span className="truncate">{entry.name}</span>
                      </button>
                      <button
                        type="button"
                        aria-label={`Remove ${entry.name}`}
                        className="shrink-0 p-1"
                        onClick={() => handleRemoveStyle(entry.presetId)}
                      >
                        <X size={14} />
                      </button>
                    </div>
                    {entry.bakedIn ? (
                      <p className="text-xs text-text-secondary mt-1">{t('editor.presets.bakedInNotice')}</p>
                    ) : (
                      <Slider
                        min={0}
                        max={200}
                        step={1}
                        defaultValue={100}
                        value={entry.amount}
                        label={t('editor.presets.amount')}
                        onChange={(event) =>
                          handleIntensityChange(
                            {
                              id: entry.presetId,
                              name: entry.name,
                              adjustments: entry.adjustments,
                              presetType: 'style',
                            },
                            Number(event.target.value),
                          )
                        }
                        onDragStateChange={handleDragStateChange}
                      />
                    )}
                  </div>
                ))}
              </div>
            )}
          </section>
        )}
        <RootDroppableArea onContextMenu={handleBackgroundContextMenu}>
          {isLoading && presets.length === 0 ? (
            <Text
              as="div"
              variant={TextVariants.heading}
              color={TextColors.secondary}
              weight={TextWeights.normal}
              className="text-center mt-4"
            >
              <Loader2 size={14} className="animate-spin inline-block mr-2" /> {t('editor.presets.status.loading')}
            </Text>
          ) : !isLoading && presets.length === 0 ? (
            <div className="text-center text-text-secondary flex flex-col items-center gap-4 pt-4">
              <Text className="max-w-xs">{t('editor.presets.status.empty')}</Text>
              <Button variant="secondary" onClick={onNavigateToCommunity}>
                <Users size={16} className="mr-2" />
                {t('editor.presets.status.getCommunity')}
              </Button>
            </div>
          ) : (
            <>
              {favoritesFolder.children.length > 0 && (
                <DroppableFolderItem
                  folder={favoritesFolder}
                  isExpanded={expandedFolders.has(FAVORITES_FOLDER_ID)}
                  isVirtual
                  onContextMenu={handleContextMenu}
                  onToggle={toggleFolder}
                >
                  {favoritesFolder.children.map((preset: Preset) => (
                    <DraggablePresetItem
                      key={preset.id}
                      dndId={`${FAVORITES_FOLDER_ID}:${preset.id}`}
                      disabled
                      onApply={handleApplyPreset}
                      onHover={handlePresetHover}
                      onLeave={hoverPreview.leave}
                      onContextMenu={(e) => handleContextMenu(e, { preset })}
                      onToggleFavorite={() => toggleFavorite(preset.id)}
                      preset={preset}
                      previewUrl={previews[preset.id]}
                      isActive={preset.id === activePresetId && isActivePresetExpanded}
                      isApplied={!!appliedPosition(preset.id) || preset.id === appliedPreset?.id}
                      appliedPosition={appliedPosition(preset.id)}
                      intensity={
                        appliedStyles.find((entry) => entry.presetId === preset.id)?.amount ??
                        (preset.id === activePresetId
                          ? presetIntensity
                          : preset.id === appliedPreset?.id
                            ? appliedPreset.amount
                            : 100)
                      }
                      onIntensityChange={(val) => handleIntensityChange(preset, val)}
                      onDragStateChange={handleDragStateChange}
                    />
                  ))}
                </DroppableFolderItem>
              )}
              <AnimatePresence>
                {folders
                  .filter((item: UserPreset) => item.folder?.id !== deletingItemId)
                  .map((item: FolderPresetItem, index: number) => (
                    <motion.div
                      animate="visible"
                      custom={index}
                      exit="exit"
                      initial="hidden"
                      key={item.folder?.id}
                      layout="position"
                      variants={itemVariants}
                    >
                      <DroppableFolderItem
                        folder={item.folder}
                        isExpanded={!!query.trim() || (item.folder?.id ? expandedFolders.has(item.folder?.id) : false)}
                        onContextMenu={(e) => handleContextMenu(e, item)}
                        onToggle={toggleFolder}
                      >
                        <AnimatePresence>
                          {item.folder?.children
                            .filter((preset: Preset) => preset.id !== deletingItemId)
                            .map((preset: Preset) => (
                              <motion.div
                                exit={{ opacity: 0, x: -15, transition: { duration: 0.2 } }}
                                key={preset.id}
                                layout="position"
                              >
                                <DraggablePresetItem
                                  onApply={handleApplyPreset}
                                  onHover={handlePresetHover}
                                  onLeave={hoverPreview.leave}
                                  onContextMenu={(e) => handleContextMenu(e, { preset })}
                                  onToggleFavorite={() => toggleFavorite(preset.id)}
                                  preset={preset}
                                  previewUrl={previews[preset.id]}
                                  isActive={preset.id === activePresetId && isActivePresetExpanded}
                                  isApplied={!!appliedPosition(preset.id) || preset.id === appliedPreset?.id}
                                  appliedPosition={appliedPosition(preset.id)}
                                  intensity={
                                    appliedStyles.find((entry) => entry.presetId === preset.id)?.amount ??
                                    (preset.id === activePresetId
                                      ? presetIntensity
                                      : preset.id === appliedPreset?.id
                                        ? appliedPreset.amount
                                        : 100)
                                  }
                                  onIntensityChange={(val) => handleIntensityChange(preset, val)}
                                  onDragStateChange={handleDragStateChange}
                                />
                              </motion.div>
                            ))}
                        </AnimatePresence>
                      </DroppableFolderItem>
                    </motion.div>
                  ))}
              </AnimatePresence>
              <AnimatePresence>
                {rootPresets
                  .filter((item: UserPreset) => item.preset?.id !== deletingItemId)
                  .map((item: UserPresetItem, index: number) => (
                    <motion.div
                      animate="visible"
                      custom={folders.length + index}
                      exit="exit"
                      initial="hidden"
                      key={item.preset?.id}
                      layout="position"
                      variants={itemVariants}
                    >
                      <DraggablePresetItem
                        onApply={handleApplyPreset}
                        onHover={handlePresetHover}
                        onLeave={hoverPreview.leave}
                        onContextMenu={(e) => handleContextMenu(e, item)}
                        onToggleFavorite={() => item.preset && toggleFavorite(item.preset.id)}
                        preset={item.preset}
                        previewUrl={item.preset?.id ? previews[item.preset.id] : undefined}
                        isActive={item.preset?.id === activePresetId && isActivePresetExpanded}
                        isApplied={!!appliedPosition(item.preset.id) || item.preset?.id === appliedPreset?.id}
                        appliedPosition={appliedPosition(item.preset.id)}
                        intensity={
                          appliedStyles.find((entry) => entry.presetId === item.preset.id)?.amount ??
                          (item.preset.id === activePresetId
                            ? presetIntensity
                            : item.preset.id === appliedPreset?.id
                              ? appliedPreset.amount
                              : 100)
                        }
                        onIntensityChange={(val) => handleIntensityChange(item.preset as Preset, val)}
                      />
                    </motion.div>
                  ))}
              </AnimatePresence>
            </>
          )}
        </RootDroppableArea>

        <ConfigurePresetModal
          isOpen={configureModalState.isOpen}
          initialPreset={configureModalState.preset}
          onClose={closeConfigureModal}
          onSave={handleSaveConfiguredPreset}
        />
        <CreateFolderModal
          isOpen={isAddFolderModalOpen}
          onClose={() => setIsAddFolderModalOpen(false)}
          onSave={handleAddFolder}
        />
        <RenameFolderModal
          currentName={renameFolderState.folder?.name ?? ''}
          isOpen={renameFolderState.isOpen}
          onClose={() => setRenameFolderState({ isOpen: false, folder: null })}
          onSave={handleRenameFolderSave}
        />
      </div>
      <DragOverlay>
        {activeItem ? (
          activeItem.type === 'preset' ? (
            <PresetItemDisplay preset={activeItem.data} previewUrl={previews[activeItem.data.id]} />
          ) : (
            <FolderItemDisplay folder={activeItem.data} />
          )
        ) : null}
      </DragOverlay>
    </DndContext>
  );
}
