import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../store/useEditorStore';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS } from './adjustments';
import {
  debouncedSave,
  flushEditorDraftForImage,
  holdEditorSaves,
  isEditorDraftSaved,
  markEditorDraftLoaded,
  prepareEditorDraftForXmpImport,
  prepareEditorDraftsForBatch,
} from './editorAutosave';
import { queuePhotoWrite, registerPhotoWriteIntent } from './photoWriteQueue';

const image = { path: '/a.jpg', isReady: true } as SelectedImage;
const saves = () => invoke.mock.calls.filter(([command]) => command === 'save_metadata_and_update_thumbnail').length;

beforeEach(() => {
  vi.useFakeTimers();
  resetTauriMock();
  mockCommand('save_metadata_and_update_thumbnail', () => null);
  useEditorStore.getState().setEditor({ selectedImage: image });
  useEditorStore.getState().resetHistory(structuredClone(INITIAL_ADJUSTMENTS), image.path);
});

afterEach(() => {
  debouncedSave.cancel();
  vi.useRealTimers();
});

// An undo queues its save at once, for the History, and again from the Editor's timer. When a Library
// undo flushed the first one, the second came after it and overwrote what it had put back.
it('saves an edit once when a command flushes it between its two save requests', async () => {
  const adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
  useEditorStore.getState().setEditor({ adjustments });
  debouncedSave(image.path, adjustments);
  flushEditorDraftForImage(image);
  expect(saves()).toBe(1);
  debouncedSave(image.path, adjustments);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saves()).toBe(1);

  const next = { ...adjustments, exposure: 2 };
  debouncedSave(image.path, next);
  debouncedSave(image.path, adjustments);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saves()).toBe(2);
});

const edit = (exposure: number) => ({ ...INITIAL_ADJUSTMENTS, exposure });
const open = (path: string, adjustments = edit(0)) => {
  const selectedImage = { path, isReady: true } as SelectedImage;
  markEditorDraftLoaded(path, adjustments);
  useEditorStore.getState().setEditor({ selectedImage, adjustments });
  return selectedImage;
};
const change = (adjustments: ReturnType<typeof edit>) => {
  useEditorStore.getState().setEditor({ adjustments });
  debouncedSave(useEditorStore.getState().selectedImage!.path, adjustments);
};
const saved = () =>
  invoke.mock.calls
    .filter(([command]) => command === 'save_metadata_and_update_thumbnail')
    .map(([, args]) => {
      const { path, adjustments } = args as { path: string; adjustments: { exposure: number } };
      return `${path} ${adjustments.exposure}`;
    });
const swapped = (path: string) => ({ '/a.jpg': '/b.jpg', '/b.jpg': '/a.jpg' })[path] ?? path;

it('two photos that swap names while an edit is saved: the other one is not written', async () => {
  const release = await holdEditorSaves(open('/a.jpg'), ['/a.jpg', '/b.jpg']);
  change(edit(1));
  await vi.advanceTimersByTimeAsync(400);
  let endSave = () => {};
  mockCommand('save_metadata_and_update_thumbnail', () => new Promise<void>((resolve) => (endSave = resolve)));
  // As after a rename: nothing is open until the photo that has the name now is loaded.
  useEditorStore.getState().setEditor({ selectedImage: null });
  release(swapped, ['/a.jpg', '/b.jpg']);
  await vi.advanceTimersByTimeAsync(10);
  const other = open('/a.jpg');
  expect(isEditorDraftSaved('/a.jpg')).toBe(true);
  flushEditorDraftForImage(other);

  endSave();
  await vi.advanceTimersByTimeAsync(10);
  expect(isEditorDraftSaved('/a.jpg')).toBe(true);
  flushEditorDraftForImage(other);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual(['/b.jpg 1']);
});

it('an edit stays when its photo gives its name to another one while an XMP import reads that', async () => {
  open('/a.jpg');
  const pausing = prepareEditorDraftForXmpImport();
  change(edit(1));
  const pause = await pausing;
  const release = await holdEditorSaves(null, ['/a.jpg', '/b.jpg']);
  open('/c.jpg');
  // The files have their new names, the rename itself still runs.
  pause.finish(['/a.jpg']);
  release(swapped, ['/a.jpg', '/b.jpg']);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual(['/b.jpg 1']);
});

it('an edit stays when its photo got the name of one that an XMP import had read before', async () => {
  open('/a.jpg');
  const pause = await prepareEditorDraftForXmpImport();
  change(edit(1));
  prepareEditorDraftsForBatch(['/a.jpg']);
  const release = await holdEditorSaves(null, ['/a.jpg', '/b.jpg']);
  open('/c.jpg');
  release(swapped, ['/a.jpg', '/b.jpg']);
  pause.finish(['/b.jpg']);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual(['/b.jpg 1']);
});

it('an XMP import still replaces an edit made before it', async () => {
  open('/a.jpg');
  change(edit(1));
  const pause = await prepareEditorDraftForXmpImport();
  flushEditorDraftForImage({ path: '/a.jpg', isReady: true } as SelectedImage);
  open('/c.jpg');
  pause.finish(['/a.jpg']);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual([]);
});

