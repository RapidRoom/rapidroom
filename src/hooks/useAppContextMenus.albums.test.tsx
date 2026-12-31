import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useLibraryStore } from '../store/useLibraryStore';
import { Invokes } from '../types/invokes';
import type { Album } from '../types/library';
import type { Option } from '../types/ui';
import { mockCommand, resetTauriMock } from '../test/tauriMock';
import { resetAlbumSyncState } from '../utils/albums';

const { menu } = vi.hoisted(() => ({ menu: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('i18next', () => ({ default: { t: (key: string) => key, language: 'en' } }));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn() } }));

it.each([false, true])('reports a stale removal after a photo move (reused path: %s)', async (reuse) => {
  vi.mocked(toast.error).mockClear();
  resetTauriMock();
  resetAlbumSyncState();
  const source = '/photos/a.NEF';
  const destination = '/moved/a.NEF';
  let revision = 0;
  let album: Album = { type: 'album', id: 'album-1', name: 'Album', images: reuse ? [source, destination] : [source] };
  const snapshot = () => ({ revision, tree: [structuredClone(album)] });
  useLibraryStore.setState({
    activeAlbumId: album.id,
    albumTree: [album],
    cardBrowseRoot: null,
    multiSelectedPaths: [source],
  });
  mockCommand(Invokes.GetAlbumsSnapshot, snapshot);
  const started = Promise.withResolvers<void>();
  const resume = Promise.withResolvers<void>();
  const save = vi.fn(async (args?: Record<string, unknown>) => {
    started.resolve();
    await resume.promise;
    if (args?.expectedRevision !== revision) throw 'ALBUMS_CONFLICT: Albums changed';
    album = (args?.tree as Album[])[0];
    revision++;
    return snapshot();
  });
  mockCommand(Invokes.SaveAlbums, save);

  let actions!: ReturnType<typeof useAppContextMenus>;
  function Probe() {
    actions = useAppContextMenus({} as UseAppContextMenusProps);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  actions.handleThumbnailContextMenu(
    {
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
      clientX: 0,
      clientY: 0,
    } as unknown as MouseEvent<HTMLElement>,
    source,
  );
  const options = menu.mock.calls.at(-1)![2] as Option[];
  const remove = options.find((option) => option.label === 'contextMenus.thumbnail.removeFromAlbum');
  expect(remove?.onClick).toBeDefined();
  const pending = remove!.onClick!();
  await started.promise;
  const moved = reuse ? [destination, source] : [destination];
  album = { ...album, images: moved };
  revision++;
  resume.resolve();
  await pending;

  expect(toast.error).toHaveBeenCalledWith('contextMenus.toasts.failedRemoveImages');
  expect(save).toHaveBeenCalledTimes(1);
  expect(album.images).toEqual(moved);
});
