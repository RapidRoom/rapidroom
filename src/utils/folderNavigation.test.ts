import { expect, it } from 'vitest';
import { neighbourFolderPhoto } from './folderNavigation';

const list = [
  '/lib/a/1.ARW',
  '/lib/a/2.ARW',
  '/lib/b/1.ARW',
  '/lib/a/3.ARW', // a date sort can interleave folders
  '/lib/b/2.ARW',
  '/lib/c/clip.MP4',
  '/lib/d/1.ARW',
].map((path) => ({ path }));

it('goes to the first photo of the next and previous folder', () => {
  expect(neighbourFolderPhoto(list, '/lib/a/2.ARW', 1)).toBe('/lib/b/1.ARW');
  expect(neighbourFolderPhoto(list, '/lib/b/2.ARW', -1)).toBe('/lib/a/1.ARW');
  expect(neighbourFolderPhoto(list, '/lib/b/1.ARW', 1)).toBe('/lib/c/clip.MP4');
});

it('skips folders that have nothing the editor can open', () => {
  const photosOnly = (path: string) => !path.endsWith('.MP4');
  expect(neighbourFolderPhoto(list, '/lib/b/1.ARW', 1, photosOnly)).toBe('/lib/d/1.ARW');
});

it('stops at the first and last folder instead of wrapping', () => {
  expect(neighbourFolderPhoto(list, '/lib/a/1.ARW', -1)).toBeNull();
  expect(neighbourFolderPhoto(list, '/lib/d/1.ARW', 1)).toBeNull();
});

it('does nothing in a single folder or for a photo that is not listed', () => {
  expect(neighbourFolderPhoto([{ path: '/x/1.ARW' }, { path: '/x/2.ARW' }], '/x/1.ARW', 1)).toBeNull();
  expect(neighbourFolderPhoto(list, '/elsewhere/1.ARW', 1)).toBeNull();
});

it('treats a virtual copy as being in its source folder', () => {
  expect(neighbourFolderPhoto(list, '/lib/a/2.ARW?vc=ab12cd', 1)).toBe('/lib/b/1.ARW');
});