it('an undo right after an XMP import that kept a newer edit reaches the file', async () => {
  const before = edit(0);
  const image = open('/a.jpg', before);
  const pause = await prepareEditorDraftForXmpImport();
  change(edit(1));
  // The import wrote its values into the file, and the edit comes after them.
  expect(pause.hasNewerDraft('/a.jpg')).toBe(true);
  pause.finish([]);
  useEditorStore.getState().setEditor({ adjustments: before });
  flushEditorDraftForImage(image);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual(['/a.jpg 0']);
});

it('an edit that an XMP import holds back is saved when its photo is renamed and that is undone meanwhile', async () => {
  open('/a.jpg');
  const pause = await prepareEditorDraftForXmpImport();
  change(edit(1));
  const release = await holdEditorSaves(null, ['/a.jpg']);
  release((path) => (path === '/a.jpg' ? '/new.jpg' : path), ['/new.jpg']);
  open('/c.jpg');
  const back = await holdEditorSaves(null, ['/new.jpg']);
  back((path) => (path === '/new.jpg' ? '/a.jpg' : path), ['/a.jpg']);
  pause.finish([]);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual(['/a.jpg 1']);
});

it.each([
  { what: 'gets a new name', follow: (path: string) => (path === '/a.jpg' ? '/new.jpg' : path), named: ['/new.jpg'] },
  { what: 'stays where it is', follow: (path: string) => path, named: undefined },
])('an XMP import still replaces an edit made before it when its photo then $what', async ({ follow, named }) => {
  open('/a.jpg');
  change(edit(1));
  const pause = await prepareEditorDraftForXmpImport();
  flushEditorDraftForImage({ path: '/a.jpg', isReady: true } as SelectedImage);
  open('/c.jpg');
  const release = await holdEditorSaves(null, ['/a.jpg']);
  pause.finish(['/a.jpg']);
  release(follow, named);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual([]);
});

it('an XMP import still replaces an edit that a batch command queued during it when its photo then gets a new name', async () => {
  open('/a.jpg');
  change(edit(1));
  const pause = await prepareEditorDraftForXmpImport();
  flushEditorDraftForImage({ path: '/a.jpg', isReady: true } as SelectedImage);
  prepareEditorDraftsForBatch(['/a.jpg']);
  open('/c.jpg');
  const release = await holdEditorSaves(null, ['/a.jpg']);
  expect(pause.hasNewerDraft('/a.jpg')).toBe(false);
  pause.finish(['/a.jpg']);
  release((path) => (path === '/a.jpg' ? '/new.jpg' : path), ['/new.jpg']);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saved()).toEqual([]);
});

it.each([
  {
    what: 'its old name stays free',
    follow: (path: string) => (path === '/a.jpg' ? '/new.jpg' : path),
    now: '/new.jpg',
    wins: false,
  },
  { what: 'its old name goes to another photo', follow: swapped, now: '/b.jpg', wins: true },
])(
  'a Style given before an XMP import, when its photo is renamed during it and $what',
  async ({ follow, now, wins }) => {
    const adjustments = edit(1);
    open('/a.jpg', adjustments);
    const intent = registerPhotoWriteIntent('/a.jpg', adjustments);
    const pause = await prepareEditorDraftForXmpImport();
    const write = vi.fn(async () => {});
    const onConsumed = vi.fn(async () => {});
    void queuePhotoWrite('/a.jpg', write, adjustments, onConsumed, intent);
    open('/c.jpg');
    const release = await holdEditorSaves(null, ['/a.jpg', '/b.jpg']);
    pause.finish(['/a.jpg']);
    release(follow, [follow('/a.jpg'), follow('/b.jpg')]);
    await vi.advanceTimersByTimeAsync(1000);
    intent.release();
    expect(write.mock.calls).toEqual(wins ? [[now]] : []);
    expect(onConsumed.mock.calls).toEqual(wins ? [] : [[now]]);
  },
);

it('a second XMP import replaces a Style that the first one kept because of a rename', async () => {
  const adjustments = edit(1);
  open('/a.jpg', adjustments);
  const intent = registerPhotoWriteIntent('/a.jpg', adjustments);
  const first = await prepareEditorDraftForXmpImport();
  open('/c.jpg');
  const release = await holdEditorSaves(null, ['/a.jpg', '/b.jpg']);
  first.finish(['/a.jpg']);
  release((path) => path, ['/a.jpg']);
  (await prepareEditorDraftForXmpImport()).finish(['/a.jpg']);
  const write = vi.fn(async () => {});
  const onConsumed = vi.fn(async () => {});
  await queuePhotoWrite('/a.jpg', write, adjustments, onConsumed, intent);
  intent.release();
  expect(write).not.toHaveBeenCalled();
  expect(onConsumed).toHaveBeenCalledWith('/a.jpg');
});
