// @vitest-environment jsdom
import { beforeEach, expect, it } from 'vitest';
import { debouncedSetHistory, useEditorStore } from '../../store/useEditorStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { keepChosenStrength, startAtWorkingStrength } from './guidedStrength';

const guide = (id: string) => ({ id, type: 'horizontal' as const, p1: { x: 0, y: 0 }, p2: { x: 1, y: 0 } });
const editor = useEditorStore.getState;
const initial = editor();
const setAdjustments = (update: (prev: Adjustments) => Adjustments) => {
  const adjustments = update(editor().adjustments);
  debouncedSetHistory(adjustments);
  useEditorStore.setState({ adjustments });
};
/** What the canvas does when a guide is finished. */
const draw = (count: number, strength?: number) =>
  setAdjustments((prev) => ({
    ...prev,
    guidedPerspective: {
      enabled: count >= 2,
      lines: Array.from({ length: count }, (_, i) => guide(`${i}`)),
      autoCrop: true,
      ...(strength !== undefined && { strength }),
    },
  }));
const strength = () => editor().adjustments.guidedPerspective.strength;

beforeEach(() => {
  debouncedSetHistory.cancel();
  keepChosenStrength();
  resetTauriMock();
  const selectedImage = {
    path: '/a.jpg',
    isReady: true,
    width: 3504,
    height: 2336,
    loadGeneration: 1,
  } as SelectedImage;
  useEditorStore.setState({ ...initial, selectedImage }, true);
  editor().resetHistory(INITIAL_ADJUSTMENTS);
  mockCommand('calculate_guided_perspective', () => ({ maxStrength: 86 }));
});

it('starts new guides at the highest strength that works, in the step of the guide', async () => {
  draw(2);
  await startAtWorkingStrength(setAdjustments);
  expect(strength()).toBe(86);
  debouncedSetHistory.flush();
  expect(editor().history).toHaveLength(2);
  expect(editor().history[1]).toBe(editor().adjustments);
  editor().undo();
  expect(editor().adjustments.guidedPerspective.lines).toHaveLength(0);
});

it.each([
  ['a strength that works', 2, 50, 86, 50],
  ['ordinary guides', 2, undefined, 100, undefined],
  ['guides that allow nothing', 2, undefined, null, undefined],
])('leaves %s alone', async (_, count, before, maxStrength, after) => {
  mockCommand('calculate_guided_perspective', () => ({ maxStrength }));
  draw(count, before);
  await startAtWorkingStrength(setAdjustments);
  expect(strength()).toBe(after);
});

it('asks nothing for a single guide', async () => {
  draw(1);
  await startAtWorkingStrength(setAdjustments);
  expect(invoke).not.toHaveBeenCalled();
});

it('does not touch an edit that was made while it calculated', async () => {
  draw(2);
  const started = startAtWorkingStrength(setAdjustments);
  setAdjustments((prev) => ({ ...prev, exposure: 1 }));
  await started;
  expect([strength(), editor().adjustments.exposure]).toEqual([undefined, 1]);
});

/** A guide is moved, and these guides allow another Strength. */
const move = async (maxStrength: number) => {
  mockCommand('calculate_guided_perspective', () => ({ maxStrength }));
  setAdjustments((prev) => {
    const guided = prev.guidedPerspective;
    return { ...prev, guidedPerspective: { ...guided, lines: guided.lines.map((line) => ({ ...line })) } };
  });
  await startAtWorkingStrength(setAdjustments);
  return strength();
};

it('raises a strength that it lowered itself when a moved guide allows more', async () => {
  draw(2);
  expect(await move(60)).toBe(60);
  expect(await move(86)).toBe(86);
  expect(await move(100)).toBeUndefined();
});

it('never goes above a strength that the person chose', async () => {
  draw(2, 90);
  expect(await move(86)).toBe(86);
  expect(await move(100)).toBe(90);
  // Chosen with the slider, though the app had set the same value.
  expect(await move(86)).toBe(86);
  keepChosenStrength();
  expect(await move(100)).toBe(86);
});

it('takes the strength for a chosen one once the photo was opened again', async () => {
  draw(2);
  expect(await move(86)).toBe(86);
  useEditorStore.setState((state) => ({ selectedImage: { ...state.selectedImage!, loadGeneration: 2 } }));
  expect(await move(100)).toBe(86);
});
