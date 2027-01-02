import { expect, it } from 'vitest';
import uniforms from '../../../src-tauri/src/render/uniforms.rs?raw';
import { INITIAL_MASK_CONTAINER, type MaskContainer } from '../adjustments';
import { isMaskLimitReached, MASK_LIMIT, masksOverLimit } from './maskLimit';

const masks = (count: number, changes: Record<number, Partial<MaskContainer>> = {}) =>
  Array.from({ length: count }, (_, index) => ({
    ...INITIAL_MASK_CONTAINER,
    id: `${index}`,
    subMasks: [{ id: `s${index}` }],
    ...changes[index],
  })) as MaskContainer[];

it('is the number that the picture is rendered with', () => {
  expect(uniforms).toContain(`pub const MAX_MASKS: usize = ${MASK_LIMIT};`);
});

// #1350: these look usual in the list and have no effect.
it('marks the masks that have no effect', () => {
  expect([...masksOverLimit(masks(34))]).toEqual(['32', '33']);
  expect(masksOverLimit(masks(32)).size).toBe(0);
  // A hidden mask and one without parts take no place.
  expect([...masksOverLimit(masks(34, { 3: { visible: false }, 5: { subMasks: [] } }))]).toEqual([]);
  expect([...masksOverLimit(masks(34, { 33: { visible: false } }))]).toEqual(['32']);
});

it('says when no other mask would work', () => {
  expect(isMaskLimitReached(masks(31))).toBe(false);
  expect(isMaskLimitReached(masks(32))).toBe(true);
  expect(isMaskLimitReached(masks(32, { 0: { visible: false } }))).toBe(false);
  expect(isMaskLimitReached(undefined)).toBe(false);
});
