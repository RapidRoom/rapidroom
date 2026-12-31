// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { DndContext } from '@dnd-kit/core';
import { expect, it, vi } from 'vitest';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useNavigatorStore } from '../../../store/useNavigatorStore';
import type { AlbumItem } from '../../../types/library';
import { AlbumTreeNode } from './FolderTree';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const albums = ['one', 'two', 'three'].map((id) => ({ type: 'album', id, name: id, images: [] }) as AlbumItem);

it('highlights the albums that the menu acts on, the open one among them', async () => {
  useLibraryStore.setState({ albumTree: albums });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      <DndContext>
        {albums.map((item) => (
          <AlbumTreeNode
            key={item.id}
            sectionId="albums"
            item={item}
            expandedGroups={new Set()}
            onToggle={vi.fn()}
            onSelectAlbum={vi.fn()}
            onContextMenu={vi.fn()}
            selectedAlbumId="one"
            showImageCounts={false}
            isLayoutDragging={false}
            targetAlbumId=""
          />
        ))}
      </DndContext>,
    ),
  );
  const row = (id: string) => host.querySelector<HTMLElement>(`[data-nav-id="${id}"]`)!;
  const ctrlClick = (id: string) =>
    act(async () => void row(id).dispatchEvent(new MouseEvent('click', { bubbles: true, ctrlKey: true })));
  // "three" is never chosen: a highlighted row has other classes than it.
  const highlighted = () => ['one', 'two'].map((id) => row(id).className !== row('three').className);

  expect(highlighted()).toEqual([true, false]);
  await ctrlClick('two');
  expect(useNavigatorStore.getState().selectedAlbumIds).toEqual(['one', 'two']);
  expect(highlighted()).toEqual([true, true]);
  // Taking the open album out of the selection also takes its highlight.
  await ctrlClick('one');
  expect(useNavigatorStore.getState().selectedAlbumIds).toEqual(['two']);
  expect(highlighted()).toEqual([false, true]);
  // Opening another album without a click here ends the selection.
  await act(async () => useLibraryStore.setState({ activeAlbumId: 'three' }));
  expect(useNavigatorStore.getState().selectedAlbumIds).toEqual([]);
  await act(async () => root.unmount());
  host.remove();
});
