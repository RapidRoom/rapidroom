// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { emit, invoke, mockCommand } from '../../test/tauriMock';
import { useUIStore } from '../../store/useUIStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useProductivityActions } from '../../hooks/useProductivityActions';
import { useTauriListeners } from '../../hooks/useTauriListeners';
import { Invokes } from '../../types/invokes';
import { DisplayMode } from '../../utils/adjustments';
import Waveform from '../panel/editor/Waveform';
import DenoiseModal from './DenoiseModal';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialUI = useUIStore.getState();
const initialProcess = useProcessStore.getState();
let root: Root | undefined;
let container: HTMLDivElement;

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
  useUIStore.setState(initialUI, true);
  useProcessStore.setState(initialProcess, true);
  localStorage.clear();
  Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true });
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

let nextJobId = 0;

const calls = (cmd: string) => invoke.mock.calls.filter(([name]) => name === cmd).map(([, args]) => args);

const BAYER = { tree: true, okeinla: true };
const OTHER = { tree: false, okeinla: false };

async function mount(paths = ['/photos/a.raw'], isRaw = true, sensors = paths.map(() => (isRaw ? BAYER : OTHER))) {
  nextJobId = 0;
  mockCommand(Invokes.DenoiseSensorMethods, () => sensors);
  mockCommand(Invokes.IsRaw9Available, () => false);
  mockCommand(Invokes.CreateDenoiseJob, () => ++nextJobId);
  mockCommand(Invokes.CancelDenoise, () => {});
  const refreshImageList = vi.fn(async () => {});
  const listenerProps = {
    refreshAllFolderTrees: vi.fn(),
    refreshImageList,
    markGenerated: vi.fn(),
    prevAdjustmentsRef: { current: null },
  };
  let actions!: ReturnType<typeof useProductivityActions>;
  function Harness() {
    const { denoiseModalState: state, closeDenoiseModal } = useUIStore();
    actions = useProductivityActions(refreshImageList);
    useTauriListeners(listenerProps);
    return (
      <DenoiseModal
        {...state}
        originalBase64={state.originalBase64 || null}
        onClose={closeDenoiseModal}
        onDenoise={actions.handleApplyDenoise}
        onBatchDenoise={actions.handleBatchDenoise}
        onSave={actions.handleSaveDenoisedImage}
        onOpenFile={vi.fn()}
        aiModelDownloadStatus={null}
      />
    );
  }
  useUIStore.getState().openDenoiseModal(paths, isRaw);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<Harness />));
  return { actions, refreshImageList };
}

function button(key: string) {
  const found = Array.from(container.querySelectorAll('button')).find(
    (item) => item.textContent === `modals.denoise.${key}`,
  );
  if (!found) throw new Error(`Button ${key} not found`);
  return found;
}

async function click(target: Element) {
  await act(async () => {
    target.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    (target as HTMLElement).click();
  });
}

const list = () => container.querySelector('button[aria-haspopup="listbox"]')!;
const options = () => [...document.querySelectorAll<HTMLButtonElement>('[role="option"]')];
const names = () =>
  options().map((o) =>
    o
      .textContent!.replace(/modals\.denoise\.about.*/, '')
      .split('.')
      .pop(),
  );
const moreMethods = () => document.querySelector('[data-dropdown-menu] button[aria-expanded]');
const chosen = () => list().getAttribute('aria-label')!.split('.').pop();
const notice = () => container.querySelector('[role="status"]')?.textContent?.split('.').pop();

async function choose(name: string) {
  if (options().length === 0) await click(list());
  if (!names().includes(name)) await click(moreMethods()!);
  await click(options()[names().indexOf(name)]);
}

const backdrop = () => container.firstElementChild!;
const state = () => useUIStore.getState();

