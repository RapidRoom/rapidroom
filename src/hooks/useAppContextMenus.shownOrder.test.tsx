import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';
import { type Album, type ImageFile, SortDirection } from '../types/library';
import type { Option } from '../types/ui';
import { mockCommand, resetTauriMock } from '../test/tauriMock';

const { menu } = vi.hoisted(() => ({ menu: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const shown = ['/p/1.jpg', '/p/2.jpg', '/p/3.jpg', '/p/10.jpg'];
const clicked = ['/p/3.jpg', '/p/10.jpg', '/p/2.jpg', '/p/1.jpg'];

const find = (options: Array<Option>, label: string): Option | undefined => {
  for (const option of options) {
    const found = option.label === label ? option : option.submenu && find(option.submenu as Array<Option>, label);
    if (found) return found;
  }
};

const ui = useUIStore.getState();

const choose = async (label: string) => {
  const option = find(menu.mock.calls.at(-1)![2], label);
  expect(option?.onClick).toBeDefined();
  await option!.onClick!();
};

beforeEach(() => {
  resetTauriMock();
  useUIStore.setState(ui, true);
  const album: Album = { type: 'album', id: 'album-1', name: 'Album', images: [] };
  useLibraryStore.setState({
    albumTree: [album],
    cardBrowseRoot: null,
    imageList: [...shown].reverse().map((path) => ({ path, modified: 0, group_id: null }) as unknown as ImageFile),
    multiSelectedPaths: clicked,
    sortCriteria: { key: 'name', order: SortDirection.Ascending },
  });
  let actions!: ReturnType<typeof useAppContextMenus>;
  function Probe() {
    actions = useAppContextMenus({} as UseAppContextMenusProps);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  actions.handleThumbnailContextMenu(
    { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 0, clientY: 0 } as unknown as MouseEvent<HTMLElement>,
    clicked[0],
  );
});

it('copies, merges and lays out the selection in the order shown', async () => {
  await choose('contextMenus.thumbnail.copyImage');
  expect(useProcessStore.getState().copiedFilePaths).toEqual(shown);
  await choose('contextMenus.merge.focusStack');
  expect(useUIStore.getState().mergeModalState.sourcePaths).toEqual(shown);
  await choose('contextMenus.thumbnail.collage');
  expect(useUIStore.getState().collageModalState.sourceImages.map(({ path }) => path)).toEqual(shown);
  expect(useLibraryStore.getState().multiSelectedPaths).toEqual(clicked);
});

it('merges with the last settings in the order shown', async () => {
  const merged = vi.fn(() => ({ path: '/p/1_Hdr.dng', unalignedCount: 0 }));
  mockCommand(Invokes.ReadBracketFacts, () => [{ merged: null, isWritable: true }]);
  mockCommand(Invokes.MergeHdrInBackground, merged);
  await choose('contextMenus.merge.hdrLastSettings');
  await vi.waitFor(() => expect(merged).toHaveBeenCalledWith(expect.objectContaining({ paths: shown })));
});

it('adds the selection to an album in the order shown', async () => {
  const added = vi.fn();
  mockCommand(Invokes.AddToAlbum, added);
  await choose('Album');
  await vi.waitFor(() => expect(added).toHaveBeenCalled());
  expect(added.mock.calls[0][0]).toMatchObject({ paths: shown });
});

it('stacks the selection in the order shown under the photo clicked first', async () => {
  const stacked = vi.fn(() => []);
  mockCommand(Invokes.EditPhotoStack, stacked);
  await choose('stacks.create');
  await vi.waitFor(() => expect(stacked).toHaveBeenCalled());
  expect(stacked).toHaveBeenCalledWith(
    expect.objectContaining({ paths: ['/p/3.jpg', '/p/1.jpg', '/p/2.jpg', '/p/10.jpg'] }),
  );
});
