import { expect, it } from 'vitest';
import { cullingPanePaths } from './cullingPanes';

it('shows the last six selected photos', () => {
  const paths = Array.from({ length: 9 }, (_, i) => `/p${i}.raw`);
  expect(cullingPanePaths(paths)).toEqual(paths.slice(3));
  expect(cullingPanePaths(paths.slice(0, 2))).toEqual(paths.slice(0, 2));
});
