// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import CullingView from '../components/panel/library/CullingView';
import { useFileOperations } from './useFileOperations';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useSortedLibrary } from './useSortedLibrary';
import { useLibraryStore } from '../store/useLibraryStore';
import { reviewViewId } from '../store/useReviewStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { resetAlbumSyncState } from '../utils/albums';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import { LibraryDisplayMode, type AppSettings } from '../types/settings';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({
  toast: { error: vi.fn(), info: vi.fn(), success: vi.fn(), warning: vi.fn(), dismiss: vi.fn() },
}));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const [A, B, C, D, E] = ['/p/a.jpg', '/p/b.jpg', '/p/c.jpg', '/p/d.jpg', '/p/e.jpg'];
const [RAW, JPG] = ['/p/b.ARW', '/p/b.JPG'];
const COPY = `${B}?vc=a1b2c3`;
const initial = {
  ui: useUIStore.getState(),
  library: useLibraryStore.getState(),
  settings: useSettingsStore.getState(),
};
const noop = vi.fn();
const state = () => useLibraryStore.getState();
let disk: string[] = [];
let root: Root;
let node: HTMLDivElement;

const image = (path: string) =>
  ({
    path,
    modified: 0,
    rating: 0,
    flag: null,
    tags: null,
    exif: null,
    is_raw: path === RAW,
    is_virtual_copy: path.includes('?vc='),
    group_id: path === RAW || path === JPG ? 'b' : null,
  }) as unknown as ImageFile;

/** As a refresh of the folder does it: photos that are gone also leave the selection. */
const refresh = async () => {
  const listed = new Set(disk);
  state().setLibrary((before) => ({
    imageList: disk.map(image),
    multiSelectedPaths: before.multiSelectedPaths.filter((path) => listed.has(path)),
    libraryActivePath: listed.has(before.libraryActivePath ?? '') ? before.libraryActivePath : null,
  }));
};
const trash = (files: unknown) => {
  const gone = new Set(files as string[]);
  disk = disk.filter((path) => !gone.has(path) && !gone.has(path.split('?vc=')[0]));
  return { trashed: gone.size, notTrashed: [], unfinishedRequests: [], trashError: null, network: false };
};

function Harness() {
  const { displayList: images } = useSortedLibrary();
  const library = useLibraryStore();
  const isCulling = useSettingsStore((s) => s.appSettings?.libraryDisplayMode === LibraryDisplayMode.Cull);
  const { handleDeleteSelected } = useFileOperations(refresh, noop, noop, noop, images);
  useKeyboardShortcuts({
    sortedImageList: images,
    handleBackToLibrary: noop,
    handleDeleteSelected,
    handleDeleteRejected: noop,
    handleGoHome: noop,
    handleImageSelect: noop,
    handlePasteFiles: noop,
    handleZoomChange: noop,
  });
  return isCulling ? (
    <CullingView
      imageList={images}
      multiSelectedPaths={library.multiSelectedPaths}
      activePath={library.libraryActivePath}
      imageRatings={library.imageRatings}
      onImageClick={noop}
      onContextMenu={noop}
    />
  ) : null;
}

const show = async (files: string[], selected: string[], active: string, settings: Partial<AppSettings> = {}) => {
  disk = files;
  useSettingsStore.setState({
    osPlatform: 'linux',
    appSettings: { libraryDisplayMode: LibraryDisplayMode.Cull, ...settings } as AppSettings,
  });
  useLibraryStore.setState({
    imageList: files.map(image),
    multiSelectedPaths: selected,
    libraryActivePath: active,
  });
  await act(async () => root.render(<Harness />));
};
const press = (code: string) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, key: code, bubbles: true, cancelable: true }));
  });
const question = () => useUIStore.getState().confirmModalState;
const choices = () => useUIStore.getState().deleteChoicesModalState;
const answer = (act_: () => void) =>
  act(async () => {
    act_();
    useUIStore.setState({
      confirmModalState: { isOpen: false },
      deleteChoicesModalState: { choices: [], isOpen: false },
    });
  });
const confirm = () => answer(() => question().onConfirm?.());
const sent = (name: string) =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([command]) => command === name)
    .map(([, args]) => args);
const panes = () => [...node.querySelectorAll<HTMLElement>('[data-culling-path]')];
const shown = () => panes().map((pane) => pane.dataset.cullingPath);
const marked = () =>
  panes()
    .filter((pane) => pane.querySelector(':scope > .inset-ring-accent'))
    .map((pane) => pane.dataset.cullingPath);

