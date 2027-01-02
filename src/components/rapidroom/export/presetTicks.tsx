import type { TFunction } from 'i18next';
import type { OptionItem } from '../../ui/Dropdown';

/** The tick boxes in the list of export presets (#1229). */
export interface PresetTicks {
  ids: string[];
  names: string[];
  onToggle: (id: string) => void;
}

export const tickBox = (ticks: PresetTicks, { label, value }: OptionItem<string>, t: TFunction) => (
  <label
    className="absolute z-1 flex cursor-pointer items-center py-2 pl-3 pr-2"
    data-tooltip={t('export.versions.tick', { name: label })}
  >
    <input
      aria-label={t('export.versions.tick', { name: label })}
      checked={ticks.ids.includes(value)}
      className="accent-accent"
      onChange={() => ticks.onToggle(value)}
      // The list would take the space bar for a search.
      onKeyDown={(event) => event.key === ' ' && event.stopPropagation()}
      type="checkbox"
    />
  </label>
);
