import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useLibraryStore } from '../store/useLibraryStore';
import { useNavigatorStore } from '../store/useNavigatorStore';
import type { FolderNode } from '../types/library';
import type { Option } from '../types/ui';

const mocks = vi.hoisted(() => ({ menu: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: mocks.menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const initialLibrary = useLibraryStore.getState();
const initialNavigator = useNavigatorStore.getState();
afterEach(() => {
  useLibraryStore.setState(initialLibrary, true);
  useNavigatorStore.setState(initialNavigator, true);
});

const event = { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 1, clientY: 1 };

function folderMenu(path: string): (string | undefined)[] {
  function Probe() {
    const menus = useAppContextMenus({} as unknown as UseAppContextMenusProps);
    menus.handleFolderTreeContextMenu(event as unknown as MouseEvent<HTMLElement>, path);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  return (mocks.menu.mock.calls.at(-1)![2] as Option[]).map((option) => option.label);
}

const root = (path: string, state: 'online' | 'offline') => ({
  id: path,
  name: path,
  path,
  state,
  photoCount: 1,
  scanning: false,
});
const node = (path: string, offline: boolean): FolderNode => ({ path, name: path, isDir: true, children: [], offline });
const READ_ONLY = ['contextMenus.folders.refresh', 'library.offline.actionUnavailable'];

describe('folder menu of an offline folder that is not open', () => {
  it('offers no file actions for an offline root or a folder in it, but can still remove the root', () => {
    useLibraryStore.setState({ rootPaths: ['/nas'], offlineFolder: null, currentFolderPath: '/home' });
    useNavigatorStore.setState({ roots: [root('/nas', 'offline'), root('/nas/local', 'online')] });
    expect(folderMenu('/nas')).toEqual([...READ_ONLY, 'contextMenus.folders.removeRoot']);
    expect(folderMenu('/nas/japan')).toEqual(READ_ONLY);
    expect(folderMenu('/nas/local')).toContain('contextMenus.folders.importImages');
    expect(folderMenu('/nas2')).toContain('contextMenus.folders.deleteFolder');
  });

  it('offers no file actions for a folder the tree marks offline', () => {
    useLibraryStore.setState({ folderTrees: [node('/usb', true), node('/home', false)] });
    expect(folderMenu('/usb')).toEqual(READ_ONLY);
    expect(folderMenu('/home')).toContain('contextMenus.folders.newFolder');
  });
});
