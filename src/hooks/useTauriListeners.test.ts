// @vitest-environment jsdom
import '../i18n';
import { createElement } from 'react';
import { act } from 'react';
import { showInstagramExportComplete } from '../utils/instagramExportToast';
vi.mock('../utils/instagramExportToast', () => ({ showInstagramExportComplete: vi.fn() }));
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Channel, emit, listen, listenerCount, mockCommand } from '../test/tauriMock';
import { useTauriListeners } from './useTauriListeners';
import { JobStatus, useProcessStore } from '../store/useProcessStore';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { refreshLibrary, useNavigatorStore } from '../store/useNavigatorStore';
import { Status } from '../types/export';
import { queuePhotosWrite } from '../utils/photoWriteQueue';
import { holdRatings } from '../utils/rapidroom/pendingValues';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialLibraryState = useLibraryStore.getState();
const initialProcessState = useProcessStore.getState();

afterEach(() => {
  useProcessStore.setState(initialProcessState, true);
  useEditorStore.setState(initialEditorState, true);
  useLibraryStore.setState(initialLibraryState, true);
});

async function mountListeners() {
  const props = {
    refreshAllFolderTrees: vi.fn(),
    refreshImageList: vi.fn(),
    markGenerated: vi.fn(),
    prevAdjustmentsRef: { current: null },
  };
  function Harness() {
    useTauriListeners(props);
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => {
    root.render(createElement(Harness));
  });
  return { props, unmount: () => act(async () => root.unmount()) };
}

describe('useTauriListeners', () => {
  it('handles backend events while mounted', async () => {
    useLibraryStore.setState({ currentFolderPath: '/photos' });
    useProcessStore.getState().setExportState({ destination: '/photos/exports' });
    const { props, unmount } = await mountListeners();

    await act(() => emit('export-complete'));

    expect(useProcessStore.getState().exportState.status).toBe(Status.Success);
    expect(props.refreshAllFolderTrees).toHaveBeenCalledTimes(1);
    await unmount();
  });

  it('removes every listener on unmount and ignores later events', async () => {
    const { props, unmount } = await mountListeners();
    expect(listen).toHaveBeenCalled();
    expect(listenerCount()).toBe(listen.mock.calls.length);

    await unmount();

    expect(listenerCount()).toBe(0);
    await act(() => emit('export-complete'));
    expect(useProcessStore.getState().exportState.status).toBe(initialProcessState.exportState.status);
    expect(props.refreshAllFolderTrees).not.toHaveBeenCalled();
  });
});

it('a change by another program refreshes the numbers of the library, and new folders the tree', async () => {
  const counted = vi.fn(() => ({ all: 7, recentlyAdded: 0, recentlyEdited: 0, quick: 0 }));
  mockCommand('library_counts', counted);
  const { unmount } = await mountListeners();
  await act(() => emit('library-folder-changed', { path: '/photos' }));
  await vi.waitFor(() => expect(counted).toHaveBeenCalled(), { timeout: 3000 });
  await unmount();

  const refreshTrees = vi.fn();
  useNavigatorStore.setState({ actions: { refreshTrees } as never });
  refreshLibrary('folders');
  await vi.waitFor(() => expect(refreshTrees).toHaveBeenCalledTimes(1));
});

it('counts imports from their start to their end, through failed photos and a second import', async () => {
  const { unmount } = await mountListeners();
  const imports = () => useProcessStore.getState().importState;
  const ended = (failed: number) => ({ completed: 2, renamed: 0, identicalSkipped: 0, failed, errors: [] });
  await act(() => emit('import-start', { total: 500 }));
  await act(() => emit('import-start', { total: 3 }));
  await act(() => emit('import-error', 'one.arw: unreadable'));
  expect(imports().running).toBe(2);
  await act(() => emit('import-complete', ended(1)));
  expect(imports()).toMatchObject({ running: 1, failedRuns: 1 });
  await act(() => emit('import-complete', ended(0)));
  expect(imports()).toMatchObject({ running: 0, failedRuns: 1 });
  await unmount();
});

