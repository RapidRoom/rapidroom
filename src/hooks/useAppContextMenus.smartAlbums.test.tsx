import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useLibraryStore } from '../store/useLibraryStore';
import { Invokes } from '../types/invokes';
import { RawStatus, type SmartAlbum } from '../types/library';
import type { Option } from '../types/ui';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { resetAlbumSyncState } from '../utils/albums';

const { menu, editRules, updateRules } = vi.hoisted(() => ({
  menu: vi.fn(),
  editRules: vi.fn(() => true),
  updateRules: vi.fn(async () => {}),
}));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), success: vi.fn(), isActive: () => false }),
}));
vi.mock('../utils/smartAlbums', () => ({
  editSmartAlbumRules: editRules,
  updateSmartAlbumFromCurrentView: updateRules,
}));

const initialLibrary = useLibraryStore.getState();
const smart: SmartAlbum = {
  type: 'smart',
  id: 'smart-1',
  name: 'Smart',
  rules: {
    version: 1,
    scope: { type: 'folder', path: '/photos' },
    filter: { colors: [], rating: 0, rawStatus: RawStatus.All },
    search: { tags: [], text: '', mode: 'OR' },
    sort: { key: 'name', order: 'asc' },
    grouping: 'off',
  },
};

afterEach(() => {
  useLibraryStore.setState(initialLibrary, true);
  resetAlbumSyncState();
  resetTauriMock();
  menu.mockClear();
  editRules.mockClear();
  updateRules.mockClear();
});

function actions(props: Partial<UseAppContextMenusProps> = {}) {
  let actions!: ReturnType<typeof useAppContextMenus>;
  function Probe() {
    actions = useAppContextMenus({
      handleSelectAlbum: vi.fn(async () => true),
      ...props,
    } as UseAppContextMenusProps);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  return actions;
}

const event = {
  preventDefault: vi.fn(),
  stopPropagation: vi.fn(),
  clientX: 0,
  clientY: 0,
} as unknown as MouseEvent<HTMLElement>;

function albumMenu() {
  useLibraryStore.setState({ albumTree: [smart], activeAlbumId: smart.id });
  actions().handleAlbumTreeContextMenu(event, smart);
  return menu.mock.calls.at(-1)![2] as Option[];
}

it('opens saved rules and updates the open smart album from the current view', async () => {
  const options = albumMenu();
  const edit = options.find((option) => option.label === 'library.smartAlbums.editRules')!;
  const update = options.find((option) => option.label === 'library.smartAlbums.updateFromCurrent')!;

  expect(update.disabled).toBe(false);
  await edit.onClick?.();
  await update.onClick?.();

  expect(editRules).toHaveBeenCalledWith(smart);
  expect(updateRules).toHaveBeenCalledWith(smart.id);
});

it('disables manual membership changes for smart albums', () => {
  useLibraryStore.setState({
    albumTree: [smart],
    activeAlbumId: smart.id,
    multiSelectedPaths: ['/photos/a.raw'],
  });
  actions().handleThumbnailContextMenu(event, '/photos/a.raw');
  const options = menu.mock.calls.at(-1)![2] as Option[];
  const add = options.find((option) => option.label === 'contextMenus.thumbnail.addToAlbum');

  expect(add?.submenu?.[0]).toMatchObject({
    disabled: true,
    tooltip: 'library.smartAlbums.manualMembershipDisabled',
  });
  expect(options.some((option) => option.label === 'contextMenus.thumbnail.removeFromAlbum')).toBe(false);
});

it('deletes only the smart rule and never calls a photo file operation', async () => {
  mockCommand(Invokes.AlbumDelete, () => [{ parent: null, item: smart }]);
  mockCommand(Invokes.GetAlbums, () => []);
  const options = albumMenu();
  const deletion = options.find((option) => option.label === 'library.smartAlbums.delete')!;
  const confirm = deletion.submenu?.find((option) => option.label === 'library.smartAlbums.confirmDelete');

  await confirm?.onClick?.();

  expect(invoke).toHaveBeenCalledWith(Invokes.AlbumDelete, { ids: [smart.id] });
  const commands = invoke.mock.calls.map(([command]) => command);
  expect(commands).toEqual([Invokes.AlbumDelete, Invokes.GetAlbums, Invokes.LibraryCounts]);
});