describe('Denoise dialog cancellation', () => {
  it('dismisses an idle backdrop, but not clicks inside the dialog', async () => {
    await mount();
    await click(backdrop().firstElementChild!);
    expect(state().denoiseModalState.isOpen).toBe(true);
    await click(backdrop());
    expect(state().denoiseModalState.isOpen).toBe(false);
  });

  it("cancels the backend job by ID, allows a new job at once and ignores the old job's events", async () => {
    const first = deferred<void>();
    const second = deferred<void>();
    mockCommand(Invokes.ApplyDenoising, (args) => (args?.jobId === 1 ? first.promise : second.promise));
    await mount();
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)).toEqual([
      { jobId: 1, path: '/photos/a.raw', intensity: 1, method: 'tree_best', sharpen: true },
    ]);
    await click(backdrop());
    expect(state().denoiseModalState.isOpen).toBe(true);
    expect(button('cancel').disabled).toBe(false);
    expect(button('cancel').closest('.pointer-events-none')).toBeNull();
    await click(button('cancel'));
    expect(state().denoiseModalState).toMatchObject({ isOpen: false, isProcessing: false, jobId: null });
    expect(calls(Invokes.CancelDenoise)).toEqual([{ jobId: 1 }]);

    await act(async () => state().openDenoiseModal(['/photos/b.raw'], true));
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)[1]).toMatchObject({ jobId: 2, path: '/photos/b.raw' });

    await act(async () => {
      await emit('denoise-progress', { jobId: 1, message: 'Late progress' });
      await emit('denoise-complete', { jobId: 1, denoised: 'late result', original: 'late original' });
      await emit('denoise-error', { jobId: 1, message: 'Late error' });
      first.resolve();
    });
    expect(state().denoiseModalState).toMatchObject({
      isOpen: true,
      isProcessing: true,
      jobId: 2,
      targetPaths: ['/photos/b.raw'],
      previewBase64: null,
      error: null,
      progressMessage: 'Starting engine...',
    });

    await act(async () => {
      await emit('denoise-progress', { jobId: 2, message: 'Step 1/2 - 50%' });
    });
    expect(state().denoiseModalState.progressMessage).toBe('Step 1/2 - 50%');
    await act(async () => {
      await emit('denoise-complete', { jobId: 2, denoised: 'new preview', original: 'new original' });
      second.resolve();
    });
    expect(state().denoiseModalState).toMatchObject({
      isProcessing: false,
      previewBase64: 'new preview',
      originalBase64: 'new original',
    });
    expect(calls(Invokes.CancelDenoise)).toHaveLength(1);
  });

  it('cancels a job that is allocated after the dialog was cancelled', async () => {
    const allocation = deferred<number>();
    mockCommand(Invokes.ApplyDenoising, () => {});
    await mount();
    mockCommand(Invokes.CreateDenoiseJob, () => allocation.promise);
    await click(button('btnStart'));
    await click(button('cancel'));
    expect(calls(Invokes.CancelDenoise)).toHaveLength(0);
    await act(async () => allocation.resolve(7));
    expect(calls(Invokes.CancelDenoise)).toEqual([{ jobId: 7 }]);
    expect(calls(Invokes.ApplyDenoising)).toHaveLength(0);
    expect(state().denoiseModalState).toMatchObject({ isOpen: false, jobId: null, error: null });
  });

  it('cancels a batch by ID, ignores its events and keeps its late continuation away from a reopened dialog', async () => {
    const job = deferred<string[]>();
    mockCommand(Invokes.BatchDenoiseImages, () => job.promise);
    const { refreshImageList } = await mount(['/photos/a.raw', '/photos/b.raw']);
    await click(button('btnBatchDenoise'));
    expect(calls(Invokes.BatchDenoiseImages)).toEqual([
      { jobId: 1, paths: ['/photos/a.raw', '/photos/b.raw'], intensity: 1, method: 'tree_best', sharpen: true },
    ]);
    await act(async () => emit('denoise-complete', { jobId: 1, denoised: 'intermediate batch image' }));
    await act(async () => emit('denoise-error', { jobId: 1, message: 'Failed to denoise a.raw' }));
    expect(state().denoiseModalState).toMatchObject({
      isProcessing: true,
      previewBase64: null,
      error: 'Failed to denoise a.raw',
    });
    await click(backdrop());
    expect(state().denoiseModalState.isOpen).toBe(true);
    await click(button('close'));
    expect(calls(Invokes.CancelDenoise)).toEqual([{ jobId: 1 }]);

    await act(async () => state().openDenoiseModal(['/photos/c.raw'], true));
    expect(state().denoiseModalState).toMatchObject({ isOpen: true, targetPaths: ['/photos/c.raw'] });
    await act(async () => {
      await emit('denoise-batch-progress', { jobId: 1, current: 2, total: 2, path: '/photos/b.raw' });
      job.resolve(['/photos/a_Denoised.tiff']);
    });
    expect(refreshImageList).toHaveBeenCalledTimes(1);
    expect(state().denoiseModalState).toMatchObject({
      isOpen: true,
      isProcessing: false,
      targetPaths: ['/photos/c.raw'],
      previewBase64: null,
      error: null,
    });
  });

  it('ignores a rejected command after Cancel', async () => {
    const job = deferred<void>();
    mockCommand(Invokes.ApplyDenoising, () => job.promise);
    await mount();
    await click(button('btnStart'));
    await click(button('cancel'));
    await act(async () => job.reject(new Error('Model unavailable')));
    expect(state().denoiseModalState).toMatchObject({ isOpen: false, error: null });
  });

  it('still displays an active command failure', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {
      throw new Error('Model unavailable');
    });
    await mount();
    await click(button('btnStart'));
    expect(state().denoiseModalState).toMatchObject({
      isOpen: true,
      isProcessing: false,
      error: 'Error: Model unavailable',
    });
  });

  it('accepts its own terminal event delivered after the command promise resolves', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    await mount();
    await click(button('btnStart'));
    expect(state().denoiseModalState).toMatchObject({ isProcessing: true, jobId: 1 });
    await act(async () => state().openDenoiseModal(['/photos/b.raw'], true));
    expect(state().denoiseModalState.targetPaths).toEqual(['/photos/a.raw']);
    await act(async () => emit('denoise-complete', { jobId: 99, denoised: 'other', original: 'other' }));
    expect(state().denoiseModalState.previewBase64).toBeNull();
    await act(async () => emit('denoise-complete', { jobId: 1, denoised: 'preview', original: 'original' }));
    expect(state().denoiseModalState).toMatchObject({
      isProcessing: false,
      previewBase64: 'preview',
      originalBase64: 'original',
    });
  });

  it('releases the completed job when closing without saving', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    await mount();
    await click(button('btnStart'));
    await act(async () => emit('denoise-complete', { jobId: 1, denoised: 'preview', original: 'original' }));

    await click(button('close'));

    expect(state().denoiseModalState).toMatchObject({ isOpen: false, jobId: null });
    expect(calls(Invokes.CancelDenoise)).toEqual([{ jobId: 1 }]);
  });

  it('saves the shown preview by its job ID and blocks dismissal while saving', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    const save = deferred<string>();
    mockCommand(Invokes.SaveDenoisedImage, () => save.promise);
    await mount();
    await click(button('btnStart'));
    await act(async () => emit('denoise-complete', { jobId: 1, denoised: 'preview', original: 'original' }));
    await click(button('btnSave'));
    expect(calls(Invokes.SaveDenoisedImage)).toEqual([{ jobId: 1, originalPathStr: '/photos/a.raw' }]);
    expect(button('close').disabled).toBe(true);
    await click(backdrop());
    expect(state().denoiseModalState.isOpen).toBe(true);
    await act(async () => save.resolve('/photos/a_Denoised.tiff'));
    expect(button('openInEditor').disabled).toBe(false);
    expect(calls(Invokes.CancelDenoise)).toHaveLength(0);
  });
});

