// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { expect, it, vi } from 'vitest';
import '../../i18n';
import { emit, mockCommand } from '../../test/tauriMock';
import { useLibraryNavigator } from '../useLibraryNavigator';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('an import names the files whose time it could not save, and says of how many', async () => {
  await i18n.changeLanguage('en');
  mockCommand('get_folder_tree', () => null);
  vi.spyOn(console, 'error').mockImplementation(() => {});
  const error = vi.spyOn(toast, 'error');
  function Harness() {
    useLibraryNavigator({
      handleSelectAlbum: vi.fn(),
      handleSelectSubfolder: vi.fn(),
      refreshAllFolderTrees: vi.fn(),
    });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  const finish = (id: string, times: object) => {
    const report = { matched: 3, updates: 0, cancelled: false, ...times };
    const job = { id, kind: 'import', label: 'Trip', state: 'finished', current: 3, total: 3 };
    return act(() => emit('library-job', { ...job, detail: JSON.stringify(report) }));
  };
  await finish('1', { timesSaved: 3 });
  expect(error).not.toHaveBeenCalled();
  const unsaved = (name: string) => ({ path: `/p/${name}`, reason: 'Permission denied' });
  await finish('2', { timesSaved: 1, unsavedTimes: [unsaved('1.ARW'), unsaved('2.JPG')] });
  expect(error.mock.calls).toEqual([['Not saved: 2 of 3 photos. 1.ARW & 2.JPG: Permission denied']]);
  await act(async () => root.unmount());
});
