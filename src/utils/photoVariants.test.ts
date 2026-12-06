import { expect, it } from 'vitest';
import type { ImageFile } from '../types/library';
import { nextVariantPath } from './photoVariants';

const photo = (path: string, is_raw: boolean, group_id: string | null) => ({ path, is_raw, group_id }) as ImageFile;

const list = [
  photo('/p/A.JPG', false, '/p/A'),
  photo('/p/A.ARW', true, '/p/A'),
  photo('/p/B.ARW', true, null),
  photo('/p/C.ARW', true, '/p/C'),
  photo('/p/C.JPG', false, '/p/C'),
  photo('/p/C.HIF', false, '/p/C'),
  { ...photo('/p/C.ARW?vc=ab12cd', true, null), is_virtual_copy: true } as ImageFile,
];

it('flips between a RAW and its JPEG in both directions', () => {
  expect(nextVariantPath(list, '/p/A.ARW')).toBe('/p/A.JPG');
  expect(nextVariantPath(list, '/p/A.JPG')).toBe('/p/A.ARW');
});

it('cycles through every file of the shot, RAW first, then wraps', () => {
  expect(nextVariantPath(list, '/p/C.ARW')).toBe('/p/C.HIF');
  expect(nextVariantPath(list, '/p/C.HIF')).toBe('/p/C.JPG');
  expect(nextVariantPath(list, '/p/C.JPG')).toBe('/p/C.ARW');
});

it('does nothing for a photo with no other variant, or an unknown path', () => {
  expect(nextVariantPath(list, '/p/B.ARW')).toBeNull();
  expect(nextVariantPath(list, '/p/missing.ARW')).toBeNull();
});

it('goes from a virtual copy to the next file of its source, never to another copy', () => {
  expect(nextVariantPath(list, '/p/C.ARW?vc=ab12cd')).toBe('/p/C.HIF');
});

it('keeps a shot in another folder apart', () => {
  const other = [...list, photo('/q/A.ARW', true, '/q/A'), photo('/q/A.JPG', false, '/q/A')];
  expect(nextVariantPath(other, '/q/A.ARW')).toBe('/q/A.JPG');
});
