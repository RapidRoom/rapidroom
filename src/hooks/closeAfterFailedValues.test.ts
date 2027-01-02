// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import '../i18n';
import { applyBatchStyle } from '../components/rapidroom/presets/BatchStyleDialog';
import type { Preset } from '../types/editor';
import { clearPersistedHistory, useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { setDenoiseMark } from '../store/useDenoiseQueueStore';
import { startRename } from '../test/renames';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { debouncedSave, prepareEditorDraftForXmpImport } from '../utils/editorAutosave';
import { editStack } from '../utils/photoStacks';
import { queuePhotoWrite } from '../utils/photoWriteQueue';
import { editorCloseGuard } from './useEditorActions';
import { writeKeywords } from './useLibraryActions';

// #1195: closing the app while these are being saved asks when they fail.
const gate = () => {
  let open!: () => void;
  const wait = new Promise<void>((resolve) => (open = resolve));
  return { wait, open };
};
beforeEach(() => {
  resetTauriMock();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  useEditorStore.setState({ selectedImage: null });
  useLibraryStore.setState({ imageList: ['/a.NEF', '/b.NEF'].map((path) => ({ path, tags: null }) as never) });
  mockCommand(Invokes.VideoExistingFiles, (args) => args?.paths);
});

it('keywords: the save fails for all photos', async () => {
  const { wait, open } = gate();
  mockCommand(Invokes.AddKeywordsForPaths, () => wait.then(() => Promise.reject(new Error('disk full'))));
  const write = writeKeywords(['/a.NEF', '/b.NEF'], { add: [['sea']] });
  const ask = vi.fn(async () => false);
  const guard = editorCloseGuard(ask);
  open();
  await guard;
  await write;
  expect(ask).toHaveBeenCalledTimes(1);
});
it('keywords: the save fails for one photo', async () => {
  const { wait, open } = gate();
  mockCommand(Invokes.AddKeywordsForPaths, () => wait.then(() => [{ path: '/b.NEF', reason: 'disk full' }]));
  const write = writeKeywords(['/a.NEF', '/b.NEF'], { add: [['sea']] });
  const ask = vi.fn(async () => false);
  const guard = editorCloseGuard(ask);
  open();
  await guard;
  await write;
  expect(ask).toHaveBeenCalledTimes(1);
});
it('keywords: saved, no question', async () => {
  mockCommand(Invokes.AddKeywordsForPaths, () => []);
  void writeKeywords(['/a.NEF'], { add: [['sea']] });
  const ask = vi.fn(async () => false);
  await expect(editorCloseGuard(ask)).resolves.toBe(true);
  expect(ask).not.toHaveBeenCalled();
});
it('a keyword for a photo that can not be read', async () => {
  useLibraryStore.setState({ imageList: [{ path: '/a.NEF', tags: null, is_pending: true } as never] });
  const { wait, open } = gate();
  mockCommand(Invokes.ReadPendingValues, () => wait.then(() => []));
  const write = writeKeywords(['/a.NEF'], { add: [['sea']] });
  const ask = vi.fn(async () => false);
  const guard = editorCloseGuard(ask);
  open();
  await guard;
  await write;
  expect(ask).toHaveBeenCalledTimes(1);
});
it('keywords that are taken back because the second half failed', async () => {
  const { wait, open } = gate();
  mockCommand(Invokes.AddKeywordsForPaths, () => []);
  mockCommand(Invokes.RemoveKeywordsForPaths, () => wait.then(() => Promise.reject(new Error('disk full'))));
  const write = writeKeywords(['/a.NEF'], { add: [['sea']], remove: [['sky']] });
  const ask = vi.fn(async () => false);
  const guard = editorCloseGuard(ask);
  open();
  await guard;
  await expect(write).resolves.toBe(false);
  expect(ask).toHaveBeenCalledTimes(1);
});

const ended = async (guard: Promise<boolean>) => {
  const open = Symbol();
  return (await Promise.race([guard, new Promise((resolve) => setTimeout(resolve, 20, open))])) !== open;
};
it.each([
  ['a stack', Invokes.EditPhotoStack as string, () => editStack(['/a.NEF', '/b.NEF'], 'stack')],
  ['a denoise mark', 'set_denoise_mark', () => setDenoiseMark(true, ['/a.NEF', '/b.NEF'])],
])('%s that waits for a rename is saved first, and asks when it fails', async (_name, command, give) => {
  const saved = vi.fn<(args?: Record<string, unknown>) => unknown>(() => []);
  mockCommand('denoise_mark_status', () => ({}));
  mockCommand(command, saved);
  const ask = vi.fn(async () => false);
  let end = startRename({ '/a.NEF': '/c.NEF' });
  void give();
  let guard = editorCloseGuard(ask);
  expect(await ended(guard)).toBe(false);
  end();
  await expect(guard).resolves.toBe(true);
  expect(saved.mock.calls[0][0]).toMatchObject({ paths: ['/c.NEF', '/b.NEF'] });
  expect(ask).not.toHaveBeenCalled();

  saved.mockRejectedValue(new Error('disk full'));
  end = startRename({ '/a.NEF': '/c.NEF' });
  void give();
  guard = editorCloseGuard(ask);
  end();
  await guard;
  expect(ask).toHaveBeenCalledTimes(1);
});
it('what waits for an import is saved first', async () => {
  const pause = await prepareEditorDraftForXmpImport();
  const write = vi.fn(async () => {});
  void queuePhotoWrite('/a.NEF', write);
  const guard = editorCloseGuard(vi.fn(async () => false));
  expect(await ended(guard)).toBe(false);
  pause.finish([]);
  await expect(guard).resolves.toBe(true);
  expect(write).toHaveBeenCalledTimes(1);
});
it('Clear History that waits for an edit to be saved comes before the close', async () => {
  const { wait, open } = gate();
  const clear = vi.fn(() => null);
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => wait.then(() => null));
  mockCommand(Invokes.ReadEditHistory, () => ({ history: null, warning: null, writable: true }));
  mockCommand(Invokes.HistoryClear, clear);
  debouncedSave('/a.NEF', { ...INITIAL_ADJUSTMENTS, exposure: 1 });
  void clearPersistedHistory('/a.NEF');
  const guard = editorCloseGuard(vi.fn(async () => false));
  open();
  await expect(guard).resolves.toBe(true);
  expect(clear).toHaveBeenCalledTimes(1);
});
it('a Style on many photos that waits for an edit to be saved comes before the close', async () => {
  const { wait, open } = gate();
  const saved = { saved: '', adjustments: null, record: null, size: null, cameraModel: null };
  const write = vi.fn(() => ({ succeeded: ['/b.NEF'], failed: [] }));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => wait.then(() => null));
  mockCommand('read_batch_style_photo', () => saved);
  mockCommand('write_batch_style_photos', write);
  debouncedSave('/a.NEF', { ...INITIAL_ADJUSTMENTS, exposure: 1 });
  debouncedSave.flush();
  const style: Preset = { id: 's', name: 'S', presetType: 'style', adjustments: { contrast: 1 } };
  const signal = new AbortController().signal;
  const applied = applyBatchStyle(['/b.NEF'], style, { signal, progress: () => {}, confirm: async () => true });
  const guard = editorCloseGuard(vi.fn(async () => false));
  open();
  await expect(guard).resolves.toBe(true);
  expect(write).toHaveBeenCalledTimes(1);
  await applied;
});
