import { expect, it } from 'vitest';
import type { ProjectSettings } from '../../types/video';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { createProject, normalizeProject } from './model';

const corrected: Adjustments = {
  ...INITIAL_ADJUSTMENTS,
  lensCorrectionMode: 'manual',
  lensMaker: 'Maker',
  lensModel: 'Lens',
  lensDistortionEnabled: true,
};
const { lensNoZoomOut: _, ...old } = corrected;

it('keeps the framing of old looks and of 2.9 looks in a project that 2.8 saved', () => {
  const project = createProject('Trip', { width: 1920, height: 1080, frameRate: 25 } as unknown as ProjectSettings);
  const looks = { old, current: { ...corrected, lensNoZoomOut: false }, tight: { ...corrected, lensNoZoomOut: true } };
  const opened = normalizeProject({ ...project, version: 2, looks });
  expect(opened?.looks.old.lensNoZoomOut).toBe(true);
  expect(opened?.looks.current.lensNoZoomOut).toBe(false);
  expect(opened?.looks.tight.lensNoZoomOut).toBe(true);
});
