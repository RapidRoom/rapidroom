// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import '../../i18n';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { trackPhotoMove } from '../../utils/filterExitUndo';
import { recordRename } from '../../utils/rapidroom/renameSteps';
import { undoLibraryChange } from '../../utils/libraryUndo';
import { useImageLoader } from '../useImageLoader';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let fail: (error: string) => void;

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

async function load(path: string) {
  useEditorStore.setState({ selectedImage: { path, isReady: false } as SelectedImage });
  function Harness() {
    useImageLoader(useRef(null));
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  await settle();
}

beforeEach(() => {
  resetTauriMock();
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: INITIAL_ADJUSTMENTS }));
  mockCommand(Invokes.LoadImage, () => new Promise((_, reject) => (fail = reject)));
  vi.spyOn(toast, 'error').mockImplementation(() => 'error');
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(async () => {
  await act(async () => root.unmount());
  vi.restoreAllMocks();
});

it.each(['before', 'after'])(
  'is quiet about a photo that the app moved, when the load fails %s the move ends',
  async (when) => {
    const path = `/photos/${when}.ARW`;
    useUIStore.setState({ activeView: 'editor' });
    await load(path);
    let moved!: (result: { moved: Record<string, string> }) => void;
    const move = trackPhotoMove(new Promise<{ moved: Record<string, string> }>((resolve) => (moved = resolve)));
    if (when === 'after') await act(async () => void moved({ moved: { [path]: '/dest/photo.ARW' } }));
    await act(async () => fail('No such file or directory'));
    await settle();
    if (when === 'before') await act(async () => void moved({ moved: { [path]: '/dest/photo.ARW' } }));
    await act(async () => void (await move));
    await settle();
    expect(toast.error).not.toHaveBeenCalled();
    expect(useEditorStore.getState().selectedImage).toBeNull();
    // The rename opens it again in the view that it was in.
    expect(useUIStore.getState().activeView).toBe('editor');
  },
);

it('is quiet about a photo whose load fails while an undo swaps its name with another one', async () => {
  const [a, b] = ['/photos/a.ARW', '/photos/b.ARW'];
  const swap = [a, b].map((from, index) => ({ from, to: [b, a][index] }));
  let done!: () => void;
  mockCommand(Invokes.PhotoStamps, () => ({}));
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 0 }));
  mockCommand(
    Invokes.TakeBackRename,
    () => new Promise((resolve) => (done = () => resolve({ outcome: { files: swap, images: swap }, left: [] }))),
  );
  const select = (path: string) =>
    useEditorStore.setState({ selectedImage: { path, isReady: false } as SelectedImage });
  useUIStore.setState({ activeView: 'library', imageSelectHandler: select });
  useLibraryStore.setState({ imageList: [a, b].map((path) => ({ path }) as ImageFile) });
  await load(a);
  recordRename({ files: swap, images: swap });
  const undone = undoLibraryChange();
  await settle();
  await act(async () => fail('No such file or directory'));
  await settle();
  await act(async () => done());
  await act(async () => undone);
  await settle();
  expect(toast.error).not.toHaveBeenCalled();
  expect(useEditorStore.getState().selectedImage?.path).toBe(b);
});

it('still shows a real load error, and goes back to the Library', async () => {
  useUIStore.setState({ activeView: 'editor' });
  await load('/photos/broken.ARW');
  await act(async () => fail('Unsupported file'));
  await settle();
  expect(toast.error).toHaveBeenCalledWith('Can’t open broken.ARW: Unsupported file', expect.anything());
  expect(useUIStore.getState().activeView).toBe('library');
});

it('goes back to the Library when the edits can not be read', async () => {
  useUIStore.setState({ activeView: 'editor' });
  mockCommand(Invokes.LoadMetadata, () => Promise.reject('Input/output error'));
  await load('/photos/unreadable.ARW');
  expect(useEditorStore.getState().selectedImage).toBeNull();
  expect(useUIStore.getState().activeView).toBe('library');
});
