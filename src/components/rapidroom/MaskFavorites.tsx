import { useMemo, useState, type MouseEvent } from 'react';
import clsx from 'clsx';
import { LayoutList, Star } from 'lucide-react';
import type { ParseKeys, TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';
import { useMaskLight } from '../../hooks/rapidroom/useMaskLight';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { ActiveTools, Adjustments, MaskAdjustments } from '../../utils/adjustments';
import { clippingTargetForSlider } from '../../utils/rapidroom/clippingPreview';
import {
  isMaskSliderOn,
  maskFavoritesOf,
  maskSliderAt,
  maskSliderLabel,
  maskSliderValue,
  toggleMaskFavorite,
  type MaskSlider,
} from '../../utils/rapidroom/maskFavorites';
import { maskLightMode } from '../../utils/rapidroom/maskLight';
import {
  getRelativeWhiteBalance,
  kelvinSliderScale,
  MAX_TEMPERATURE,
  MAX_TINT,
  MIN_TEMPERATURE,
  resolveWhiteBalance,
  withKelvinWhiteBalance,
  withRelativeWhiteBalance,
} from '../../utils/whiteBalance';
import { OPTION_SEPARATOR, type Option } from '../../types/ui';
import CollapsibleSection from '../ui/CollapsibleSection';
import Slider from '../ui/Slider';
import { HIDDEN_CONTENT_CLASS } from '../ui/VisibilityToggle';
import MaskFavoritesSubMenu from './MaskFavoritesSubMenu';

type SetAdjustments = (updater: (current: MaskAdjustments) => MaskAdjustments) => void;

interface FavoriteProps {
  slider: MaskSlider;
  label: string;
  adjustments: MaskAdjustments;
  setAdjustments: SetAdjustments;
  onDragStateChange?(isDragging: boolean): void;
}

interface MaskFavoritesProps extends Omit<FavoriteProps, 'slider' | 'label'> {
  activeTools: ActiveTools;
  onContextMenu(event: MouseEvent): void;
}

const isWhiteBalance = (key: string): key is 'temperature' | 'tint' => key === 'temperature' || key === 'tint';

function FavoriteSlider({ slider, label, adjustments, setAdjustments, onDragStateChange }: FavoriteProps) {
  const { key, section, min, max, step, trackClassName, fillOrigin, clipping, speedEdit } = slider;
  const clippingPreview = useMemo(() => clipping && clippingTargetForSlider(clipping, label), [clipping, label]);
  return (
    <Slider
      resetKey={key}
      label={label}
      min={min}
      max={max}
      step={step}
      value={Number(adjustments[key as keyof MaskAdjustments] ?? 0)}
      speedEditId={speedEdit ? key : undefined}
      trackClassName={trackClassName}
      fillOrigin={fillOrigin}
      clippingPreview={clippingPreview}
      onChange={(e) => {
        const value = maskSliderValue(section, e.target.value);
        setAdjustments((prev) => ({ ...prev, [key]: value }));
      }}
      onDragStateChange={onDragStateChange}
    />
  );
}

/** Temperature or Tint as the Color section shows it for a mask: relative, or the light in Kelvin. */
function FavoriteWhiteBalance({ slider, label, adjustments, setAdjustments, onDragStateChange }: FavoriteProps) {
  const key = slider.key as 'temperature' | 'tint';
  const asShot = useEditorStore((s) => s.selectedImage?.asShotWhiteBalance);
  const maskLight = useMaskLight(true);
  const kelvin = maskLightMode(adjustments) === 'absolute' ? maskLight?.photo : undefined;
  const shown = kelvin
    ? resolveWhiteBalance(kelvin, adjustments)
    : getRelativeWhiteBalance(asShot, adjustments as unknown as Adjustments);
  const range =
    kelvin && key === 'temperature'
      ? { min: MIN_TEMPERATURE, max: MAX_TEMPERATURE, step: 50, scale: kelvinSliderScale, suffix: 'K' }
      : kelvin
        ? { min: -MAX_TINT, max: MAX_TINT, step: 1 }
        : { min: slider.min, max: slider.max, step: slider.step };
  const change = (value: number) =>
    setAdjustments((prev) => {
      if (kelvin) return withKelvinWhiteBalance(prev, { ...resolveWhiteBalance(kelvin, prev), [key]: value });
      return prev.whiteBalance
        ? withRelativeWhiteBalance(prev, { ...getRelativeWhiteBalance(asShot, prev), [key]: value })
        : { ...prev, [key]: value };
    });
  return (
    <Slider
      key={kelvin ? 'kelvin' : 'relative'}
      {...range}
      label={label}
      defaultValue={kelvin?.[key]}
      value={shown[key]}
      speedEditId={key}
      trackClassName={slider.trackClassName}
      onChange={(e) => change(Number(e.target.value))}
      onDragStateChange={onDragStateChange}
    />
  );
}

/** The sliders the user chose, on top of a mask's sections. Each also stays in its section. */
export default function MaskFavorites({ activeTools, onContextMenu, ...props }: MaskFavoritesProps) {
  const { t } = useTranslation();
  const settings = useSettingsStore((s) => s.appSettings);
  const isMonochrome = useEditorStore((s) => !!s.adjustments.monochromeEnabled);
  const [isOpen, setIsOpen] = useState(true);
  // On a black and white photo the Color section has no such sliders either.
  const sliders = maskFavoritesOf(settings).filter(
    ({ tool }) => !isMonochrome || (tool !== 'colorPresence' && tool !== 'hue'),
  );
  if (sliders.length === 0) return null;
  return (
    <div data-mask-favorites="">
      <CollapsibleSection
        title={t('editor.masks.favorites.title')}
        isOpen={isOpen}
        isContentVisible
        canToggleVisibility={false}
        onToggle={() => setIsOpen(!isOpen)}
        onContextMenu={onContextMenu}
      >
        {sliders.map((slider) => {
          const isOn = isMaskSliderOn(slider, activeTools);
          const Favorite = isWhiteBalance(slider.key) ? FavoriteWhiteBalance : FavoriteSlider;
          const section = t(`editor.adjustments.sections.${slider.section}` as ParseKeys);
          return (
            <div
              key={slider.key}
              data-slider-key={slider.key}
              data-tooltip={isOn ? undefined : t('editor.masks.favorites.switchedOff', { section })}
            >
              <div className={clsx(!isOn && HIDDEN_CONTENT_CLASS)}>
                <Favorite slider={slider} label={maskSliderLabel(t, slider)} {...props} />
              </div>
            </div>
          );
        })}
      </CollapsibleSection>
    </div>
  );
}

/** What the right-click menu of a mask's sections says about favorites: the slider's own line, and the list. */
export const maskFavoritesMenu = (
  t: TFunction,
  target: EventTarget | null,
): { slider: Option[]; customize: Option } => {
  const slider = maskSliderAt(target);
  const isFavorite =
    !!slider && maskFavoritesOf(useSettingsStore.getState().appSettings).some(({ key }) => key === slider.key);
  return {
    slider: slider
      ? [
          {
            label: isFavorite ? t('editor.masks.favorites.remove') : t('editor.masks.favorites.add'),
            icon: Star,
            onClick: () => toggleMaskFavorite(slider.key),
          },
          { type: OPTION_SEPARATOR },
        ]
      : [],
    customize: {
      label: t('editor.masks.favorites.customize'),
      icon: LayoutList,
      submenu: [{ customComponent: MaskFavoritesSubMenu }],
    },
  };
};
