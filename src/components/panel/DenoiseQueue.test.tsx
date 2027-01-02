// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import DenoiseQueue, { DenoiseBadge } from './DenoiseQueue';
import { MODAL_ROOT_ID } from '../../utils/modalRoot';
import { useUIStore } from '../../store/useUIStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useDenoiseQueueStore } from '../../store/useDenoiseQueueStore';
import { computeSortedLibrary } from '../../hooks/useSortedLibrary';
import { RawStatus, type ImageFile } from '../../types/library';
const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { error: vi.fn(), warning: vi.fn() }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
afterEach(() => vi.useRealTimers());
it('keeps badges and filters coherent across same-path backend refresh and then reads external mark changes', async () => {
  vi.useFakeTimers();
  const path = '/photos/a.ARW';
  const photo: ImageFile = {
    path,
    is_raw: true,
    is_edited: false,
    flag: null,
    tags: [],
    exif: null,
    is_virtual_copy: false,
    is_video: false,
    is_cloud_placeholder: false,
    group_id: null,
    modified: 0,
    rating: 0,
  };
  mocks.invoke.mockResolvedValue({ [path]: { marked: true, denoised: false } });
  useLibraryStore.setState({
    imageList: [photo],
    denoiseStatuses: {},
    imageRatings: {},
    currentFolderPath: '/photos',
    filterCriteria: { colors: [], rating: 0, rawStatus: RawStatus.All, denoiseStatus: 'marked' },
    searchCriteria: { tags: [], text: '', mode: 'AND' },
    sortCriteria: { key: 'name', order: 'asc' },
  });
  useDenoiseQueueStore.setState({ setupOpen: false, jobId: null, starting: false, summary: null });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const visible = () =>
    computeSortedLibrary(useLibraryStore.getState(), { appSettings: {} }).map((image) => image.path);
  try {
    await act(async () =>
      root.render(
        <>
          <DenoiseQueue />
          <DenoiseBadge path={path} />
        </>,
      ),
    );
    await act(async () => vi.advanceTimersByTimeAsync(100));
    expect(visible()).toEqual([path]);
    await act(async () => useLibraryStore.getState().setLibrary({ imageList: [{ ...photo }] }));
    expect(host.querySelector('[title="denoiseQueue.marked"]')).toBeTruthy();
    expect(visible()).toEqual([path]);
    await act(async () => vi.advanceTimersByTimeAsync(100));
    expect(visible()).toEqual([path]);
    mocks.invoke.mockResolvedValue({ [path]: { marked: false, denoised: false } });
    await act(async () => useLibraryStore.getState().setLibrary({ imageList: [{ ...photo }] }));
    await act(async () => vi.advanceTimersByTimeAsync(100));
    expect(visible()).toEqual([]);
    expect(host.querySelector('[title="denoiseQueue.marked"]')).toBeNull();
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it('runs the usable marked photos and lists the skipped ones in the summary', async () => {
  mocks.invoke.mockReset();
  mocks.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'denoise_queue_paths')
      return { paths: ['/photos/a.ARW', '/photos/c.ARW'], skipped: ['/photos/b.ARW.rrdata: Unexpected end of file'] };
    if (command === 'create_denoise_job') return 7;
    if (command === 'run_denoise_queue')
      return {
        completed: (args?.paths as string[]).length,
        skipped: 0,
        failed: 0,
        cancelled: false,
        errors: [],
        outputs: [],
      };
    return {};
  });
  useLibraryStore.setState({ imageList: [], denoiseStatuses: {}, currentFolderPath: '/photos' });
  useDenoiseQueueStore.setState({ setupOpen: true, jobId: null, starting: false, summary: null });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<DenoiseQueue />));
    const start = [...host.querySelectorAll('button')].find((b) => b.textContent === 'denoiseQueue.start');
    expect(start).toBeTruthy();
    await act(async () => start!.click());
    expect(mocks.invoke).toHaveBeenCalledWith(
      'run_denoise_queue',
      expect.objectContaining({ paths: ['/photos/a.ARW', '/photos/c.ARW'] }),
    );
    expect(toast.warning).toHaveBeenCalled();
    expect(useDenoiseQueueStore.getState().summary?.errors).toEqual(['/photos/b.ARW.rrdata: Unexpected end of file']);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it('lists Best and Fast, and runs a method from More methods under its old name', async () => {
  mocks.invoke.mockReset();
  mocks.invoke.mockImplementation(async (command: string) => {
    if (command === 'denoise_queue_paths') return { paths: ['/photos/a.ARW'], skipped: [] };
    return command === 'create_denoise_job' ? 7 : { errors: [] };
  });
  useLibraryStore.setState({ imageList: [], denoiseStatuses: {}, currentFolderPath: '/photos' });
  useDenoiseQueueStore.setState({ setupOpen: true, jobId: null, starting: false, summary: null });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const click = (target: Element | null | undefined) => act(async () => (target as HTMLElement).click());
  const options = () => [...document.querySelectorAll('[role="option"]')];
  try {
    await act(async () => root.render(<DenoiseQueue />));
    await click(host.querySelector('[aria-haspopup="listbox"]'));
    expect(options()).toHaveLength(2);
    await click(document.querySelector('[data-dropdown-menu] button[aria-expanded="false"]'));
    expect(options()).toHaveLength(5);
    await click(options().find((o) => o.textContent!.startsWith('denoiseQueue.methods.nind')));
    await click([...host.querySelectorAll('button')].find((b) => b.textContent === 'denoiseQueue.start'));
    expect(mocks.invoke).toHaveBeenCalledWith(
      'run_denoise_queue',
      expect.objectContaining({ options: { method: 'nind', strength: 50, sharpen: false } }),
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

// #1345: in a layer above the app, the card covered the import button of Import from card.
it('lies below a window that is open', async () => {
  mocks.invoke.mockReset();
  mocks.invoke.mockResolvedValue({});
  useLibraryStore.setState({ imageList: [], currentFolderPath: '/photos' });
  useDenoiseQueueStore.setState({ setupOpen: false, jobId: 1, starting: false, summary: null });
  const host = document.createElement('div');
  const app = document.createElement('div');
  app.id = MODAL_ROOT_ID;
  document.body.append(host, app);
  const root = createRoot(host);
  const cards = () => [host, app].map((place) => place.querySelectorAll('aside').length);
  try {
    await act(async () => root.render(<DenoiseQueue />));
    expect(cards()).toEqual([1, 0]);
    await act(async () => useUIStore.setState({ openModals: 1 }));
    expect(cards()).toEqual([0, 1]);
    expect(app.querySelector('aside')!.className).toContain('z-40');
    await act(async () => useUIStore.setState({ openModals: 0 }));
    expect(cards()).toEqual([1, 0]);
    // The Denoise window does not count itself among the open ones.
    const { denoiseModalState } = useUIStore.getState();
    await act(async () => useUIStore.setState({ denoiseModalState: { ...denoiseModalState, isOpen: true } }));
    expect(cards()).toEqual([0, 1]);
    await act(async () => useUIStore.setState({ denoiseModalState }));
  } finally {
    await act(async () => root.unmount());
    useDenoiseQueueStore.setState({ jobId: null });
    host.remove();
    app.remove();
  }
});

it('turns a calm spinner while photos are denoised (#1401)', async () => {
  useLibraryStore.setState({ imageList: [], denoiseStatuses: {}, currentFolderPath: '/photos' });
  useDenoiseQueueStore.setState({ setupOpen: false, jobId: 7, starting: false, summary: null });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<DenoiseQueue />));
    expect(document.querySelector('[data-calm-spinner]')).not.toBeNull();
    expect(document.querySelector('.animate-spin')).toBeNull();
  } finally {
    await act(async () => root.unmount());
    host.remove();
    useDenoiseQueueStore.setState({ jobId: null });
  }
});