describe('import-complete', () => {
  const summary = { completed: 1, renamed: 0, identicalSkipped: 0, failed: 0, errors: [] };
  const importInto = async (library: Partial<typeof initialLibraryState>) => {
    const indexing = vi.fn();
    mockCommand('start_background_indexing', indexing);
    useLibraryStore.setState(library);
    const { props, unmount } = await mountListeners();
    await act(() => emit('import-complete', summary));
    await unmount();
    return { props, indexing };
  };

  it('reloads the list where the user is and tags the new photos', async () => {
    const { props, indexing } = await importInto({ currentFolderPath: '/photos' });
    expect(props.refreshImageList).toHaveBeenCalledTimes(1);
    expect(indexing).toHaveBeenCalledWith({ folderPath: '/photos' });
  });

  it('keeps an import running in the jobs menu after a photo that failed', async () => {
    useProcessStore.setState({ jobs: {} });
    const { unmount } = await mountListeners();
    const importJobs = () => Object.values(useProcessStore.getState().jobs).map(({ status }) => status);
    await act(() => emit('import-start', { total: 3 }));
    await act(() => emit('import-error', 'one.arw: unreadable'));
    await act(() => emit('import-progress', { current: 1, total: 3, path: 'two.arw' }));
    expect(importJobs()).toEqual(['running']);
    await act(() => emit('import-complete', { ...summary, failed: 1, errors: ['one.arw: unreadable'] }));
    expect(importJobs()).toEqual(['error']);
    await unmount();
  });

  it.each([
    ['an album or view', { currentFolderPath: 'Album: All photos' }],
    ['a memory card', { currentFolderPath: '/card/DCIM', cardBrowseRoot: '/card' }],
  ])('does not tag %s', async (_name, library) => {
    const { props, indexing } = await importInto(library);
    expect(props.refreshImageList).toHaveBeenCalledTimes(1);
    expect(indexing).not.toHaveBeenCalled();
  });
});

it('keeps a rating given while the thumbnail was made', async () => {
  const path = '/photos/A.ARW';
  useLibraryStore.setState({ imageRatings: { [path]: 5 } });
  const { unmount } = await mountListeners();
  const payload = { path, thumbnailPath: '/cache/a_small.jpg', previewPath: '/cache/a_medium.jpg', rating: 1 };
  await act(async () => {
    await emit('thumbnail-generated', { ...payload, is_edited: false });
    await new Promise((done) => requestAnimationFrame(done));
  });
  expect(useProcessStore.getState().thumbnails[path]).toContain('a_small.jpg');
  expect(useLibraryStore.getState().imageRatings[path]).toBe(5);
  await unmount();
});

it('offers the actual Instagram folder only on successful backend completion', async () => {
  vi.mocked(showInstagramExportComplete).mockClear();
  const { unmount } = await mountListeners();
  await act(() => emit('batch-export-progress', { current: 1, total: 1 }));
  await act(() => emit('export-error', 'write failed'));
  await act(() => emit('export-cancelled'));
  await act(() => emit('export-complete'));
  expect(showInstagramExportComplete).not.toHaveBeenCalled();
  await act(() => emit('export-complete', { instagramOutputFolder: '/Pictures/Instagram/2026-10-16' }));
  expect(showInstagramExportComplete).toHaveBeenCalledExactlyOnceWith('/Pictures/Instagram/2026-10-16');
  await unmount();
});

it('says which photo was not exported and why', async () => {
  const { unmount } = await mountListeners();
  await act(() => emit('batch-export-progress', { current: 1, total: 6 }));
  await act(() => emit('export-error', { failed: [{ path: '/photos/p2.jpg', reason: 'disk full' }], total: 6 }));
  expect(useProcessStore.getState().exportState.errorMessage).toBe('Not saved: 1 of 6 photos. p2.jpg: disk full');
  await unmount();
});

