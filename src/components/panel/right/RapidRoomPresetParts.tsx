import { useEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { AnimatePresence, motion } from 'framer-motion';
import { Clock, Folder as FolderIcon, FolderOpen, X } from 'lucide-react';
import Slider from '../../ui/Slider';
import Text from '../../ui/Text';
import { TextColors, TextVariants, TextWeights } from '../../../types/typography';
import { useShortcut } from '../../../hooks/useShortcuts';
import { useUIStore } from '../../../store/useUIStore';
import { RECENT_PRESETS_FOLDER_ID } from '../../../utils/rapidroom/recentPresets';
import type { Preset } from '../../../types/editor';
import type { StyleEntry } from '../../../utils/styleStack';

export function RapidRoomPresetFilters({
  query,
  onQueryChange,
  compatibleOnly,
  onCompatibleOnlyChange,
}: {
  query: string;
  onQueryChange(query: string): void;
  compatibleOnly: boolean;
  onCompatibleOnlyChange(compatibleOnly: boolean): void;
}) {
  const { t } = useTranslation();
  const searchShortcut = useShortcut('focus_preset_search');
  const searchInputRef = useRef<HTMLInputElement>(null);
  const presetSearchFocusRequest = useUIStore((s) => s.presetSearchFocusRequest);

  useEffect(() => {
    if (presetSearchFocusRequest === 0) return;
    const input = searchInputRef.current;
    if (!input) return;
    const details = input.closest('details');
    if (details && !details.open) details.open = true;
    input.focus();
    input.select();
    useUIStore.getState().setUI({ presetSearchFocusRequest: 0 });
  }, [presetSearchFocusRequest]);

  return (
    <div className="px-3 py-2 space-y-2">
      <input
        ref={searchInputRef}
        aria-label={t('editor.presets.search')}
        placeholder={t('editor.presets.search')}
        data-tooltip={t('settings.keybinds.actions.focus_preset_search')}
        {...searchShortcut}
        value={query}
        onChange={(e) => onQueryChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.preventDefault();
            e.stopPropagation();
            if (query) onQueryChange('');
            else e.currentTarget.blur();
          }
        }}
        className="w-full rounded bg-surface px-2 py-1 text-sm"
      />
      <label className="flex items-center gap-2 text-xs">
        <input type="checkbox" checked={compatibleOnly} onChange={(e) => onCompatibleOnlyChange(e.target.checked)} />
        {t('editor.presets.compatibleOnly')}
      </label>
    </div>
  );
}

export function RapidRoomRecentPresetsFolder({
  presets,
  renderPreset,
}: {
  presets: Preset[];
  renderPreset: (preset: Preset, dndId: string) => ReactNode;
}) {
  const { t } = useTranslation();
  const [isExpanded, setIsExpanded] = useState(true);

  if (presets.length === 0) return null;

  return (
    <div className="rounded-lg transition-colors" data-virtual-folder={RECENT_PRESETS_FOLDER_ID}>
      <button
        type="button"
        aria-expanded={isExpanded}
        className="flex items-center gap-2 p-2 rounded-lg bg-surface cursor-pointer w-full text-left"
        onClick={() => setIsExpanded((expanded) => !expanded)}
      >
        <Clock className={`m-1 shrink-0 ${isExpanded ? 'text-primary' : 'text-text-secondary'}`} size={18} />
        <Text color={TextColors.primary} weight={TextWeights.medium} className="grow truncate select-none">
          {t('editor.presets.recentFolder')}
        </Text>
        <Text as="span" variant={TextVariants.small} color={TextColors.secondary} className="ml-auto pr-1">
          {presets.length}
        </Text>
      </button>
      <AnimatePresence>
        {isExpanded && (
          <motion.div
            animate={{ height: 'auto', opacity: 1 }}
            className="ml-4 pl-2 border-l-[1.5px] border-border-color/50 space-y-1 overflow-hidden pt-1"
            exit={{ height: 0, opacity: 0 }}
            initial={{ height: 0, opacity: 0 }}
          >
            {presets.map((preset) => renderPreset(preset, `${RECENT_PRESETS_FOLDER_ID}:${preset.id}`))}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

export function RapidRoomNewXmpButton({ disabled, onClick }: { disabled: boolean; onClick(): void }) {
  const { t } = useTranslation();
  return (
    <button
      className="px-2 py-1 rounded hover:bg-surface text-xs"
      disabled={disabled}
      data-tooltip={t('editor.presets.newXmp')}
      onClick={onClick}
    >
      XMP
    </button>
  );
}

export function RapidRoomAppliedStyles({
  entries,
  expanded,
  onToggleExpanded,
  onRemove,
  onIntensityChange,
  onDragStateChange,
}: {
  entries: StyleEntry[];
  expanded: boolean;
  onToggleExpanded(): void;
  onRemove(presetId: string): void;
  onIntensityChange(preset: Preset, intensity: number): void;
  onDragStateChange(isDragging: boolean): void;
}) {
  const { t } = useTranslation();
  if (entries.length === 0) return null;
  return (
    <section
      aria-label="Applied Styles"
      className="mx-3 mb-2 rounded-lg border border-border-color bg-surface shrink-0 max-h-[45%] overflow-y-auto"
    >
      <button
        type="button"
        className="flex items-center gap-2 w-full p-2 text-left"
        aria-expanded={expanded}
        onClick={onToggleExpanded}
      >
        {expanded ? <FolderOpen size={18} /> : <FolderIcon size={18} />}
        <span className="grow font-medium">{t('editor.presets.appliedFolder')}</span>
        <span>{entries.length}/3</span>
      </button>
      {expanded && (
        <div className="pl-3 pr-2 pb-2 space-y-2">
          {entries.map((entry, index) => (
            <div key={entry.presetId} data-applied-style={entry.presetId} className="rounded-md bg-card p-2">
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  className="flex items-center gap-2 grow min-w-0 text-left"
                  aria-label={`Remove Style ${index + 1}: ${entry.name}`}
                  onClick={() => onRemove(entry.presetId)}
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
                  onClick={() => onRemove(entry.presetId)}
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
                    onIntensityChange(
                      {
                        id: entry.presetId,
                        name: entry.name,
                        adjustments: entry.adjustments,
                        presetType: 'style',
                      },
                      Number(event.target.value),
                    )
                  }
                  onDragStateChange={onDragStateChange}
                />
              )}
            </div>
          ))}
        </div>
      )}
    </section>
  );
}
