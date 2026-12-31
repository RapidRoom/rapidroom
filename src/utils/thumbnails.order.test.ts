// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Invokes } from '../types/invokes';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { clearThumbnailQueue, markGenerated, requestThumbnails, setPhotosInView } from './thumbnails';

// #1092: what the backend is told about photos that come into view and leave it.
const asked = vi.fn();
const reordered = vi.fn();
const exif = vi.fn();
const grid = {};
/** The next frame, and the answers of the backend to what it sends. */
const frame = async () => {
  await vi.advanceTimersByTimeAsync(20);
};

beforeEach(() => {
  vi.useFakeTimers();
  mockCommand('update_thumbnail_queue', (args) => asked((args as { paths: string[] }).paths));
  mockCommand(Invokes.ReorderThumbnailQueue, (args) => {
    const { first, left } = args as { first: string[]; left: string[] };
    reordered(first, left);
    return left;
  });
  mockCommand(Invokes.ReadExifForPaths, (args) => exif((args as { paths: string[] }).paths) ?? {});
});

afterEach(() => {
  setPhotosInView(grid, []);
  clearThumbnailQueue();
  resetTauriMock();
  vi.useRealTimers();
  vi.clearAllMocks();
});

it('asks for the photos in view before those prepared around them', async () => {
  requestThumbnails(['above-1', 'above-2']);
  requestThumbnails(['view-1', 'view-2']);
  setPhotosInView(grid, ['view-1', 'view-2']);
  await frame();
  expect(asked).toHaveBeenCalledExactlyOnceWith(['view-1', 'view-2', 'above-1', 'above-2']);
  expect(exif).toHaveBeenCalledExactlyOnceWith(['view-1', 'view-2', 'above-1', 'above-2']);
});

it('moves photos that come into view to the front of the queue', async () => {
  requestThumbnails(['a', 'b', 'c']);
  setPhotosInView(grid, ['a']);
  await frame();
  markGenerated('a');
  setPhotosInView(grid, ['b', 'a']);
  await frame();
  expect(reordered).toHaveBeenLastCalledWith(['b'], []);
  expect(asked).toHaveBeenCalledTimes(1);
});

it('leaves out what is scrolled past, before and after it was sent', async () => {
  const passed = requestThumbnails(['passed']);
  requestThumbnails(['view']);
  passed?.();
  await frame();
  expect(asked).toHaveBeenCalledExactlyOnceWith(['view']);

  const later = requestThumbnails(['later']);
  await frame();
  later?.();
  await frame();
  expect(reordered).toHaveBeenLastCalledWith([], ['later']);

  requestThumbnails(['later']);
  await frame();
  expect(asked).toHaveBeenLastCalledWith(['later']);
});

it('keeps a photo that another part of the window still shows', async () => {
  const inGrid = requestThumbnails(['photo']);
  requestThumbnails(['photo']);
  await frame();
  inGrid?.();
  inGrid?.();
  await frame();
  expect(reordered).not.toHaveBeenCalled();
});

it('asks again for a photo that comes back while the queue drops it', async () => {
  let drop = (_dropped: string[]) => {};
  mockCommand(Invokes.ReorderThumbnailQueue, () => new Promise<string[]>((resolve) => (drop = resolve)));
  const passed = requestThumbnails(['photo']);
  await frame();
  passed?.();
  await frame();
  requestThumbnails(['photo']);
  await frame();
  expect(asked).toHaveBeenCalledTimes(2);
  drop(['photo']);
  await frame();
  expect(asked).toHaveBeenCalledTimes(3);
  expect(asked).toHaveBeenLastCalledWith(['photo']);
});

it('reads the camera data of one screen at a time', async () => {
  let answer = () => {};
  exif.mockImplementationOnce(() => new Promise((resolve) => (answer = () => resolve({}))));
  requestThumbnails(['first']);
  await frame();
  const passed = requestThumbnails(['passed']);
  await frame();
  requestThumbnails(['around', 'view']);
  setPhotosInView(grid, ['view']);
  passed?.();
  await frame();
  expect(exif).toHaveBeenCalledExactlyOnceWith(['first']);
  answer();
  await frame();
  expect(exif.mock.calls).toEqual([[['first']], [['view', 'around']]]);
});

it('reads the camera data of a photo that comes back when its thumbnail is there already', async () => {
  let answer = () => {};
  exif.mockImplementationOnce(() => new Promise((resolve) => (answer = () => resolve({}))));
  requestThumbnails(['first']);
  await frame();
  const passed = requestThumbnails(['photo']);
  await frame();
  markGenerated('photo');
  passed?.();
  answer();
  await frame();
  expect(exif).toHaveBeenCalledExactlyOnceWith(['first']);
  requestThumbnails(['photo']);
  await frame();
  expect(exif).toHaveBeenLastCalledWith(['photo']);
});
