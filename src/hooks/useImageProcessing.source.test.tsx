// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { type SelectedImage } from '../types/editor';
import { Panel } from '../types/ui';
import { Invokes } from '../types/invokes';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { emit, listen, listenerCount, mockCommand } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { useImageProcessing } from './useImageProcessing';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const editor = useEditorStore.getState();
const ui = useUIStore.getState();
afterEach(() => {
  useEditorStore.setState(editor, true);
  useUIStore.setState(ui, true);
  vi.restoreAllMocks();
});

function image(path: string, loadGeneration: number): SelectedImage {
  return { path, loadGeneration, isReady: false, isRaw: true, exif: {}, width: 12, height: 8, thumbnailUrl: '' };
}

it('rejects a late preview from an earlier visit to the same photo, including its failure cleanup', async () => {
  const pending: Array<{ resolve: (buffer: ArrayBuffer) => void; reject: (error: string) => void }> = [];
  const calls: unknown[] = [];
  mockCommand(Invokes.ApplyAdjustments, (args) => {
    calls.push(args);
    return new Promise<ArrayBuffer>((resolve, reject) => pending.push({ resolve, reject }));
  });
  useEditorStore.setState({ selectedImage: image('/photos/A.ARW', 1) });
  let processing: ReturnType<typeof useImageProcessing>;
  function Harness() {
    processing = useImageProcessing(createRef(), createRef(), {
      previewJobIdRef: { current: 0 },
      latestRenderedJobIdRef: { current: 0 },
      currentResRef: { current: 0 },
    });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  const error = vi.spyOn(console, 'error');
  const create = vi.fn(() => 'blob:should-not-be-created');
  vi.stubGlobal(
    'URL',
    class extends URL {
      static createObjectURL = create;
      static revokeObjectURL = vi.fn();
    },
  );
  try {
    const oldBytes = processing!.executeApplyAdjustments(INITIAL_ADJUSTMENTS);
    const oldFailure = processing!.executeApplyAdjustments(INITIAL_ADJUSTMENTS);
    expect(calls[0]).toMatchObject({ imagePath: '/photos/A.ARW', loadGeneration: 1 });
    await act(async () => useEditorStore.setState({ selectedImage: image('/photos/B.ARW', 2) }));
    const patch = { url: 'blob:current', normX: 0, normY: 0, normW: 1, normH: 1 };
    await act(async () =>
      useEditorStore.setState({ selectedImage: image('/photos/A.ARW', 3), interactivePatch: patch }),
    );
    await act(async () => {
      pending[0].resolve(new ArrayBuffer(32));
      pending[1].reject('No original image loaded');
      await Promise.all([oldBytes, oldFailure]);
    });
    expect(useEditorStore.getState().interactivePatch).toBe(patch);
    expect(useEditorStore.getState().finalPreviewUrl).toBe(editor.finalPreviewUrl);
    expect(create).not.toHaveBeenCalled();
    expect(error).not.toHaveBeenCalled();
    const currentFailure = processing!.executeApplyAdjustments(INITIAL_ADJUSTMENTS);
    await act(async () => {
      pending[2].reject('Current GPU failed');
      await currentFailure;
    });
    expect(error).toHaveBeenCalledWith('Failed to apply adjustments:', 'Current GPU failed');
    expect(useEditorStore.getState().interactivePatch).toBeNull();
  } finally {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
  }
});

it.each(['native', 'jpeg'])('only counts photo renders toward MCP completion (%s)', async (mode) => {
  const adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
  const influence = { kind: 'tone', index: 0, label: 'Highlights' } as const;
  const frame = mode === 'native' ? new TextEncoder().encode('WGPU_RENDER').buffer : new ArrayBuffer(32);
  const calls: unknown[] = [];
  mockCommand(Invokes.ApplyAdjustments, (args) => {
    calls.push(args);
    return frame;
  });
  useEditorStore.setState({
    selectedImage: image('/photos/A.ARW', 1),
    previewRenderVersion: 5,
    lastRenderedAdjustments: INITIAL_ADJUSTMENTS,
  });
  let processing: ReturnType<typeof useImageProcessing>;
  const renderRefs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  function Harness() {
    processing = useImageProcessing(createRef(), createRef(), renderRefs);
    return null;
  }
  const root = createRoot(document.createElement('div'));
  vi.stubGlobal(
    'URL',
    class extends URL {
      static createObjectURL = vi.fn(() => 'blob:preview');
      static revokeObjectURL = vi.fn();
    },
  );
  try {
    await act(async () => root.render(createElement(Harness)));
    await act(async () => useEditorStore.setState({ influence }));
    await act(async () => processing!.executeApplyAdjustments(adjustments));
    expect(calls[0]).toMatchObject({ influence: { kind: 'tone', index: 0 }, requestAnalytics: false });
    expect(useEditorStore.getState()).toMatchObject({
      previewRenderVersion: 5,
      previewShowsInfluence: true,
    });
    expect(useEditorStore.getState().lastRenderedAdjustments).toBe(INITIAL_ADJUSTMENTS);

    await act(async () => useEditorStore.setState({ influence: null }));
    expect(useEditorStore.getState().previewShowsInfluence).toBe(true);
    await act(async () => processing!.executeApplyAdjustments(adjustments));
    expect(useEditorStore.getState()).toMatchObject({
      previewRenderVersion: 6,
      previewShowsInfluence: false,
    });
    expect(useEditorStore.getState().lastRenderedAdjustments).toBe(adjustments);
  } finally {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
  }
});

it('keeps one decoded-source subscription and renders the latest ready photo', async () => {
  const event = 'decoded-source-ready';
  const first = '/photos/A.ARW';
  const second = '/photos/B.ARW';
  const calls = vi.fn(() => new ArrayBuffer(0));
  mockCommand(Invokes.ApplyAdjustments, calls);

  const transform = createRef<Parameters<typeof useImageProcessing>[0]['current']>();
  const previous = createRef<Parameters<typeof useImageProcessing>[1]['current']>();
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  function Harness() {
    useImageProcessing(transform, previous, refs);
    return null;
  }

  vi.useFakeTimers();
  const root = createRoot(document.createElement('div'));
  useEditorStore.setState({ selectedImage: { ...image(first, 1), isReady: true } });
  try {
    await act(async () => root.render(createElement(Harness)));
    await act(async () => emit(event, { path: first, loadGeneration: 1 }));
    expect(calls).toHaveBeenLastCalledWith(expect.objectContaining({ imagePath: first, loadGeneration: 1 }));

    await act(async () => useEditorStore.setState({ selectedImage: { ...image(second, 2), isReady: true } }));
    await act(async () => useEditorStore.setState({ displaySize: { width: 640, height: 480 } }));
    await act(async () =>
      useEditorStore.setState({
        adjustments: { ...INITIAL_ADJUSTMENTS, crop: { unit: '%', x: 10, y: 0, width: 80, height: 100 } },
      }),
    );
    await act(async () => emit(event, { path: first, loadGeneration: 1 }));
    expect(calls).toHaveBeenCalledTimes(1);
    await act(async () => emit(event, { path: second, loadGeneration: 2 }));
    expect(calls).toHaveBeenLastCalledWith(expect.objectContaining({ imagePath: second, loadGeneration: 2 }));

    await act(async () =>
      useEditorStore.setState({
        selectedImage: { ...image(first, 3), isReady: true },
        previewOverride: { ...INITIAL_ADJUSTMENTS, exposure: 2 },
      }),
    );
    await act(async () => emit(event, { path: second, loadGeneration: 2 }));
    expect(calls).toHaveBeenCalledTimes(2);
    await act(async () => emit(event, { path: first, loadGeneration: 3 }));
    expect(calls).toHaveBeenCalledTimes(3);
    expect(calls).toHaveBeenLastCalledWith(
      expect.objectContaining({
        imagePath: first,
        loadGeneration: 3,
        jsAdjustments: expect.objectContaining({ exposure: 2 }),
      }),
    );
    expect(listen.mock.calls.filter(([name]) => name === event)).toHaveLength(1);
    expect(listenerCount(event)).toBe(1);
  } finally {
    await act(async () => root.unmount());
    vi.useRealTimers();
  }
  expect(listenerCount(event)).toBe(0);
});

it.each([
  ['before the new selection commits', false],
  ['while a cached photo has no load generation', true],
] as const)('defers a ready event delivered %s', async (_scenario, cached) => {
  const path = '/photos/B.ARW';
  const calls = vi.fn(() => new ArrayBuffer(0));
  mockCommand(Invokes.ApplyAdjustments, calls);
  const root = createRoot(document.createElement('div'));
  const transform = createRef<Parameters<typeof useImageProcessing>[0]['current']>();
  const previous = createRef<Parameters<typeof useImageProcessing>[1]['current']>();
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  function Harness() {
    useImageProcessing(transform, previous, refs);
    return null;
  }
  vi.useFakeTimers();
  useEditorStore.setState({ selectedImage: { ...image('/photos/A.ARW', 1), isReady: true } });
  try {
    await act(async () => root.render(createElement(Harness)));
    if (cached) {
      await act(async () =>
        useEditorStore.setState({ selectedImage: { ...image(path, 2), isReady: true, loadGeneration: undefined } }),
      );
      await act(async () => emit('decoded-source-ready', { path, loadGeneration: 2 }));
      expect(calls).not.toHaveBeenCalled();
      await act(async () => useEditorStore.setState({ selectedImage: { ...image(path, 2), isReady: true } }));
    } else {
      await act(async () => {
        useEditorStore.setState({ selectedImage: { ...image(path, 2), isReady: true } });
        void emit('decoded-source-ready', { path, loadGeneration: 2 });
        expect(calls).not.toHaveBeenCalled();
      });
    }
    expect(calls).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ imagePath: path, loadGeneration: 2 }));
  } finally {
    await act(async () => root.unmount());
    vi.useRealTimers();
  }
});

