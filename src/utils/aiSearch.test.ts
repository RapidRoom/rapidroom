import { describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn() } }));
vi.mock('i18next', () => ({ default: { t: (key: string) => key } }));

import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { findSimilar, searchByDescription, toSimilaritySearch } from './aiSearch';
import { useLibraryStore } from '../store/useLibraryStore';

const image = (path: string, modified = 0) => ({ path, modified }) as never;

describe('AI search helpers', () => {
  it('turns backend matches into a score map', () => {
    expect(
      toSimilaritySearch('image', '/a.jpg', {
        matches: [
          { path: '/a.jpg', score: 1 },
          { path: '/b.jpg', score: 0.8 },
        ],
        indexed: 2,
        total: 3,
      }),
    ).toEqual({
      kind: 'image',
      query: '/a.jpg',
      scores: { '/a.jpg': 1, '/b.jpg': 0.8 },
      indexed: 2,
      total: 3,
      weak: false,
    });
  });

  it('searches the photos in view and keeps the result for that folder only', async () => {
    useLibraryStore.setState({
      imageList: [image('/f/a.jpg', 1700000000), image('/f/b.jpg', 1700000050)],
      currentFolderPath: '/f',
    });
    vi.mocked(invoke).mockResolvedValueOnce({ matches: [{ path: '/f/b.jpg', score: 0.3 }], indexed: 2, total: 2 });

    expect(await searchByDescription('  red car ')).toBe(true);
    expect(invoke).toHaveBeenCalledWith('search_images_by_text', {
      query: 'red car',
      photos: [
        { path: '/f/a.jpg', modified: 1700000000 },
        { path: '/f/b.jpg', modified: 1700000050 },
      ],
    });
    expect(useLibraryStore.getState().similaritySearch?.scores).toEqual({ '/f/b.jpg': 0.3 });

    useLibraryStore.setState({ currentFolderPath: '/g' });
    expect(useLibraryStore.getState().similaritySearch).toBeNull();
  });

  it('reports a missing model without changing the view', async () => {
    useLibraryStore.setState({ similaritySearch: null });
    vi.mocked(invoke).mockRejectedValueOnce('ai-search-unavailable');
    expect(await findSimilar('/f/a.jpg')).toBe(false);
    expect(toast.error).toHaveBeenCalledWith('library.aiSearch.unavailable');
    expect(useLibraryStore.getState().similaritySearch).toBeNull();
  });
});
