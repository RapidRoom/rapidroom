import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../store/useLibraryStore';
import { useNavigatorStore } from '../store/useNavigatorStore';
import { useUIStore } from '../store/useUIStore';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import type { Option } from '../types/ui';
import { restoreLibraryMetadata, type StepSnapshot } from '../utils/filterExitUndo';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';

const mocks = vi.hoisted(() => ({ menu: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: mocks.menu }) }));
const translate = vi.hoisted(() => (key: string, options?: { err?: unknown }) => [key, options?.err].join(' ').trim());
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: translate }) }));
vi.mock('i18next', () => ({ default: { t: translate, language: 'en' } }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), success: vi.fn(), isActive: vi.fn(), dismiss: vi.fn() }),
}));

const [A, B] = ['/lib/a/1.ARW', '/lib/a/2.ARW'];
const props = { refreshAllFolderTrees: vi.fn(), handleLibraryRefresh: vi.fn() };

/** Drops `source` on /lib/b and clicks an entry of the menu that opens. */
const drop = async (source: { paths: string[] } | { folder: string }, label: string) => {
  let menus!: ReturnType<typeof useAppContextMenus>;
  function Probe() {
    menus = useAppContextMenus(props as unknown as UseAppContextMenusProps);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  menus.handleFolderDrop({ x: 1, y: 1 }, '/lib/b', source);
  const options = mocks.menu.mock.calls.at(-1)![2] as Option[];
  options.find((option) => option.label === `contextMenus.folders.${label}`)!.onClick!();
  await vi.waitFor(() => expect(props.handleLibraryRefresh).toHaveBeenCalled());
  expect(props.refreshAllFolderTrees).toHaveBeenCalled();
};
const listed = () => useLibraryStore.getState().imageList.map(({ path }) => path);

beforeEach(() => {
  resetTauriMock();
  vi.clearAllMocks();
  useUIStore.setState({ libraryRefreshHandler: props.handleLibraryRefresh });
  useNavigatorStore.setState({
    actions: { refreshTrees: props.refreshAllFolderTrees, openView: vi.fn(), openFolder: vi.fn(), openPaths: vi.fn() },
  });
  useLibraryStore.setState({
    currentFolderPath: '/lib/a',
    expandedFolders: new Set(['/lib/a']),
    imageList: [A, B].map((path) => ({ path }) as ImageFile),
    multiSelectedPaths: [A],
  });
});

it('photos moved by dropping them on a folder leave the grid, and undo does not write to the old place', async () => {
  const writes: unknown[] = [];
  mockCommand(Invokes.SetFlagForPaths, (args) => void writes.push(args));
  mockCommand(Invokes.MoveFiles, () => ({ moved: { [A]: '/lib/b/1.ARW' }, error: null }));
  await drop({ paths: [A] }, 'moveFolderHere');
  expect(listed()).toEqual([B]);
  expect(useLibraryStore.getState().multiSelectedPaths).toEqual([]);
  expect(toast.error).not.toHaveBeenCalled();

  const step: StepSnapshot = new Map([[A, { rating: 0, flag: null, color: null, changed: ['flag'] }]]);
  await restoreLibraryMetadata(step);
  expect(writes).toEqual([]);
});

it('a move that fails says so, and only the photos that moved leave the grid', async () => {
  mockCommand(Invokes.MoveFiles, () => ({ moved: { [A]: '/lib/b/1.ARW' }, error: 'Permission denied' }));
  await drop({ paths: [A, B] }, 'moveFolderHere');
  expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedMove Permission denied');
  expect(listed()).toEqual([B]);
});

it('the grid follows an open folder that was dropped on another one', async () => {
  mockCommand(Invokes.MoveFolder, () => '/lib/b/a');
  await drop({ folder: '/lib/a' }, 'moveFolderHere');
  expect(useLibraryStore.getState().currentFolderPath).toBe('/lib/b/a');
  expect([...useLibraryStore.getState().expandedFolders]).toEqual(['/lib/b/a']);
});

it('copying shows its result', async () => {
  const summary = { completed: 1, renamed: 0, identicalSkipped: 0, failed: 0, errors: [], created: ['/lib/b/1.ARW'] };
  mockCommand(Invokes.CopyFiles, () => summary);
  await drop({ paths: [A] }, 'copyFolderHere');
  expect(toast.success).toHaveBeenCalled();
  expect(listed()).toEqual([A, B]);
});
