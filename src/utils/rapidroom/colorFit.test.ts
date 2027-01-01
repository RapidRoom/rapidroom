import { beforeEach, expect, it, vi } from 'vitest';
import { captureAdjustments } from '../adjustmentCapture';
import {
  COPYABLE_ADJUSTMENT_KEYS,
  INITIAL_ADJUSTMENTS,
  copyableAdjustments,
  normalizeLoadedAdjustments,
  pastePatch,
  type Adjustments,
} from '../adjustments';
import { originalComparisonAdjustments } from '../originalAdjustments';
import { mixAdjustments } from '../presetAmount';
import { useEditorStore } from '../../store/useEditorStore';
import type { SelectedImage } from '../../types/editor';
import { resetPanelAdjustments } from './sectionResetAction';
import { createNeutralAdjustments, createResetAdjustmentsWithLensDefaults } from '../rawLensDefaults';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const older: Adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
const newer: Adjustments = { ...older, colorFitVersion: 1 };

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string, { path }: { path: string }) =>
    command === 'get_default_adjustments'
      ? { adjustments: path.endsWith('.ARW') ? { colorFitVersion: 2 } : {}, camera: null, source: 'factory' }
      : {},
  );
});

it('opens an older edit without the mark, and never as a default', () => {
  expect(INITIAL_ADJUSTMENTS.colorFitVersion).toBeUndefined();
  expect(normalizeLoadedAdjustments(older).colorFitVersion).toBeUndefined();
  expect(normalizeLoadedAdjustments(newer).colorFitVersion).toBe(1);
});

it('is not among the settings that are copied, pasted or saved in a preset', () => {
  expect(COPYABLE_ADJUSTMENT_KEYS).not.toContain('colorFitVersion');
  expect(copyableAdjustments(newer)).not.toHaveProperty('colorFitVersion');
  expect(pastePatch(newer, INITIAL_ADJUSTMENTS)).not.toHaveProperty('colorFitVersion');
  expect(captureAdjustments(newer, COPYABLE_ADJUSTMENT_KEYS)).not.toHaveProperty('colorFitVersion');
});

it('stays with the photo when a preset carries another one', () => {
  expect(mixAdjustments({ contrast: 10, colorFitVersion: 1 }, 100, older).colorFitVersion ?? 0).toBe(0);
  expect(mixAdjustments({ contrast: 10, colorFitVersion: 0 }, 50, newer).colorFitVersion).toBe(1);
  expect(mixAdjustments({ contrast: 10 }, 100, newer).colorFitVersion ?? 1).toBe(1);
});

it('shows the before view the same way as the edit', () => {
  expect(originalComparisonAdjustments(newer).colorFitVersion).toBe(1);
  expect(originalComparisonAdjustments(older).colorFitVersion).toBeUndefined();
});

it('starts again with the new way after a reset, for raws only', async () => {
  const image = (path: string, isRaw: boolean) => ({ path, width: 1, height: 1, isRaw });
  expect((await createResetAdjustmentsWithLensDefaults(image('a.ARW', true))).colorFitVersion).toBe(2);
  expect((await createNeutralAdjustments('a.ARW')).colorFitVersion).toBe(2);
  expect((await createResetAdjustmentsWithLensDefaults(image('a.jpg', false))).colorFitVersion).toBeUndefined();
  expect(await createNeutralAdjustments('a.jpg')).not.toHaveProperty('colorFitVersion');
});

it('starts again with the new way after the Reset of the Adjustments panel, for raws only', async () => {
  const afterReset = async (path: string, before: Adjustments) => {
    useEditorStore.setState({ selectedImage: { path } as SelectedImage, imageDefaults: null, adjustments: before });
    let next = before;
    await resetPanelAdjustments((update) => (next = update(next)), 'Reset');
    return next;
  };
  expect(await afterReset('a.ARW', older)).toMatchObject({ exposure: 0, colorFitVersion: 2 });
  expect(await afterReset('a.jpg', older)).not.toHaveProperty('colorFitVersion');
});