describe('Okeinla download consent', () => {
  const chooseOkeinla = () => choose('presetOkeinla');

  it('downloads nothing until the person ticks the consent box', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    mockCommand(Invokes.OkeinlaModelInstalled, () => false);
    await mount();
    await chooseOkeinla();
    expect(container.textContent).toContain('modals.denoise.okeinlaConsent');
    expect(button('btnStart').disabled).toBe(true);
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)).toEqual([]);
    await click(container.querySelector('input[type="checkbox"]')!);
    expect(button('btnStart').disabled).toBe(false);
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)).toEqual([
      {
        jobId: 1,
        path: '/photos/a.raw',
        intensity: 1,
        method: 'okeinla',
        sharpen: true,
        allowModelDownload: true,
      },
    ]);
  });

  it('runs an installed model without asking or allowing a download', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    mockCommand(Invokes.OkeinlaModelInstalled, () => true);
    await mount();
    await chooseOkeinla();
    expect(container.textContent).not.toContain('modals.denoise.okeinlaConsent');
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)).toEqual([
      { jobId: 1, path: '/photos/a.raw', intensity: 1, method: 'okeinla', sharpen: true },
    ]);
  });
});

describe('AI raw denoise presets', () => {
  it('starts with Best, lists Best and Fast, and unfolds the others in the open list', async () => {
    await mount();
    expect(chosen()).toBe('presetBest');
    expect(container.querySelector<HTMLInputElement>('input[type="checkbox"]')?.checked).toBe(true);
    expect(notice()).toBeUndefined();
    await click(list());
    expect(names()).toEqual(['presetBest', 'presetFast']);
    expect(moreMethods()!.getAttribute('aria-expanded')).toBe('false');
    await click(moreMethods()!);
    expect(names()).toEqual(['presetBest', 'presetFast', 'presetOkeinla', 'methodAi', 'methodBm3d']);
    expect(moreMethods()!.getAttribute('aria-expanded')).toBe('true');
    await click(options()[4]);
    expect(chosen()).toBe('methodBm3d');
    await click(list());
    await click(moreMethods()!);
    expect(names()).toEqual(['presetBest', 'presetFast']);
    expect(chosen()).toBe('presetBest');
  });

  it('runs Fast without sharpening when the user switches it off', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    await mount();
    await choose('presetFast');
    await click(container.querySelector('input[type="checkbox"]')!);
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)).toEqual([
      { jobId: 1, path: '/photos/a.raw', intensity: 1, method: 'tree_fast', sharpen: false },
    ]);
  });

  const setVis = (value: 'visible' | 'hidden') => {
    Object.defineProperty(document, 'visibilityState', { value, configurable: true });
    act(() => document.dispatchEvent(new Event('visibilitychange')));
  };
  const stubMotion = () => {
    const listeners = new Set<() => void>();
    const mql = {
      matches: false,
      addEventListener: (_: string, f: () => void) => listeners.add(f),
      removeEventListener: (_: string, f: () => void) => listeners.delete(f),
    };
    vi.stubGlobal('matchMedia', () => mql);
    return (reduced: boolean) => {
      mql.matches = reduced;
      act(() => listeners.forEach((f) => f()));
    };
  };

  it('drops live blurs while denoising, ignores window blur, pauses when hidden, and freezes on reduce motion', async () => {
    const setReduced = stubMotion();
    mockCommand(Invokes.ApplyDenoising, () => deferred<void>().promise);
    await mount();
    expect(backdrop().className).toContain('backdrop-blur-xs');
    await click(button('btnStart'));
    expect(backdrop().className).not.toContain('backdrop-blur');
    const bar = container.querySelector('[data-calm-progress]') as HTMLElement;
    expect(bar.innerHTML).not.toMatch(/blur\(|mix-blend/);
    act(() => window.dispatchEvent(new Event('blur')));
    expect(bar.getAttribute('data-calm-progress')).toBe('running');
    setVis('hidden');
    expect(bar.getAttribute('data-calm-progress')).toBe('paused');
    setVis('visible');
    setReduced(true);
    expect(bar.getAttribute('data-calm-progress')).toBe('static');
    expect(container.querySelectorAll('.rr-calm-anim')).toHaveLength(0);
  });

  it('caps Waveform loaders at ~20 fps, pauses when hidden or behind denoise/merge, and draws once for reduce motion', () => {
    vi.useFakeTimers();
    const setReduced = stubMotion();
    const [putImageData, fill, noop] = [vi.fn(), vi.fn(), vi.fn()];
    const createImageData = (w: number, h: number) => ({ width: w, height: h, data: new Uint8ClampedArray(w * h * 4) });
    const ctx = new Proxy({ createImageData, putImageData, fill } as Record<string, unknown>, {
      get: (t, k: string) => t[k] ?? noop,
    });
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(ctx as unknown as CanvasRenderingContext2D);
    const raf = vi.fn((cb: FrameRequestCallback) => window.setTimeout(() => cb(performance.now()), 16));
    vi.stubGlobal('requestAnimationFrame', raf);
    vi.stubGlobal('cancelAnimationFrame', (id: number) => clearTimeout(id));
    container = document.body.appendChild(document.createElement('div'));
    root = createRoot(container);
    const show = (m: string) => {
      const p = { hasWaveform: false, hasHistogram: false, displayMode: m, setDisplayMode: noop };
      act(() => root!.render(<Waveform {...p} />));
    };
    const setMerge = (isOpen: boolean) =>
      useUIStore.setState({ mergeModalState: { ...initialUI.mergeModalState, isOpen } });
    const pauses: Array<[() => void, () => void]> = [
      [() => setVis('hidden'), () => setVis('visible')],
      [() => state().openDenoiseModal(['/a.raw'], true), () => state().closeDenoiseModal()],
      [() => setMerge(true), () => setMerge(false)],
    ];
    show(DisplayMode.Luma);
    act(() => vi.advanceTimersByTime(500));
    expect(raf.mock.calls.length).toBeLessThanOrEqual(11);
    for (const [off, on] of pauses) {
      raf.mockClear();
      act(off);
      act(() => vi.advanceTimersByTime(200));
      expect(raf).not.toHaveBeenCalled();
      act(on);
      act(() => vi.advanceTimersByTime(100));
      expect(raf).toHaveBeenCalled();
    }
    raf.mockClear();
    putImageData.mockClear();
    setReduced(true);
    expect(putImageData).toHaveBeenCalledTimes(1);
    expect(raf).not.toHaveBeenCalled();
    show(DisplayMode.Histogram);
    expect(fill).toHaveBeenCalledTimes(3);
    expect(raf).not.toHaveBeenCalled();
  });
});

