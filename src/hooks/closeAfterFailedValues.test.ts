// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import '../i18n';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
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
