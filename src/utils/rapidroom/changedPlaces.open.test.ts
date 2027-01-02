// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { debouncedSave, flushEditorDraftForImage, waitForPendingEditorSaves } from '../editorAutosave';
import { nextLibraryUndo, recordLibraryChange } from '../libraryUndo';
import { followChangedPlaces } from './changedPlaces';

const edit = (exposure: number): Adjustments => ({ ...INITIAL_ADJUSTMENTS, exposure });
/** The edits that were saved, by photo. */
const saved: Array<[string, number]> = [];
const opened: string[] = [];

const show = (path: string, exposure: number) => {
  useEditorStore.getState().resetHistory(edit(exposure), path);
  useEditorStore.getState().setEditor({ selectedImage: { path, isReady: true } as SelectedImage });
};

// What the Editor does when another photo is opened in it.
const openPhoto = async (path: string) => {
  const { selectedImage } = useEditorStore.getState();
  if (selectedImage?.path === path) return;
  flushEditorDraftForImage(selectedImage);
  opened.push(path);
  show(path, 9);
};

const change = (exposure: number) => {
  useEditorStore.setState({ adjustments: edit(exposure) });
  debouncedSave(useEditorStore.getState().selectedImage!.path, edit(exposure));
};

const saves = async () => {
  debouncedSave.flush();
  await waitForPendingEditorSaves();
  return saved;
};

beforeEach(() => {
  resetTauriMock();
  debouncedSave.cancel();
  saved.length = 0;
  opened.length = 0;
  invoke.mockClear();
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, (args) => {
    const { path, adjustments } = args as { path: string; adjustments: Adjustments };
    saved.push([path, adjustments.exposure]);
  });
  useUIStore.setState({ activeView: 'editor', imageSelectHandler: vi.fn(openPhoto) });
});

it('the open photo goes along to its new name, and its next change too', async () => {
  show('/p/4.arw', 1);
  await followChangedPlaces({ renamed: { '/p/4.arw': '/p/3.arw', '/p/5.arw': '/p/4.arw' }, gone: ['/p/3.arw'] });
  expect(opened).toEqual(['/p/3.arw']);
  change(2);
  expect(await saves()).toEqual([['/p/3.arw', 2]]);
});

it('a change of the last moment does not go to the photo that has the name now', async () => {
  show('/p/4.arw', 1);
  change(2);
  await followChangedPlaces({ renamed: { '/p/4.arw': '/p/3.arw', '/p/5.arw': '/p/4.arw' }, gone: [] });
  expect((await saves()).filter(([path]) => path === '/p/4.arw')).toEqual([]);
});

it('opens what has the name of a deleted photo now', async () => {
  show('/p/3.arw', 1);
  change(2);
  await followChangedPlaces({ renamed: { '/p/4.arw': '/p/3.arw' }, gone: ['/p/3.arw'] });
  expect(opened).toEqual(['/p/3.arw']);
  expect(await saves()).toEqual([]);
});

it('a virtual copy goes along with its photo', async () => {
  show('/p/4.arw?vc=1', 1);
  await followChangedPlaces({ renamed: { '/p/4.arw': '/p/3.arw' }, gone: [] });
  expect(opened).toEqual(['/p/3.arw?vc=1']);
});

it('another open photo stays as it is, with its change', async () => {
  show('/p/8.arw', 1);
  change(2);
  await followChangedPlaces({ renamed: { '/p/4.arw': '/p/3.arw' }, gone: ['/p/3.arw'] });
  expect(opened).toEqual([]);
  expect(await saves()).toEqual([['/p/8.arw', 2]]);
});

it('an undo does not reach the photo that has the name now', async () => {
  recordLibraryChange({ label: 'Rate', undo: async () => {}, redo: async () => {} });
  await followChangedPlaces({ renamed: { '/p/4.arw': '/p/3.arw' }, gone: [] });
  expect(nextLibraryUndo()).toBeNull();
});
