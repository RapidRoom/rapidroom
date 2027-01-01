import { expect, it } from 'vitest';
import { conflictingActions } from './keybindConflicts';

it('warns when the user gives a photo shortcut and a mask shortcut the same key', () => {
  expect(conflictingActions({ toggle_crop: ['KeyO'] })).toContain('toggle_mask_overlay');
  expect(conflictingActions({ toggle_mask_overlay: ['KeyS'] })).toEqual(
    new Set(['toggle_crop', 'toggle_mask_overlay']),
  );
});

it('has no warning for the default keys, for an empty shortcut and for a key of the video editor', () => {
  expect(conflictingActions(undefined)).toEqual(new Set());
  expect(conflictingActions({ toggle_crop: [], toggle_mask_overlay: ['KeyJ'] })).not.toContain('video_jump_back');
});

it('lets the Masks and the Inpainting panel use the same key, which never work at the same time', () => {
  expect(conflictingActions({ toggle_mask_overlay: ['KeyY'], toggle_spots_view: ['KeyY'] })).toEqual(new Set());
  expect(conflictingActions({ toggle_spots_view: ['KeyS'] })).toEqual(new Set(['toggle_crop', 'toggle_spots_view']));
});
