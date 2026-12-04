import { useTranslation } from 'react-i18next';
import { Folder as FolderIcon, FolderOpen, X } from 'lucide-react';
import Slider from '../../ui/Slider';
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
  return (
    <div className="px-3 py-2 space-y-2">
      <input
        aria-label={t('editor.presets.search')}
        placeholder={t('editor.presets.search')}
        value={query}
        onChange={(e) => onQueryChange(e.target.value)}
        className="w-full rounded bg-surface px-2 py-1 text-sm"
      />
      <label className="flex items-center gap-2 text-xs">
        <input type="checkbox" checked={compatibleOnly} onChange={(e) => onCompatibleOnlyChange(e.target.checked)} />
        {t('editor.presets.compatibleOnly')}
      </label>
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