it('drops a trailing crop refresh after switching sources', async () => {
  const path = '/photos/A.ARW';
  const calls = vi.fn(() => new ArrayBuffer(0));
  mockCommand(Invokes.ApplyAdjustments, () => new ArrayBuffer(0));
  mockCommand(Invokes.GenerateUncroppedPreview, calls);
  const root = createRoot(document.createElement('div'));
  const transform = createRef<Parameters<typeof useImageProcessing>[0]['current']>();
  const previous = createRef<Parameters<typeof useImageProcessing>[1]['current']>();
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  function Harness() {
    useImageProcessing(transform, previous, refs);
    return null;
  }
  vi.useFakeTimers();
  useUIStore.setState({ activePanel: Panel.Crop, activeView: 'editor' });
  useEditorStore.setState({
    selectedImage: { ...image(path, 1), isReady: true },
    adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2 },
  });
  try {
    await act(async () => root.render(createElement(Harness)));
    expect(calls).toHaveBeenCalledTimes(1);
    await act(async () => emit('decoded-source-ready', { path, loadGeneration: 1 }));
    expect(calls).toHaveBeenCalledTimes(1);
    await act(async () => {
      useUIStore.setState({ activeView: 'library' });
      useEditorStore.setState({
        selectedImage: { ...image('/photos/B.ARW', 2), isReady: true },
        adjustments: INITIAL_ADJUSTMENTS,
      });
    });
    await act(async () => vi.advanceTimersByTime(30));
    expect(calls).toHaveBeenCalledTimes(1);
    expect(calls).toHaveBeenLastCalledWith(expect.objectContaining({ imagePath: path, loadGeneration: 1 }));
  } finally {
    await act(async () => root.unmount());
    vi.useRealTimers();
  }
});

