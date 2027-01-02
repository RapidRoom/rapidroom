import { useState, useEffect, useCallback, useMemo, useRef } from 'react';
import { toast } from 'react-toastify';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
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
  Info,
  Check,
  Camera as CameraIcon,
} from 'lucide-react';
import { motion, AnimatePresence, useIsPresent } from 'framer-motion';
import { PresetListFolderContents, usePresetListKeyboard } from './PresetListKeyboard';
import CreatePresetFromEditModal from './CreatePresetFromEditModal';
import ConfigurePresetModal from '../../modals/ConfigurePresetModal';
import CreateFolderModal from '../../modals/CreateFolderModal';
import RenameFolderModal from '../../modals/RenameFolderModal';
import Button from '../../ui/Button';
import Text from '../../ui/Text';
import PanelHeader from '../../ui/PanelHeader';
import Slider from '../../ui/Slider';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { Adjustments, ADJUSTMENT_GROUPS } from '../../../utils/adjustments';
import { hasAiSubMasks, stripAiMaskResults } from '../../../utils/maskUtils';
import { cameraDisplayName, isSameCamera } from '../../../utils/developDefaults';
import { useSettingsStore } from '../../../store/useSettingsStore';
import type { CameraDefaults, DevelopDefaultsSettings } from '../../../types/settings';
import { OPTION_SEPARATOR, type Option } from '../../../types/ui';
import { Preset } from '../../../types/editor';
import type { Folder } from '../../../types/library';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { debouncedSetHistory, useEditorActions, useHoverPreview } from '../../../hooks/useEditorActions';
import {
  usePresetApplication,
  preparePresetApplication,
  commitPresetApplication,
  previewPreset,
} from '../../../utils/presetApplication';
import {
  applyRapidRoomPhotoPreset,
  rapidRoomPresetRowState,
  removeRapidRoomStyle,
  useRapidRoomAppliedPresets,
  useRapidRoomDelayedHoverPreview,
  useRapidRoomPresetPreviewReset,
  useRapidRoomPresetXmp,
  useRapidRoomRecentPresets,
} from '../../../hooks/useRapidRoomPresets';
import {
  RapidRoomAppliedStyles,
  RapidRoomNewXmpButton,
  RapidRoomPresetFilters,
  RapidRoomRecentPresetsFolder,
} from './RapidRoomPresetParts';
import { favoritePresets } from '../../../utils/rapidroom/presetShortcuts';
import { savePresetDialog } from '../../../utils/rapidroom/presetFolder';
import { recordRecentPreset } from '../../../utils/rapidroom/recentPresets';
import { forPhoto } from '../../../utils/rapidroom/lightroomNumbers';
import { withEyes } from '../../../utils/rapidroom/sectionEyes';
import { presetUnavailableReason, filterPresetLibrary } from '../../../utils/presetBrowser';
import { presetHint, presetImportMessage, presetLeftOutText } from '../../../utils/rapidroom/presetLeftOut';
import {
  MenuEntry,
  clearPresetSource,
  editorMenu,
  routeLookPatch,
  routeSelectionLook,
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
  hasMouseMoved(event: ReactMouseEvent): boolean;
  onLeave(): void;
  onContextMenu(event: ReactMouseEvent, item: UserPreset): void;
  onToggleFavorite(): void;
  preset: Preset;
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

const presetPatch = (preset: Preset): Partial<Adjustments> => {
  const presetMasks = preset.adjustments.masks || [];
  return {
    ...withEyes(forPhoto(preset.adjustments, null)),
    ...(hasAiSubMasks(presetMasks) ? { masks: stripAiMaskResults(presetMasks) } : {}),
  };
};

function PresetItemDisplay({
  preset,
  onToggleFavorite,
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
  const leftOutText = presetLeftOutText(preset);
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
    <div
      className={`group flex flex-col p-2 rounded-lg cursor-grabbing ${isApplied ? 'bg-primary/10 ring-1 ring-inset ring-primary/50' : 'bg-surface'}`}
    >
      <div className="flex items-center gap-3">
        <div
          className="w-20 h-14 bg-bg-tertiary rounded-md flex items-center justify-center shrink-0 relative overflow-hidden"
          data-tooltip={tooltipContent}
        >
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
            {leftOutText && !preset.unavailableReason && (
              <Info size={12} role="img" aria-label={leftOutText} className="shrink-0 text-text-secondary" />
            )}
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
  hasMouseMoved,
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

  const present = useIsPresent();
  const camera = useEditorStore((s) => s.selectedImage?.exif);
  const unavailable = presetUnavailableReason(preset, camera);
  const style = {
    borderRadius: '6px',
    opacity: isDragging || unavailable ? 0.4 : 1,
    outline: isOver ? '2px solid var(--color-primary)' : '2px solid transparent',
    outlineOffset: '-2px',
    touchAction: 'none',
  };
  const hoverStarted = useRef(false);
  const hoverAfterMovement = (event: ReactMouseEvent) => {
    if (unavailable || hoverStarted.current || !hasMouseMoved(event)) return;
    hoverStarted.current = true;
    onHover(preset);
  };

  return (
    <div
      title={unavailable ?? presetHint(preset) ?? undefined}
      inert={!present}
      onClick={() => !unavailable && onApply(preset)}
      onMouseEnter={hoverAfterMovement}
      onMouseMove={hoverAfterMovement}
      onMouseLeave={() => {
        hoverStarted.current = false;
        onLeave();
      }}
      onContextMenu={(e) => onContextMenu(e, { preset })}
      ref={setCombinedRef}
      style={style}
    >
      <motion.div
        {...listeners}
        {...attributes}
        data-preset-list-row
        aria-disabled={!!unavailable}
        tabIndex={unavailable ? -1 : 0}
        onFocus={(event) => {
          if (event.target === event.currentTarget && !unavailable) onHover(preset);
        }}
        onBlur={(event) => {
          if (event.target === event.currentTarget) onLeave();
        }}
        className="cursor-grab rounded-md focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary"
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
  const present = useIsPresent();

  return (
    <div
      className={`rounded-lg transition-colors ${isOver ? 'bg-surface-hover' : ''}`}
      ref={setDroppableNodeRef}
      inert={!present}
      style={style}
    >
      <div
        className={`flex items-center gap-2 p-2 rounded-lg bg-surface focus-visible:outline-2 focus-visible:outline-primary ${isVirtual ? 'cursor-pointer' : 'cursor-grab'}`}
        onClick={() => onToggle(folder.id)}
        onContextMenu={isVirtual ? undefined : (e) => onContextMenu(e, { folder })}
        ref={setDraggableNodeRef}
        {...listeners}
        {...attributes}
        data-preset-list-row
        aria-expanded={hasChildren ? isExpanded : undefined}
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
        {isExpanded && hasChildren && <PresetListFolderContents>{children}</PresetListFolderContents>}
      </AnimatePresence>
    </div>
  );
}

function RootDroppableArea({
  children,
  onContextMenu,
  clearPreview,
  dragging,
}: {
  children: React.ReactNode;
  onContextMenu: (e: ReactMouseEvent<HTMLDivElement>) => void;
  clearPreview(): void;
  dragging: boolean;
}) {
  const { setNodeRef, isOver } = useDroppable({ id: 'root' });
  const keyboard = usePresetListKeyboard(clearPreview, dragging);

  return (
    <div
      className={`grow overflow-y-auto p-3 pr-0.5 [scrollbar-gutter:stable] space-y-1 rounded-lg transition-colors ${isOver ? 'bg-surface-hover' : ''}`}
      onContextMenu={onContextMenu}
      {...keyboard}
      ref={setNodeRef}
    >
      {children}
    </div>
  );
}

export default function PresetsPanel({ onNavigateToCommunity }: PresetsPanelProps) {
  const { t } = useTranslation();
  const lastMousePosition = useRef<{ clientX: number; clientY: number } | null>(null);
  useEffect(() => {
    const rememberMousePosition = (event: MouseEvent) => {
      lastMousePosition.current = { clientX: event.clientX, clientY: event.clientY };
    };
    window.addEventListener('mousemove', rememberMousePosition);
    return () => window.removeEventListener('mousemove', rememberMousePosition);
  }, []);
  const hasMouseMoved = useCallback((event: ReactMouseEvent) => {
    const last = lastMousePosition.current;
    return !last || last.clientX !== event.clientX || last.clientY !== event.clientY;
  }, []);
  const selectedImage = useEditorStore((s) => s.selectedImage);
  const applied = useRapidRoomAppliedPresets();
  const { appliedStyles, appliedPosition, appliedExpanded, setAppliedExpanded } = applied;
  const adjustments = useEditorStore((s) => s.adjustments);
  const presetSource = usePresetSource((s) => s.source);
  const setEditor = useEditorStore((s) => s.setEditor);
  const { setAdjustments } = useEditorActions();
  const hoverPreview = useRapidRoomDelayedHoverPreview(useHoverPreview());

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
  const [createPresetMode, setCreatePresetMode] = useState<'catalog' | 'xmp' | null>(null);
  const [isAddFolderModalOpen, setIsAddFolderModalOpen] = useState(false);
  const [renameFolderState, setRenameFolderState] = useState<FolderState>({ isOpen: false, folder: null });
  const [expandedFolders, setExpandedFolders] = useState(new Set<string>([FAVORITES_FOLDER_ID]));
  const [activeItem, setActiveItem] = useState<ActiveItem | null>(null);
  const [deletingItemId, setDeletingItemId] = useState<string | null>(null);

  const [query, setQuery] = useState('');
  const [compatibleOnly, setCompatibleOnly] = useState(false);
  const application = usePresetApplication((state) => state.application);

  const activePresetId = application?.stack ? null : (application?.preset.id ?? null);
  const presetIntensity = application?.amount ?? 100;
  const [isActivePresetExpanded, setIsActivePresetExpanded] = useState(true);
  const presetRowState = rapidRoomPresetRowState(applied, activePresetId, presetIntensity, isActivePresetExpanded);

  const activeView = useUIStore((s) => s.activeView);

  useRapidRoomPresetPreviewReset(hoverPreview, {
    adjustments,
    activeView,
    presets,
    query,
    compatibleOnly,
    selectedImage,
    modalsOpen: [
      configureModalState.isOpen || createPresetMode !== null,
      isAddFolderModalOpen,
      renameFolderState.isOpen,
    ],
  });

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

  const handleRemoveStyle = (id: string) => removeRapidRoomStyle(id, hoverPreview, setAdjustments);

  const handlePresetHover = (preset: Preset) => {
    if (
      activeItem ||
      preset.id === activePresetId ||
      appliedPosition(preset.id) ||
      presetUnavailableReason(preset, selectedImage?.exif)
    ) {
      hoverPreview.show(null);
      return;
    }
    hoverPreview.show((current) => {
      const next = previewPreset(preset, current);
      return preset.adjustments.masks && hasAiSubMasks(next.masks)
        ? { ...next, masks: stripAiMaskResults(next.masks) }
        : next;
    });
  };

  const handleApplyPreset = (preset: Preset) => {
    if (!selectedImage?.isReady || presetUnavailableReason(preset, selectedImage.exif)) return;
    hoverPreview.show(null);
    if (routeLookPatch(presetPatch(preset))) {
      recordRecentPreset(preset.id);
      return;
    }
    if (appliedPosition(preset.id)) {
      handleRemoveStyle(preset.id);
      return;
    }
    if (preset.presetType === 'tool' && activePresetId === preset.id) {
      setIsActivePresetExpanded((expanded) => !expanded);
      return;
    }
    if (applyRapidRoomPhotoPreset(preset, setAdjustments)) {
      setAppliedExpanded(true);
      setIsActivePresetExpanded(true);
    }
  };

  const handleIntensityChange = useCallback(
    (preset: Preset, intensity: number) => {
      try {
        const plan = preparePresetApplication(preset, intensity);
        commitPresetApplication(plan, (next) => setAdjustments(() => next, plan.application.label), {
          recordRecent: false,
        });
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
      if (!(await addPreset(name, null, includeMasks, includeCropTransform, presetType))) return;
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
    setActiveItem(allItemsMap.get(String(event.active.id)) ?? null);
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

      const { failures, warnings, summary } = await importPresetsFromFiles(paths);

      const message = presetImportMessage(summary);
      if (message) {
        const isComplete = !summary.partly && !summary.blocked;
        toast[isComplete ? 'success' : 'info'](message, isComplete ? undefined : { autoClose: 10000 });
      }

      failures.forEach((failure: PresetImportFailure) => {
        console.error(`Failed to import ${failure.fileName}: ${failure.error}`);
        toast.error(t('editor.presets.toasts.importFailed', { fileName: failure.fileName, error: failure.error }));
      });
      warnings.forEach((warning: PresetImportWarning) => console.warn(`${warning.fileName}: ${warning.message}`));
    } catch (error) {
      console.error('Failed to import presets:', error);
      toast.error(String(error));
    }
  };

  const handleExport = async (item: UserPreset) => {
    const isFolder = !!item.folder;
    const name = isFolder ? item.folder?.name : item.preset?.name;
    const itemsToExport = [item];

    try {
      const filePath = await savePresetDialog(`${name}.rrpreset`, {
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
      toast.error(String(error));
    }
  };

  const { handleExportXmp } = useRapidRoomPresetXmp({
    hoverPreview,
    activeView,
    isImageReady: selectedImage?.isReady,
    openNewPreset: () => setCreatePresetMode('xmp'),
  });

  const handleExportAllPresets = async () => {
    if (presets.length === 0) {
      return;
    }
    try {
      const filePath = await savePresetDialog('all_presets.rrpreset', {
        filters: [{ name: t('editor.presets.dialog.presetFile'), extensions: ['rrpreset'] }],
        title: t('editor.presets.dialog.exportAllTitle'),
      });

      if (filePath) {
        await exportPresetsToFile(presets, filePath);
      }
    } catch (error) {
      console.error('Failed to export all presets:', error);
      toast.error(String(error));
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
            await overwritePreset(data?.id ?? null);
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
          onClick: () => {
            duplicatePreset(data?.id ?? null);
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
        disabled: !selectedImage?.isReady || isLoading,
        onClick: () => setCreatePresetMode('catalog'),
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
    () => filterPresetLibrary(presets, query, compatibleOnly, selectedImage?.exif),
    [presets, query, compatibleOnly, selectedImage?.exif],
  );
  const folders = useMemo(() => visiblePresets.filter(isFolderPresetItem), [visiblePresets]);
  const rootPresets = useMemo(() => visiblePresets.filter(isUserPresetItem), [visiblePresets]);
  const favoritesFolder = useMemo(
    () => ({
      id: FAVORITES_FOLDER_ID,
      name: t('editor.presets.favorites'),
      children: favoritePresets(visiblePresets).filter((preset) => preset.id !== deletingItemId),
    }),
    [visiblePresets, deletingItemId, t],
  );
  const recentPresets = useRapidRoomRecentPresets(visiblePresets, deletingItemId);

  return (
    <DndContext
      id="presets-panel-dnd"
      sensors={sensors}
      onDragStart={handleDragStart}
      onDragEnd={handleDragEnd}
      onDragCancel={() => setActiveItem(null)}
    >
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
          <RapidRoomNewXmpButton
            disabled={!selectedImage?.isReady || isLoading}
            onClick={() => setCreatePresetMode('xmp')}
          />
          <button
            className="p-2 rounded-full hover:bg-surface transition-colors"
            disabled={!selectedImage?.isReady || isLoading}
            onClick={() => setCreatePresetMode('catalog')}
            aria-label={t('editor.presets.tooltips.saveNew')}
            data-tooltip={t('editor.presets.tooltips.saveNew')}
          >
            <Plus size={18} />
          </button>
        </PanelHeader>

        <RapidRoomPresetFilters
          query={query}
          onQueryChange={setQuery}
          compatibleOnly={compatibleOnly}
          onCompatibleOnlyChange={setCompatibleOnly}
        />
        <RapidRoomAppliedStyles
          entries={appliedStyles}
          expanded={appliedExpanded}
          onToggleExpanded={() => setAppliedExpanded((expanded) => !expanded)}
          onRemove={handleRemoveStyle}
          onIntensityChange={handleIntensityChange}
          onDragStateChange={handleDragStateChange}
        />
        <RootDroppableArea
          onContextMenu={handleBackgroundContextMenu}
          clearPreview={() => hoverPreview.show(null)}
          dragging={activeItem !== null}
        >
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
                      hasMouseMoved={hasMouseMoved}
                      onLeave={hoverPreview.leave}
                      onContextMenu={(e) => handleContextMenu(e, { preset })}
                      onToggleFavorite={() => toggleFavorite(preset.id)}
                      preset={preset}
                      {...presetRowState(preset.id)}
                      onIntensityChange={(val) => handleIntensityChange(preset, val)}
                      onDragStateChange={handleDragStateChange}
                    />
                  ))}
                </DroppableFolderItem>
              )}
              <RapidRoomRecentPresetsFolder
                presets={recentPresets}
                renderPreset={(preset, dndId) => (
                  <DraggablePresetItem
                    key={preset.id}
                    dndId={dndId}
                    disabled
                    onApply={handleApplyPreset}
                    onHover={handlePresetHover}
                    hasMouseMoved={hasMouseMoved}
                    onLeave={hoverPreview.leave}
                    onContextMenu={(e) => handleContextMenu(e, { preset })}
                    onToggleFavorite={() => toggleFavorite(preset.id)}
                    preset={preset}
                    {...presetRowState(preset.id)}
                    onIntensityChange={(val) => handleIntensityChange(preset, val)}
                    onDragStateChange={handleDragStateChange}
                  />
                )}
              />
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
                                  hasMouseMoved={hasMouseMoved}
                                  onLeave={hoverPreview.leave}
                                  onContextMenu={(e) => handleContextMenu(e, { preset })}
                                  onToggleFavorite={() => toggleFavorite(preset.id)}
                                  preset={preset}
                                  {...presetRowState(preset.id)}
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
                        hasMouseMoved={hasMouseMoved}
                        onLeave={hoverPreview.leave}
                        onContextMenu={(e) => handleContextMenu(e, item)}
                        onToggleFavorite={() => item.preset && toggleFavorite(item.preset.id)}
                        preset={item.preset}
                        {...presetRowState(item.preset.id)}
                        onIntensityChange={(val) => handleIntensityChange(item.preset as Preset, val)}
                      />
                    </motion.div>
                  ))}
              </AnimatePresence>
            </>
          )}
        </RootDroppableArea>

        {createPresetMode && (
          <CreatePresetFromEditModal
            onClose={() => setCreatePresetMode(null)}
            onExportXmp={createPresetMode === 'xmp' ? handleExportXmp : undefined}
          />
        )}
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
            <PresetItemDisplay preset={activeItem.data} />
          ) : (
            <FolderItemDisplay folder={activeItem.data} />
          )
        ) : null}
      </DragOverlay>
    </DndContext>
  );
}
