import { describe, expect, it } from 'vitest';
import {
  arrowKeyDirection,
  nextSliderValue,
  sliderSteps,
  stepSizeForModifiers,
  wheelAdjustsSlider,
} from './sliderSteps';

describe('sliderSteps', () => {
  it('moves Exposure by 0.1 EV, a third with Shift and 0.01 with Ctrl', () => {
    expect(sliderSteps({ resetKey: 'exposure', min: -5, max: 5, step: 0.01 })).toEqual({
      normal: 0.1,
      big: 1 / 3,
      fine: 0.01,
    });
  });

  it('moves a ±100 slider by 1, 10 and, with whole-number steps, 1', () => {
    expect(sliderSteps({ resetKey: 'contrast', min: -100, max: 100, step: 1 })).toEqual({
      normal: 1,
      big: 10,
      fine: 1,
    });
  });

  it('allows 0.1 on a ±100 slider that allows decimals', () => {
    expect(sliderSteps({ min: -100, max: 100, step: 0.1 })).toEqual({ normal: 1, big: 10, fine: 0.1 });
  });

  it('keeps a small slider at its own step and never goes finer than the number shows', () => {
    expect(sliderSteps({ min: 0, max: 1, step: 0.01 })).toEqual({ normal: 0.01, big: 0.1, fine: 0.01 });
    expect(sliderSteps({ min: -10, max: 10, step: 0.1 })).toEqual({ normal: 0.1, big: 1, fine: 0.1 });
  });

  it('keeps a big step inside a short range', () => {
    expect(sliderSteps({ min: 0, max: 5, step: 1 }).big).toBe(1);
  });

  it('steps wide whole-number ranges such as kelvin by their own step', () => {
    expect(sliderSteps({ min: 2000, max: 12000, step: 50 })).toEqual({ normal: 50, big: 500, fine: 5 });
  });
});

describe('wheelAdjustsSlider', () => {
  it('lets a focused slider take the plain wheel', () => {
    expect(wheelAdjustsSlider({ focused: true, shiftKey: false })).toBe(true);
  });

  it('leaves an unfocused slider alone unless Shift is held', () => {
    expect(wheelAdjustsSlider({ focused: false, shiftKey: false })).toBe(false);
    expect(wheelAdjustsSlider({ focused: false, shiftKey: true })).toBe(true);
  });
});

describe('modifiers and keys', () => {
  it('maps Ctrl to fine, Shift to big, and lets Ctrl win', () => {
    expect(stepSizeForModifiers({ ctrlKey: false, shiftKey: false })).toBe('normal');
    expect(stepSizeForModifiers({ ctrlKey: false, shiftKey: true })).toBe('big');
    expect(stepSizeForModifiers({ ctrlKey: true, shiftKey: false })).toBe('fine');
    expect(stepSizeForModifiers({ ctrlKey: true, shiftKey: true })).toBe('fine');
  });

  it('reads arrow keys as a direction', () => {
    expect(arrowKeyDirection('ArrowUp')).toBe(1);
    expect(arrowKeyDirection('ArrowRight')).toBe(1);
    expect(arrowKeyDirection('ArrowDown')).toBe(-1);
    expect(arrowKeyDirection('ArrowLeft')).toBe(-1);
    expect(arrowKeyDirection('a')).toBe(0);
  });
});

describe('nextSliderValue', () => {
  const exposure = {
    min: -5,
    max: 5,
    step: 0.01,
    steps: sliderSteps({ resetKey: 'exposure', min: -5, max: 5, step: 0.01 }),
  };

  it('adds the chosen step without float drift', () => {
    expect(nextSliderValue({ ...exposure, value: 0.2, direction: 1, size: 'normal' })).toBe(0.3);
    expect(nextSliderValue({ ...exposure, value: 0.3, direction: 1, size: 'fine' })).toBe(0.31);
    expect(nextSliderValue({ ...exposure, value: 0.3, direction: -1, size: 'normal' })).toBe(0.2);
  });

  it('walks Exposure up and down in thirds of a stop', () => {
    let value = 0;
    const seen: number[] = [];
    for (let i = 0; i < 4; i++) {
      value = nextSliderValue({ ...exposure, value, direction: 1, size: 'big' });
      seen.push(value);
    }
    expect(seen).toEqual([0.33, 0.67, 1, 1.33]);
    for (let i = 0; i < 4; i++) value = nextSliderValue({ ...exposure, value, direction: -1, size: 'big' });
    expect(value).toBe(0);
  });

  it('adds a whole big step to a ±100 slider and stays in range', () => {
    const steps = sliderSteps({ min: -100, max: 100, step: 1 });
    const slider = { min: -100, max: 100, step: 1, steps };
    expect(nextSliderValue({ ...slider, value: 5, direction: 1, size: 'big' })).toBe(15);
    expect(nextSliderValue({ ...slider, value: 95, direction: 1, size: 'big' })).toBe(100);
    expect(nextSliderValue({ ...slider, value: -95, direction: -1, size: 'big' })).toBe(-100);
  });
});