const planPair = () =>
  mockCommand('plan_delete_choices', ({ paths } = {}) => [
    { choice: 'selected', available: true, files: paths, kept: [] },
    { choice: 'wholeShot', available: true, files: [RAW, JPG], kept: [] },
    { choice: 'rawOnly', available: true, files: [RAW], kept: [JPG] },
    { choice: 'derivativesOnly', available: false, files: [], kept: [] },
  ]);
const PAIRS: Partial<AppSettings> = { grouping: 'raw' };

beforeEach(() => {
  resetTauriMock();
  resetAlbumSyncState();
  vi.mocked(toast.error).mockClear();
  mockCommand('paths_on_network_share', () => false);
  mockCommand('plan_delete_choices', () => null);
  mockCommand('begin_culling_preview_batch', () => undefined);
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [], revision: 0 }));
  mockCommand('delete_files_from_disk', ({ paths } = {}) => trash(paths));
  mockCommand('delete_files_by_choice', ({ expectedFiles } = {}) => trash(expectedFiles));
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  HTMLImageElement.prototype.decode = async () => {};
  Element.prototype.scrollTo = vi.fn() as never;
  useUIStore.setState({ ...initial.ui, activeView: 'library' });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
  useUIStore.setState(initial.ui, true);
  useLibraryStore.setState(initial.library, true);
  useSettingsStore.setState(initial.settings, true);
});

it('takes only the photo with the frame, names it, and keeps the others selected', async () => {
  await show([A, B, C, D, E], [A, B, C, D], B, { cullingSlots: 2 });
  expect(shown()).toEqual([A, B]);
  await press('Delete');
  expect(question().message).toContain('library.delete.onePhoto\n\nb.jpg\n\n');
  expect(state().multiSelectedPaths).toEqual([A, B, C, D]);

  await confirm();
  expect(sent('delete_files_from_disk')).toEqual([{ paths: [B] }]);
  expect(state().multiSelectedPaths).toEqual([A, C, D]);
  expect(shown()).toEqual([A, C]);
  expect(marked()).toEqual([C]);

  await press('Delete');
  await confirm();
  expect(disk).toEqual([A, D, E]);
  expect(marked()).toEqual([D]);
});

it('goes back to the photo before when the last one goes, and on through the folder with one photo', async () => {
  await show([A, B, C, D], [A, C], C);
  await press('Delete');
  await confirm();
  expect(state()).toMatchObject({ multiSelectedPaths: [A], libraryActivePath: A });
  await press('Delete');
  await confirm();
  expect(disk).toEqual([B, D]);
  expect(state()).toMatchObject({ multiSelectedPaths: [B], libraryActivePath: B });
});

it('takes the photo with the frame when the active one is not selected', async () => {
  await show([A, B, C, E], [A, B], E);
  expect(marked()).toEqual([A]);
  await press('Delete');
  await confirm();
  expect(disk).toEqual([B, C, E]);
  expect(state()).toMatchObject({ multiSelectedPaths: [B], libraryActivePath: B });
});

it('takes both files of a pair that is shown as one', async () => {
  planPair();
  await show([A, RAW, JPG, C], [A, RAW, C], RAW, PAIRS);
  expect(shown()).toEqual([A, RAW, C]);
  await press('Delete');
  expect(choices()).toMatchObject({ isOpen: true, isPair: true });
  expect(choices().choices[0].files).toEqual([RAW, JPG]);
  await answer(() => choices().onConfirm?.('selected', [RAW, JPG]));
  expect(sent('delete_files_by_choice')).toEqual([
    { paths: [RAW, JPG], choice: 'selected', expectedFiles: [RAW, JPG] },
  ]);
  expect(state().multiSelectedPaths).toEqual([A, C]);
  expect(marked()).toEqual([C]);
});

it('keeps the frame on the JPEG when only the RAW of the pair goes', async () => {
  planPair();
  await show([A, RAW, JPG, C], [A, RAW, C], RAW, PAIRS);
  await press('Delete');
  await answer(() => choices().onConfirm?.('rawOnly', [RAW]));
  expect(disk).toEqual([A, JPG, C]);
  expect([...state().multiSelectedPaths].sort()).toEqual([A, C, JPG].sort());
  expect(marked()).toEqual([JPG]);
});

it('takes one file of a pair that is shown as two', async () => {
  planPair();
  await show([A, RAW, JPG, C], [A, RAW, JPG], RAW, { grouping: 'off' });
  await press('Delete');
  expect(choices()).toMatchObject({ isOpen: true, isPair: false });
  await answer(() => choices().onConfirm?.('selected', [RAW]));
  expect(sent('delete_files_by_choice')).toEqual([{ paths: [RAW], choice: 'selected', expectedFiles: [RAW] }]);
  expect(state()).toMatchObject({ multiSelectedPaths: [A, JPG], libraryActivePath: JPG });
});