describe('Denoise method that fits the photo', () => {
  it.each([
    ['a JPEG', false, 'whyNotRaw'],
    ['a Fuji X-Trans raw or a linear DNG', true, 'whyOtherRaw'],
  ])('chooses NIND for %s and says why', async (_, isRaw, why) => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    await mount(['/photos/a'], isRaw, [OTHER]);
    expect(chosen()).toBe('methodAi');
    expect(notice()).toBe(why);
    await click(list());
    expect(options().map((o) => o.disabled)).toEqual([true, true, true, false, false]);
    expect(moreMethods()).toBeNull();
    await click(list());
    await click(button('btnStart'));
    expect(calls(Invokes.ApplyDenoising)).toMatchObject([{ method: 'ai', intensity: 0.5 }]);
  });

  it('leaves the photos out that the chosen method cannot work with', async () => {
    mockCommand(Invokes.BatchDenoiseImages, () => []);
    await mount(['/a.ARW', '/a.JPG', '/b.ARW'], true, [BAYER, OTHER, BAYER]);
    expect(chosen()).toBe('presetBest');
    expect(notice()).toBe('whySkipped');
    await choose('methodBm3d');
    expect(notice()).toBeUndefined();
    await choose('presetFast');
    await click(button('btnBatchDenoise'));
    expect(calls(Invokes.BatchDenoiseImages)).toMatchObject([{ method: 'tree_fast', paths: ['/a.ARW', '/b.ARW'] }]);
  });

  it('opens with the method used last, kept apart for photos that Best can not work with', async () => {
    mockCommand(Invokes.ApplyDenoising, () => {});
    const finish = () =>
      act(async () =>
        state().setUI((ui) => ({
          denoiseModalState: { ...ui.denoiseModalState, isProcessing: false, previewBase64: 'x', originalBase64: 'y' },
        })),
      );
    const reopen = async (isRaw: boolean) => {
      await act(async () => root?.unmount());
      container.remove();
      useUIStore.setState(initialUI, true);
      await mount(['/photos/a'], isRaw);
    };
    await mount();
    await choose('methodBm3d');
    await reopen(true);
    expect(chosen()).toBe('presetBest');

    await choose('methodBm3d');
    await click(button('btnStart'));
    await reopen(true);
    expect(chosen()).toBe('presetBest'); // cancelled, no result

    await choose('methodBm3d');
    await click(button('btnStart'));
    await finish();
    await reopen(false);
    expect(chosen()).toBe('methodAi');
    await click(button('btnStart'));
    await finish();
    await reopen(true);
    expect(chosen()).toBe('methodBm3d');
    await click(list());
    expect(names()).toContain('methodBm3d');
  });

  it('remembers nothing while it is not known what kind of raw it is', async () => {
    mockCommand(Invokes.BatchDenoiseImages, () => ['/a_Denoised.tiff']);
    await mount(['/a.RAF', '/b.RAF']);
    mockCommand(Invokes.DenoiseSensorMethods, () => new Promise(() => {}));
    await act(async () => state().openDenoiseModal(['/c.RAF', '/d.RAF'], true));
    await choose('methodAi');
    await click(button('btnBatchDenoise'));
    expect(calls(Invokes.BatchDenoiseImages)).toHaveLength(1);
    expect(localStorage.length).toBe(0);
  });

  it('remembers a method that saved photos', async () => {
    mockCommand(Invokes.BatchDenoiseImages, () => ['/a_Denoised.dng']);
    await mount(['/a.ARW', '/b.ARW']);
    await choose('presetFast');
    await click(button('btnBatchDenoise'));
    expect(localStorage.getItem('rapidroom.denoiseMethod')).toBe('{"bayer":"tree_fast"}');
  });

  it('works as before when the files can not be looked at', async () => {
    vi.spyOn(console, 'error').mockImplementationOnce(() => {});
    await mount();
    mockCommand(Invokes.DenoiseSensorMethods, () => Promise.reject(new Error('no')));
    await act(async () => state().openDenoiseModal(['/photos/b.raw'], true));
    expect(chosen()).toBe('presetBest');
    expect(button('btnStart').disabled).toBe(false);
  });
});