it('weighs the scopes by the selected mask only while the toggle is on and the mask is selected', async () => {
  const calls: Array<{ scopeMask?: string | null }> = [];
  mockCommand(Invokes.ApplyAdjustments, (args) => {
    calls.push(args as { scopeMask?: string | null });
    return new TextEncoder().encode('WGPU_RENDER').buffer;
  });
  const adjustments = {
    ...INITIAL_ADJUSTMENTS,
    masks: [{ id: 'sky' }, { id: 'face' }, { id: 'hidden', visible: false }, { id: 'empty', subMasks: [] }],
  } as unknown as typeof INITIAL_ADJUSTMENTS;
  useEditorStore.setState({ selectedImage: image('/photos/A.ARW', 1), adjustments, activeMaskContainerId: 'sky' });
  useUIStore.setState({ activePanel: Panel.Masks });
  let processing: ReturnType<typeof useImageProcessing>;
  function Harness() {
    processing = useImageProcessing(createRef(), createRef(), {
      previewJobIdRef: { current: 0 },
      latestRenderedJobIdRef: { current: 0 },
      currentResRef: { current: 0 },
    });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  const lastMask = async () => {
    await act(async () => processing!.executeApplyAdjustments(adjustments));
    return calls[calls.length - 1].scopeMask;
  };
  try {
    await act(async () => root.render(createElement(Harness)));
    expect(await lastMask()).toBeNull();

    await act(async () => useEditorStore.setState({ scopesFollowMask: true }));
    expect(await lastMask()).toBe('sky');

    await act(async () => useEditorStore.setState({ activeMaskContainerId: 'gone' }));
    expect(await lastMask()).toBeNull();

    for (const id of ['hidden', 'empty']) {
      await act(async () => useEditorStore.setState({ activeMaskContainerId: id }));
      expect(await lastMask()).toBeNull();
    }

    await act(async () => useEditorStore.setState({ activeMaskContainerId: 'face' }));
    await act(async () => useUIStore.setState({ activePanel: Panel.Adjustments }));
    expect(await lastMask()).toBeNull();

    await act(async () => useUIStore.setState({ activePanel: Panel.Masks }));
    expect(await lastMask()).toBe('face');

    const influence = { kind: 'tone', index: 0, label: 'Highlights' } as const;
    await act(async () => useEditorStore.setState({ influence }));
    expect(await lastMask()).toBeNull();
  } finally {
    await act(async () => root.unmount());
  }
});
