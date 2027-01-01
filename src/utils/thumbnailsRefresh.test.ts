import { beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { markGenerated, refreshThumbnailsInView, requestThumbnails } from './thumbnails';

const invoke = vi.hoisted(() => vi.fn((..._args: unknown[]) => Promise.resolve({})));
vi.mock('@tauri-apps/api/core', () => ({ invoke, convertFileSrc: (path: string) => path }));

const queued = () =>
  invoke.mock.calls.filter(([command]) => command === 'update_thumbnail_queue').map(([, args]) => args);

beforeEach(() => {
  invoke.mockClear();
  vi.stubGlobal('requestAnimationFrame', (run: () => void) => (run(), null));
  useEditorStore.setState({ selectedImage: null });
  useLibraryStore.setState({
    offlineFolder: null,
    libraryActivePath: '/b.ARW',
    imageList: ['/a.ARW', '/b.ARW', '/c.ARW'].map((path) => ({ path })) as never,
  });
});

it('asks again for photos that already have a thumbnail, the current one first', () => {
  markGenerated('/a.ARW');
  requestThumbnails(['/a.ARW']);
  expect(queued()).toEqual([]);
  refreshThumbnailsInView();
  expect(queued()).toEqual([{ paths: ['/b.ARW', '/a.ARW', '/c.ARW'] }]);
  // One outside the refreshed range is asked for once it is scrolled to.
  requestThumbnails(['/a.ARW']);
  expect(queued()).toHaveLength(2);
});
