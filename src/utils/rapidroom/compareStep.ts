import type { CompareView } from '../../types/settings';
import type { Adjustments } from '../adjustments';
import { withoutEmptyMaskData } from '../backendPayload';
import { withFrameOf } from './frame';

/** The History step or Snapshot that before/after shows in place of the original. View state only, never saved. */
export interface CompareStep {
  /** New for every recipe, so that a picture of an earlier choice is never taken for this one. */
  readonly id: number;
  readonly path: string;
  readonly kind: 'history' | 'snapshot' | 'saved';
  /** The Snapshot's id and time. A History step is known by its recipe. */
  readonly source?: { readonly id: string; readonly at?: number };
  readonly label: string;
  readonly adjustments: Adjustments;
}

interface CompareState {
  compareStep: CompareStep | null;
  compareView: CompareView;
  showOriginal: boolean;
  previewOverride: Adjustments | null;
}

let lastId = 0;
export const makeCompareStep = (step: Omit<CompareStep, 'id'>): CompareStep => ({ ...step, id: ++lastId });

export const isStepCompareOpen = (state: Omit<CompareState, 'previewOverride'>) =>
  !!state.compareStep && (state.compareView !== 'off' || state.showOriginal);

/** The step's look in the photo's current crop and geometry, so that both sides line up. */
export const compareStepAdjustments = (step: CompareStep, current: Adjustments): Adjustments => ({
  ...withFrameOf(withoutEmptyMaskData(step.adjustments), current),
  showClipping: false,
});

export const withoutCompareStep = (state: CompareState): Partial<CompareState> => ({
  compareStep: null,
  ...(isStepCompareOpen(state) ? { compareView: 'off' } : {}),
  ...(state.compareStep && state.showOriginal ? { showOriginal: false, previewOverride: null } : {}),
});
