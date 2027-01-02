import type { ParseKeys, TFunction } from 'i18next';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { AppSettings } from '../../types/settings';
import type { ActiveTools } from '../adjustments';
import type { ClippingPreviewSlider } from './clippingPreview';

/**
 * The sliders of a mask that can stand in its Favorites: one number each, without a choice to make
 * first (a color, a curve, a kind of blur). `maskFavorites.parity.test.tsx` holds them against the
 * sliders of the sections.
 */
export interface MaskSlider {
  key: string;
  label: ParseKeys;
  /** Says which one is meant where the label alone does not. */
  group?: ParseKeys;
  section: 'basic' | 'color' | 'details' | 'effects';
  /** The switch that turns the slider off: its tool's, or the section's. */
  tool: string;
  min: number;
  max: number;
  step: number;
  /** Hold-to-drag can find the slider, as it can in its section. */
  speedEdit?: boolean;
  trackClassName?: string;
  fillOrigin?: 'min';
  clipping?: ClippingPreviewSlider;
}

const percent = { min: -100, max: 100, step: 1 };
const amount = { min: 0, max: 100, step: 1 };
const basic = { section: 'basic', tool: 'basic', speedEdit: true } as const;
const noise = { section: 'details', tool: 'noiseReduction', group: 'adjustments.details.noiseReduction' } as const;
const presence = { section: 'details', tool: 'presence', speedEdit: true } as const;
const color = { section: 'color', tool: 'colorPresence', speedEdit: true } as const;
const creative = { section: 'effects', tool: 'creative' } as const;

export const MASK_SLIDERS: MaskSlider[] = [
  { key: 'exposure', label: 'adjustments.basic.exposure', ...basic, min: -5, max: 5, step: 0.01, clipping: 'exposure' },
  { key: 'contrast', label: 'adjustments.basic.contrast', ...basic, ...percent },
  { key: 'highlights', label: 'adjustments.basic.highlights', ...basic, ...percent, clipping: 'highlights' },
  { key: 'shadows', label: 'adjustments.basic.shadows', ...basic, ...percent, clipping: 'shadows' },
  { key: 'whites', label: 'adjustments.basic.whites', ...basic, ...percent, clipping: 'whites' },
  { key: 'blacks', label: 'adjustments.basic.blacks', ...basic, ...percent, clipping: 'blacks' },
  { key: 'brightness', label: 'adjustments.basic.brightness', ...basic, min: -5, max: 5, step: 0.01 },
  // The ranges of these two are the relative ones; in Kelvin they have their own.
  {
    key: 'temperature',
    label: 'adjustments.color.temperature',
    section: 'color',
    tool: 'whiteBalance',
    speedEdit: true,
    ...percent,
    trackClassName: 'temperature-gradient-track',
  },
  {
    key: 'tint',
    label: 'adjustments.color.tint',
    section: 'color',
    tool: 'whiteBalance',
    speedEdit: true,
    ...percent,
    trackClassName: 'tint-gradient-track',
  },
  { key: 'vibrance', label: 'adjustments.color.vibrance', ...color, ...percent },
  { key: 'saturation', label: 'adjustments.color.saturation', ...color, ...percent },
  { key: 'strongColors', label: 'adjustments.color.strongColors', ...color, ...percent },
  {
    key: 'hue',
    label: 'adjustments.color.hue',
    section: 'color',
    tool: 'hue',
    min: -180,
    max: 180,
    step: 1,
    trackClassName: 'hue-range-track',
  },
  { key: 'sharpness', label: 'adjustments.details.sharpness', section: 'details', tool: 'sharpening', ...percent },
  { key: 'clarity', label: 'adjustments.details.clarity', ...presence, ...percent },
  { key: 'dehaze', label: 'adjustments.details.dehaze', ...presence, ...percent },
  { key: 'structure', label: 'adjustments.details.structure', ...presence, ...percent },
  { key: 'lumaNoiseReduction', label: 'adjustments.details.luminance', ...noise, ...percent },
  { key: 'colorNoiseReduction', label: 'adjustments.details.color', ...noise, ...percent },
  { key: 'glowAmount', label: 'adjustments.effects.glow', ...creative, ...amount },
  { key: 'halationAmount', label: 'adjustments.effects.halation', ...creative, ...amount },
  {
    key: 'pixelateAmount',
    label: 'adjustments.effects.pixelate',
    section: 'effects',
    tool: 'pixelate',
    ...amount,
    fillOrigin: 'min',
  },
];

const BY_KEY = new Map(MASK_SLIDERS.map((slider) => [slider.key, slider]));

export const READY_MASK_FAVORITES = ['exposure', 'contrast', 'highlights', 'shadows', 'whites', 'blacks'];

// "Luminance" alone could be anything in the Favorites. The group comes last: a narrow panel cuts the end.
export const maskSliderLabel = (t: TFunction, { label, group }: MaskSlider): string =>
  group ? `${t(label)} (${t(group)})` : t(label);

/** The chosen sliders in their order; what this version does not know is left out. */
export const maskFavoritesOf = (settings: AppSettings | null | undefined): MaskSlider[] => {
  const saved = settings?.maskFavorites;
  if (!Array.isArray(saved)) return [];
  return [...new Set(saved)].flatMap((key) => BY_KEY.get(key) ?? []);
};

export const saveMaskFavorites = (maskFavorites: string[]) => {
  const { appSettings, handleSettingsChange } = useSettingsStore.getState();
  if (appSettings) void handleSettingsChange({ ...appSettings, maskFavorites });
};

export const toggleMaskFavorite = (key: string) => {
  const keys = maskFavoritesOf(useSettingsStore.getState().appSettings).map((slider) => slider.key);
  saveMaskFavorites(keys.includes(key) ? keys.filter((item) => item !== key) : [...keys, key]);
};

/** The slider under a right click, if it is one that can be a favorite. */
export const maskSliderAt = (target: EventTarget | null): MaskSlider | null => {
  const row = target instanceof Element ? target.closest<HTMLElement>('[data-slider-key]') : null;
  return BY_KEY.get(row?.dataset.sliderKey ?? '') ?? null;
};

/** Typed decimals: Details and Effects cut them off, Basic and Color keep them. */
export const maskSliderValue = (section: MaskSlider['section'], value: number | string) =>
  section === 'details' || section === 'effects' ? parseInt(String(value), 10) : parseFloat(String(value));

export const isMaskSliderOn = (slider: MaskSlider, activeTools: ActiveTools) => activeTools[slider.tool] !== false;
