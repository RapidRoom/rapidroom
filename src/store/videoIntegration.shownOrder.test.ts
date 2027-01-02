import { expect, it, vi } from 'vitest';
import { useLibraryStore } from './useLibraryStore';
import { type ImageFile, SortDirection } from '../types/library';

const added = vi.hoisted(() => vi.fn());
vi.mock('./useVideoStore', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./useVideoStore')>()),
  addMediaToPool: added,
  openProjectMedia: () => [],
}));

it('adds the selection to the open project in the order shown', async () => {
  const { mediaMenu } = await import('./videoIntegration');
  const shown = ['/p/1.jpg', '/p/2.jpg', '/p/10.jpg'];
  useLibraryStore.setState({
    imageList: shown.map((path) => ({ path, modified: 0 }) as unknown as ImageFile),
    sortCriteria: { key: 'name', order: SortDirection.Ascending },
  });
  mediaMenu([], ['/p/10.jpg', '/p/2.jpg', '/p/1.jpg'])[0].onClick?.();
  expect(added).toHaveBeenCalledWith(shown);
});