it('ignores queued analytics and frame events from a previous visit to the same photo', async () => {
  let analytics: Channel<ArrayBuffer>;
  mockCommand('subscribe_analytics', (args) => {
    analytics = args!.channel as Channel<ArrayBuffer>;
  });
  const { unmount } = await mountListeners();
  const packet = (generation: number) => {
    const path = new TextEncoder().encode('/photos/A.ARW');
    const buffer = new ArrayBuffer(4 + path.length + 8 + 4 + 4 + 16 + 8);
    const view = new DataView(buffer);
    view.setUint32(0, path.length, true);
    new Uint8Array(buffer, 4, path.length).set(path);
    let offset = 4 + path.length;
    view.setBigUint64(offset, BigInt(generation), true);
    offset += 8;
    view.setFloat32(offset, 1.0, true);
    offset += 4;
    view.setUint32(offset, 1, true);
    offset += 4;
    for (const value of [1, 2, 3, 4]) {
      view.setFloat32(offset, value, true);
      offset += 4;
    }
    return buffer;
  };
  const selected = (path: string, loadGeneration: number) => ({
    path,
    loadGeneration,
    isReady: true,
    isRaw: true,
    exif: {},
    width: 12,
    height: 8,
    thumbnailUrl: '',
  });
  try {
    await act(async () => useEditorStore.setState({ selectedImage: selected('/photos/A.ARW', 1) }));
    await act(async () => useEditorStore.setState({ selectedImage: selected('/photos/B.ARW', 2) }));
    await act(async () =>
      useEditorStore.setState({
        selectedImage: selected('/photos/A.ARW', 3),
        histogram: null,
        wgpuPhase: 'hidden',
      }),
    );
    const histogram = { red: [1], green: [2], blue: [3], luma: [4] };
    await act(async () => {
      await analytics!.onmessage(packet(1));
    });
    await act(() => emit('wgpu-frame-ready', { path: '/photos/A.ARW', loadGeneration: 1 }));
    expect(useEditorStore.getState().histogram).toBeNull();
    expect(useEditorStore.getState().wgpuPhase).toBe('hidden');
    await act(async () => {
      await analytics!.onmessage(packet(3));
    });
    await act(() => emit('wgpu-frame-ready', { path: '/photos/A.ARW', loadGeneration: 3 }));
    expect(useEditorStore.getState().histogram).toEqual(histogram);
    expect(useEditorStore.getState().wgpuPhase).toBe('arming');
  } finally {
    await unmount();
  }
});

it('reloads the folder once after a command on many photos, not while it runs', async () => {
  vi.useFakeTimers();
  useLibraryStore.setState({ currentFolderPath: '/photos' });
  const { props, unmount } = await mountListeners();
  let end = () => {};
  const command = queuePhotosWrite(['/photos/A.ARW', '/photos/B.ARW'], () => new Promise<void>((done) => (end = done)));
  for (let i = 0; i < 10; i++) {
    await act(() => emit('library-folder-changed', { path: '/photos' }));
    await act(() => vi.advanceTimersByTimeAsync(300));
  }
  expect(props.refreshImageList).not.toHaveBeenCalled();
  end();
  await command;
  await act(() => vi.advanceTimersByTimeAsync(1000));
  expect(props.refreshImageList).toHaveBeenCalledTimes(1);
  await unmount();
  vi.useRealTimers();
});

it.each(['/photos', 'library:all'])('the list of %s is not read again while a rename runs', async (shown) => {
  vi.useFakeTimers();
  const isFolder = shown === '/photos';
  useLibraryStore.setState({ currentFolderPath: isFolder ? shown : null, activeAlbumId: isFolder ? null : shown });
  const { props, unmount } = await mountListeners();
  let end = () => {};
  const rename = holdRatings(new Promise<void>((done) => (end = done)));
  const moved = holdRatings(new Promise<void>(() => {}), () => true);
  await act(() => emit('library-folder-changed', { path: '/photos' }));
  await act(() => vi.advanceTimersByTimeAsync(3000));
  expect(props.refreshImageList).not.toHaveBeenCalled();
  end();
  await rename;
  await act(() => vi.advanceTimersByTimeAsync(1000));
  expect(props.refreshImageList).toHaveBeenCalledTimes(1);
  void moved;
  await unmount();
  vi.useRealTimers();
});

describe('model downloads', () => {
  const failedDownload = async (end: object) => {
    const { unmount } = await mountListeners();
    await act(() => emit('ai-model-download-start', 'Inpainting Model'));
    expect(Object.keys(useProcessStore.getState().jobs)).toHaveLength(1);
    await act(() => emit('ai-model-download-finish', { name: 'Inpainting Model', error: 'no connection', ...end }));
    const jobs = Object.values(useProcessStore.getState().jobs).map((job) => job.status);
    await unmount();
    return jobs;
  };

  it('shows a failure only when no other model does the work', async () => {
    expect(await failedDownload({ replaceable: false })).toEqual([JobStatus.Error]);
    useProcessStore.setState({ jobs: {} });
    expect(await failedDownload({ replaceable: true })).toEqual([]);
    expect(await failedDownload({ replaceable: true, cancelled: true })).toEqual([JobStatus.Cancelled]);
  });
});
