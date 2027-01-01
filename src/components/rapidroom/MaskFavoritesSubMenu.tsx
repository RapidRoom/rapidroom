import { memo, useMemo } from 'react';
import { Reorder, useDragControls } from 'framer-motion';
import { Plus, Sun, X } from 'lucide-react';
import type { ParseKeys } from 'i18next';
import { useTranslation } from 'react-i18next';
import { useSettingsStore } from '../../store/useSettingsStore';
import {
  MASK_SLIDERS,
  maskFavoritesOf,
  maskSliderLabel,
  READY_MASK_FAVORITES,
  saveMaskFavorites,
  toggleMaskFavorite,
  type MaskSlider,
} from '../../utils/rapidroom/maskFavorites';
import { DragHandle, useReorderableList } from '../panel/right/AdjustmentSectionsSubMenu';

const BY_KEY = Object.fromEntries(MASK_SLIDERS.map((slider) => [slider.key, slider]));
const SECTIONS = [...new Set(MASK_SLIDERS.map((slider) => slider.section))];

interface FavoriteRowProps {
  label: string;
  onDragEnd(): void;
  onDragStart(): void;
  sliderKey: string;
}

function FavoriteRow({ label, onDragEnd, onDragStart, sliderKey }: FavoriteRowProps) {
  const { t } = useTranslation();
  const dragControls = useDragControls();
  return (
    <Reorder.Item
      aria-label={label}
      as="div"
      className="flex items-center gap-1 pl-2 pr-1 rounded-md bg-surface hover:bg-menu-hover transition-colors outline-hidden focus-visible:ring-1 focus-visible:ring-accent"
      dragControls={dragControls}
      dragListener={false}
      layout="position"
      onDragEnd={onDragEnd}
      onDragStart={onDragStart}
      transition={{ duration: 0 }}
      value={sliderKey}
    >
      <DragHandle dragControls={dragControls} isMuted={false} label={label} />
      <button
        aria-label={`${t('editor.masks.favorites.remove')}: ${label}`}
        className="p-1 rounded-full text-text-secondary hover:text-text-primary hover:bg-card-active transition-colors"
        data-tooltip={t('editor.masks.favorites.remove')}
        onClick={() => toggleMaskFavorite(sliderKey)}
      >
        <X size={16} />
      </button>
    </Reorder.Item>
  );
}

/** "Customize Favorites": the chosen sliders in their order, and the others to add. */
function MaskFavoritesSubMenu() {
  const { t } = useTranslation();
  const settings = useSettingsStore((s) => s.appSettings);
  const saved = useMemo(() => maskFavoritesOf(settings).map((slider) => slider.key), [settings]);
  const list = useReorderableList(saved, saveMaskFavorites);
  const label = (slider: MaskSlider) => maskSliderLabel(t, slider);
  const hasReadyList = READY_MASK_FAVORITES.every((key) => saved.includes(key));

  return (
    <div
      className="bg-surface/95 p-1.5 w-64 max-h-[70vh] overflow-y-auto custom-scrollbar flex flex-col rounded-lg"
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => e.defaultPrevented && e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      <Reorder.Group as="div" axis="y" className="flex flex-col" onReorder={list.handleReorder} values={list.order}>
        {list.order.map((key) => (
          <FavoriteRow
            key={key}
            label={label(BY_KEY[key])}
            onDragEnd={list.handleDragEnd}
            onDragStart={list.handleDragStart}
            sliderKey={key}
          />
        ))}
      </Reorder.Group>
      {!hasReadyList && (
        <button
          className="w-full shrink-0 text-left px-3 py-1.5 text-sm rounded-md flex items-center gap-3 text-text-primary hover:bg-menu-hover transition-colors"
          data-tooltip={READY_MASK_FAVORITES.map((key) => label(BY_KEY[key])).join(', ')}
          onClick={() => saveMaskFavorites([...new Set([...READY_MASK_FAVORITES, ...saved])])}
          role="menuitem"
        >
          <Sun size={16} className="shrink-0" />
          <span>{t('editor.masks.favorites.readyList')}</span>
        </button>
      )}
      {SECTIONS.map((section) => {
        const rest = MASK_SLIDERS.filter((slider) => slider.section === section && !saved.includes(slider.key));
        if (rest.length === 0) return null;
        return (
          <div key={section} className="shrink-0">
            <div className="px-3 pt-2 pb-0.5 text-xs text-text-secondary">
              {t(`editor.adjustments.sections.${section}` as ParseKeys)}
            </div>
            {rest.map((slider) => (
              <button
                key={slider.key}
                className="w-full text-left px-3 py-1 text-sm rounded-md flex items-center gap-3 text-text-primary hover:bg-menu-hover transition-colors"
                onClick={() => toggleMaskFavorite(slider.key)}
                role="menuitem"
              >
                <Plus size={16} className="shrink-0 text-text-secondary" />
                <span className="truncate">{label(slider)}</span>
              </button>
            ))}
          </div>
        );
      })}
    </div>
  );
}

export default memo(MaskFavoritesSubMenu);
