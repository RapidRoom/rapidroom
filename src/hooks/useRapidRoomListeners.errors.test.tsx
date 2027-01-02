// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { expect, it, vi } from 'vitest';
import { useRapidRoomListeners } from './useRapidRoomListeners';
import { emit, mockCommand } from '../test/tauriMock';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function Harness() {
  useRapidRoomListeners();
  return null;
}

it('reports errors that repeat for every photo or folder once', async () => {
  vi.spyOn(i18n, 't').mockImplementation(((key: string) => key) as typeof i18n.t);
  const error = vi.spyOn(toast, 'error').mockReturnValue(1);
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));

  await act(async () => {
    for (let photo = 0; photo < 1000; photo++) {
      await emit('thumbnail-generation-error', { path: `/p/${photo}.jpg`, reason: 'No space left on device' });
    }
    await emit('indexing-error', 'Permission denied');
    await emit('indexing-error', 'Permission denied');
  });

  expect(error.mock.calls.map(([message]) => message)).toEqual([
    'library.thumbnailCacheFailed',
    'library.aiTaggingFolderUnreadable',
  ]);
  await act(async () => root.unmount());
});

it('says how many photos the undo of a keyword change could not reach', async () => {
  vi.spyOn(i18n, 't').mockImplementation(
    ((key: string, options?: object) => `${key} ${JSON.stringify(options)}`) as unknown as typeof i18n.t,
  );
  const warning = vi.spyOn(toast, 'warning').mockReturnValue(1);
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));

  await act(async () => {
    await emit('keyword-undo-skipped', { photos: 3, name: 'Anna' });
  });

  expect(warning.mock.calls).toEqual([['library.keywordUndoSkipped {"photos":3,"name":"Anna"}', { autoClose: false }]]);
  await act(async () => root.unmount());
});

it('says what an interrupted rename left, from before the window was there and from later', async () => {
  vi.spyOn(i18n, 't').mockImplementation(
    ((key: string, options?: object) => `${key} ${JSON.stringify(options)}`) as unknown as typeof i18n.t,
  );
  const warning = vi.spyOn(toast, 'warning').mockReturnValue(1);
  warning.mockClear();
  const hidden = '.rrrename-7-0-0.tmp = A.ARW';
  let waiting = [{ reason: 'filesLeft', folder: '/photos/a', files: [hidden] }];
  mockCommand('take_rename_notices', () => waiting.splice(0));
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));
  waiting = [{ reason: 'albums', folder: '/photos/b', files: [] }];
  await act(async () => {
    await emit('rename-unfinished');
    await emit('rename-unfinished');
  });

  expect(warning.mock.calls).toEqual([
    [`library.renameUnfinished.filesLeft {"folder":"/photos/a"} (${hidden})`, { autoClose: false }],
    ['library.renameUnfinished.albums {"folder":"/photos/b"}', { autoClose: false }],
  ]);
  await act(async () => root.unmount());
});

it('names damaged files once, those from before the window was there too', async () => {
  vi.spyOn(i18n, 't').mockImplementation(
    ((key: string, options?: object) => `${key} ${JSON.stringify(options)}`) as unknown as typeof i18n.t,
  );
  const warning = vi.spyOn(toast, 'warning').mockReturnValue(1);
  warning.mockClear();
  const jobs = { reason: 'damaged', file: '/d/ai_jobs.json', copy: '/d/ai_jobs.json.damaged-2027-01-02-061500' };
  const empty = { reason: 'emptyEdits', file: '/p/A.ARW.rrdata', copy: null };
  let waiting = [jobs, empty];
  mockCommand('take_damaged_files', () => waiting.splice(0));
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));
  waiting = [{ ...jobs, reason: 'importRecord' }];
  await act(async () => {
    await emit('own-files-damaged');
    await emit('own-files-damaged');
  });

  expect(warning.mock.calls.map(([message]) => message)).toEqual([
    `library.damagedFiles.damaged {"files":"${jobs.copy}"}`,
    `library.damagedFiles.emptyEdits {"files":"${empty.file}"}`,
    `library.damagedFiles.importRecord {"files":"${jobs.copy}"}`,
  ]);
  await act(async () => root.unmount());
});
