// How far a slider moves for one wheel click or arrow key. One table, Lightroom-like:
// Exposure moves 0.1 EV, a third of a stop with Shift and 0.01 with Ctrl; a ±100 slider
// moves 1, 10 with Shift, and 0.1 with Ctrl where its own step allows decimals.
// The rules follow Greycard's slider (kit/slider.slint, 787755d9a8).

export type SliderStepSize = 'normal' | 'big' | 'fine';

export interface SliderSteps {
  normal: number;
  big: number;
  fine: number;
}

/** Sliders whose steps are not derived from their range, by adjustment key. */
export const SLIDER_STEP_TABLE: Readonly<Record<string, SliderSteps>> = {
  exposure: { normal: 0.1, big: 1 / 3, fine: 0.01 },
};

/** A range this wide moves in whole units (a ±100 slider, kelvin, degrees). */
const WHOLE_UNIT_SPAN = 100;
const EPSILON = 1e-9;

export const decimalPlacesOf = (step: number): number => {
  const text = String(step);
  return text.includes('.') ? text.split('.')[1].length : 0;
};

const tidy = (value: number) => parseFloat(value.toFixed(10));

interface StepSource {
  resetKey?: string;
  min: number;
  max: number;
  step: number;
}

/**
 * The normal, big (Shift) and fine (Ctrl) step of a slider. The fine step is a tenth of
 * the normal one, but never finer than the slider's own step, which is the least its
 * number shows.
 */
export const sliderSteps = ({ resetKey, min, max, step }: StepSource): SliderSteps => {
  const listed = resetKey === undefined ? undefined : SLIDER_STEP_TABLE[resetKey];
  if (listed) return listed;
  const span = max - min;
  const unit = tidy(10 ** -decimalPlacesOf(step));
  const normal = span >= WHOLE_UNIT_SPAN ? Math.max(step, 1) : step;
  return {
    normal,
    big: tidy(Math.min(normal * 10, Math.max(normal, span / 10))),
    fine: tidy(Math.max(normal / 10, unit)),
  };
};

/** Ctrl is fine and wins over Shift, which is big. */
export const stepSizeForModifiers = ({ ctrlKey, shiftKey }: { ctrlKey: boolean; shiftKey: boolean }): SliderStepSize =>
  ctrlKey ? 'fine' : shiftKey ? 'big' : 'normal';

/** The wheel moves a slider that has the focus, or any slider while Shift is held. */
export const wheelAdjustsSlider = ({ focused, shiftKey }: { focused: boolean; shiftKey: boolean }): boolean =>
  focused || shiftKey;

/** Up and Right raise a slider, Down and Left lower it. */
export const arrowKeyDirection = (key: string): 1 | -1 | 0 =>
  key === 'ArrowUp' || key === 'ArrowRight' ? 1 : key === 'ArrowDown' || key === 'ArrowLeft' ? -1 : 0;

interface NextValueSource {
  value: number;
  direction: 1 | -1;
  size: SliderStepSize;
  steps: SliderSteps;
  min: number;
  max: number;
  step: number;
}

/**
 * The slider's value after one step. A big step that is not a whole number of the slider's
 * steps (a third of a stop) lands on multiples of itself, so repeated presses stay on the
 * thirds instead of drifting by the rounding.
 */
export const nextSliderValue = ({ value, direction, size, steps, min, max, step }: NextValueSource): number => {
  const decimals = decimalPlacesOf(step);
  const quantum = 10 ** -decimals;
  const amount = steps[size];
  const wholeSteps = amount / quantum;
  let next: number;
  if (size === 'big' && Math.abs(wholeSteps - Math.round(wholeSteps)) > EPSILON) {
    const tolerance = quantum / 2 / amount;
    const ratio = value / amount;
    next = (direction > 0 ? Math.floor(ratio + tolerance) + 1 : Math.ceil(ratio - tolerance) - 1) * amount;
  } else {
    next = value + direction * amount;
  }
  return Math.max(min, Math.min(max, parseFloat(next.toFixed(decimals))));
};
