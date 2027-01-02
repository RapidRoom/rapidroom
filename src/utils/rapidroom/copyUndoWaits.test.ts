// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import '../../i18n';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { debouncedSave } from '../editorAutosave';
import { writeKeywords } from '../../hooks/useLibraryActions';
import { copyFilesInto, copyFolder } from '../libraryOps';
import { undoLibraryChange, useLibraryHistory } from '../libraryUndo';

const order: string[] = [];
const outcome = { trashed: 1, notTrashed: [], unfinishedRequests: [], trashError: null, network: false, changed: [] };
beforeEach(() => {
  resetTauriMock();
  order.length = 0;
  vi.spyOn(console, 'error').mockImplementation(() => {});
  useLibraryHistory.setState({ past: [], future: [] });
  useLibraryStore.setState({ imageList: [{ path: '/b/1.NEF', tags: null } as never] });
  useEditorStore.setState({ selectedImage: null });
  mockCommand(Invokes.VideoExistingFiles, (args) => args?.paths);
  mockCommand(Invokes.CopyFiles, () => ({
    completed: 1,
    renamed: 0,
    identicalSkipped: 0,
    failed: 0,
    errors: [],
    created: ['/b/1.NEF'],
  }));
  mockCommand(Invokes.CopyFolder, () => '/b');
  mockCommand('undo_copied_files', () => (order.push('undo'), outcome));
  mockCommand('undo_copied_folder', () => (order.push('undo'), outcome));
  const slow = (name: string) => () => new Promise((resolve) => setTimeout(() => resolve((order.push(name), [])), 150));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, slow('edit'));
  mockCommand(Invokes.AddKeywordsForPaths, slow('keywords'));
});
for (const [name, copy] of [
  ['files', () => copyFilesInto(['/a/1.NEF'], '/b')],
  ['folder', () => copyFolder('/a/b', '/')],
] as const) {
  it(`${name}: an edit that is being saved lands before the undo`, async () => {
    await copy();
    debouncedSave('/b/1.NEF', { ...INITIAL_ADJUSTMENTS, exposure: 1 });
    debouncedSave.flush();
    await undoLibraryChange();
    expect(order).toEqual(['edit', 'undo']);
  });
  it(`${name}: keywords that are being saved land before the undo`, async () => {
    await copy();
    void writeKeywords(['/b/1.NEF'], { add: [['sea']] });
    await undoLibraryChange();
    expect(order).toEqual(['keywords', 'undo']);
  });
}
it('an edit made while the undo runs reaches the copy that stays, also next to one that goes', async () => {
  const saved: unknown[] = [];
  mockCommand(Invokes.CopyFiles, () => ({
    completed: 2,
    renamed: 0,
    identicalSkipped: 0,
    failed: 0,
    errors: [],
    created: ['/b/1.NEF', '/b/1.DNG'],
  }));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, (args) => void saved.push(args?.path));
  mockCommand('undo_copied_files', () => {
    for (const path of ['/b/1.NEF', '/b/1.DNG']) {
      debouncedSave(path, { ...INITIAL_ADJUSTMENTS, exposure: 1 });
      debouncedSave.flush();
    }
    expect(saved).toEqual([]);
    return { ...outcome, changed: ['/b/1.DNG'] };
  });
  await copyFilesInto(['/a/1.NEF', '/a/1.DNG'], '/b');
  await undoLibraryChange();
  await vi.waitFor(() => expect(saved).toEqual(['/b/1.DNG']));
});