it('takes a virtual copy and leaves its original, and says when the copies go too', async () => {
  await show([A, B, COPY, C], [A, B, COPY], COPY);
  await press('Delete');
  expect(question().message).toContain('library.delete.oneCopy\n\nb.jpg');
  await confirm();
  expect(sent('delete_files_from_disk')).toEqual([{ paths: [COPY] }]);
  expect(state()).toMatchObject({ multiSelectedPaths: [A, B], libraryActivePath: B });

  await show([A, B, COPY, C], [A, B, COPY], B);
  await press('Delete');
  expect(question().message).toContain('library.delete.withCopies\n\nb.jpg');
  await confirm();
  expect(state()).toMatchObject({ multiSelectedPaths: [A], libraryActivePath: A });
});

it('changes nothing when the photo can not be deleted or the user keeps it', async () => {
  mockCommand('delete_files_from_disk', () => Promise.reject(new Error('Read-only file system')));
  await show([A, B, C], [A, B, C], B);
  await press('Delete');
  await confirm();
  expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('Read-only file system'));
  expect(state().multiSelectedPaths).toEqual([A, B, C]);
  expect(marked()).toEqual([B]);

  mockCommand('delete_files_from_disk', () => ({
    trashed: 0,
    notTrashed: [B],
    unfinishedRequests: [B],
    trashError: 'no trash',
    network: true,
  }));
  await press('Delete');
  await act(async () => void question().onConfirm?.());
  expect(question()).toMatchObject({ isOpen: true, confirmOnEnter: false });
  await act(async () => useUIStore.setState({ confirmModalState: { isOpen: false } }));
  expect(sent('delete_files_permanently')).toEqual([]);
  expect(state().multiSelectedPaths).toEqual([A, B, C]);
  expect(marked()).toEqual([B]);
});

it('asks nothing while the drive is offline', async () => {
  useLibraryStore.setState({ offlineFolder: { path: '/p' } as never });
  await show([A, B, C], [A, B, C], B);
  await press('Delete');
  expect(question().isOpen).toBe(false);
  expect(state().multiSelectedPaths).toEqual([A, B, C]);
});

it('asks once, for the last photo, when the frame moves on before the question is there', async () => {
  const answers: Array<(isNetwork: boolean) => void> = [];
  mockCommand('paths_on_network_share', () => new Promise((resolve) => answers.push(resolve)));
  await show([A, B, C], [A, B, C], A);
  await press('Delete');
  await press('ArrowRight');
  await press('Delete');
  await act(async () => answers[1](false));
  expect(question().message).toContain('b.jpg');
  await act(async () => answers[0](false));
  expect(question().message).toContain('b.jpg');
  await confirm();
  expect(disk).toEqual([A, C]);
});

it('takes only the framed photo out of an album and keeps the others selected', async () => {
  const album = { type: 'album' as const, id: 'a1', name: 'Trip', images: [A, B, C] };
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: [structuredClone(album)], revision: 1 }));
  mockCommand(Invokes.SaveAlbums, ({ tree } = {}) => ({ tree, revision: 2 }));
  useLibraryStore.setState({ activeAlbumId: 'a1', albumTree: [album] });
  await show([A, B, C], [A, B, C], B);
  await press('Delete');
  await answer(() => question().onSecondary?.());
  await vi.waitFor(() => expect(state().imageList.map(({ path }) => path)).toEqual([A, C]));
  await vi.waitFor(() => expect(state().multiSelectedPaths).toEqual([A, C]));
  expect(state().libraryActivePath).toBe(C);
  expect(sent('delete_files_from_disk')).toEqual([]);
});

it.each([
  ['the grid', LibraryDisplayMode.Grid, null],
  ['the Culling results', LibraryDisplayMode.Cull, reviewViewId('culling')],
  ['the Duplicates results', LibraryDisplayMode.Cull, reviewViewId('duplicates')],
])('still takes the whole selection in %s', async (_name, libraryDisplayMode, activeAlbumId) => {
  useLibraryStore.setState({ activeAlbumId });
  await show([A, B, C, D], [A, B, C], B, { libraryDisplayMode });
  await press('Delete');
  expect(question().message).toContain('library.delete.several');
  expect(question().message).not.toContain('b.jpg');
  await confirm();
  expect(sent('delete_files_from_disk')).toEqual([{ paths: [A, B, C] }]);
  expect(disk).toEqual([D]);
});
