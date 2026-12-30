/** The sliders Auto sets, the same eight as in Lightroom, and the tool each belongs to. */
const AUTO_SLIDER_TOOLS = {
  exposure: 'basic',
  contrast: 'basic',
  highlights: 'basic',
  shadows: 'basic',
  whites: 'basic',
  blacks: 'basic',
  vibrance: 'colorPresence',
  saturation: 'colorPresence',
} as const;

export type AutoSlider = keyof typeof AUTO_SLIDER_TOOLS;

export const isAutoSlider = (key: string): key is AutoSlider => Object.hasOwn(AUTO_SLIDER_TOOLS, key);

export const autoSliderTools = (slider: AutoSlider) => ({ activeTools: { [AUTO_SLIDER_TOOLS[slider]]: true } });
