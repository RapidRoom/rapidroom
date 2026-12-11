// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { type SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { Theme } from '../types/settings';
import { Panel } from '../types/ui';
import { useEditorStore } from '../store/useEditorStore';
import { useUIStore } from '../store/useUIStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { mockCommand, invoke } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { markBatchAdjustment } from '../utils/autoSyncBatch';
import { applyWhiteBalancePreset } from '../utils/rapidroom/whiteBalancePresets';
import { useImageProcessing } from './useImageProcessing';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const editor = useEditorStore.getState(),
  ui = useUIStore.getState(),
  settings = useSettingsStore.getState(),
  library = useLibraryStore.getState();
afterEach(() => {
  useEditorStore.setState(editor, true);
  useUIStore.setState(ui, true);
  useSettingsStore.setState(settings, true);
  useLibraryStore.setState(library, true);
  vi.useRealTimers();
});

it('settles the preview resolution after zooming out so edits and Undo use the same fitted pixels', async () => {
  vi.useFakeTimers();
  const requests: Array<Record<string, unknown>> = [];
  mockCommand(Invokes.ApplyAdjustments, (args) => {
    requests.push(args!);
    return new ArrayBuffer(0);
  });
  const image: SelectedImage = {
    path: '/photos/sony.ARW',
    loadGeneration: 1,
    isReady: true,
    width: 4608,
    height: 3072,
    isRaw: true,
    exif: {},
    thumbnailUrl: '',
  };
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.Adjustments });
  useSettingsStore.setState({ appSettings: { theme: Theme.Dark, lastRootPath: null } });
  useEditorStore.setState({
    selectedImage: image,
    adjustments: INITIAL_ADJUSTMENTS,
    originalSize: { width: 4608, height: 3072 },
    displaySize: { width: 1000, height: 667 },
  });
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  const previous = { current: { path: image.path, adjustments: INITIAL_ADJUSTMENTS } };
  function Harness() {
    useImageProcessing(createRef(), previous, refs);
    return null;
  }
  const root = createRoot(document.createElement('div'));
  const settle = () =>
    act(async () => {
      await vi.advanceTimersByTimeAsync(70);
    });
  try {
    await act(async () => root.render(createElement(Harness)));
    await settle();
    expect(requests.at(-1)?.targetResolution).toBe(1280);
    await act(async () => useEditorStore.setState({ displaySize: { width: 4000, height: 2667 } }));
    await settle();
    expect(requests.at(-1)?.targetResolution).toBe(4608);
    await act(async () => useEditorStore.setState({ displaySize: { width: 1000, height: 667 } }));
    await settle();
    expect(requests.at(-1)?.targetResolution).toBe(1280);
    const count = requests.length;
    await act(async () => useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } }));
    await settle();
    await act(async () => useEditorStore.setState({ adjustments: INITIAL_ADJUSTMENTS }));
    await settle();
    expect(requests.slice(count).map((row) => row.targetResolution)).toEqual([1280, 1280]);
    // Infinity is navigation's sentinel while a cached photo has no backend source yet.
    refs.currentResRef.current = Infinity;
    const pending = requests.length;
    await act(async () => useEditorStore.setState({ displaySize: { width: 4000, height: 2667 } }));
    await settle();
    expect(requests).toHaveLength(pending);
  } finally {
    await act(async () => root.unmount());
  }
});

it.each([
  ['exposure', { exposure: 1 }],
  ['white balance', { whiteBalance: { temperature: 5500, tint: 10 }, temperature: 0, tint: 0 }],
])('Auto Sync sends a %s edit to the selection after skipping an active batch result', async (edit, expected) => {
  vi.useFakeTimers();
  mockCommand(Invokes.ApplyAdjustments, () => new ArrayBuffer(0));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
  mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({ succeeded: [], failed: [] }));
  const selectedImage: SelectedImage = {
    path: '/photos/batch.ARW',
    loadGeneration: 1,
    isReady: true,
    width: 1000,
    height: 800,
    isRaw: true,
    exif: {},
    thumbnailUrl: '',
  };
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.Adjustments });
  useSettingsStore.setState({
    appSettings: {
      theme: Theme.Dark,
      lastRootPath: null,
      copyPasteSettings: {
        autoSync: true,
        includedAdjustments: ['rotation', 'crop', 'exposure', 'whiteBalance', 'temperature', 'tint'],
      },
    },
  });
  useLibraryStore.setState({ multiSelectedPaths: [selectedImage.path, '/photos/B.ARW', '/photos/C.ARW'] });
  useEditorStore.setState({
    selectedImage,
    adjustments: INITIAL_ADJUSTMENTS,
    originalSize: { width: 1000, height: 800 },
    displaySize: { width: 1000, height: 800 },
  });
  const previous = { current: { path: selectedImage.path, adjustments: INITIAL_ADJUSTMENTS } };
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  function Harness() {
    useImageProcessing(createRef(), previous, refs);
    return null;
  }
  const root = createRoot(document.createElement('div'));
  try {
    await act(async () => root.render(createElement(Harness)));
    const batch = { ...INITIAL_ADJUSTMENTS, rotation: 5 };
    markBatchAdjustment(selectedImage.path, batch);
    await act(async () => useEditorStore.getState().setEditor({ adjustments: batch }));
    await act(async () => vi.advanceTimersByTimeAsync(70));
    expect(invoke.mock.calls.filter(([name]) => name === Invokes.ApplyAdjustmentsToPaths)).toEqual([]);

    const ordinaryEdit = edit === 'exposure' ? { ...batch, exposure: 1 } : applyWhiteBalancePreset(batch, 'daylight');
    await act(async () => useEditorStore.getState().setEditor({ adjustments: ordinaryEdit }));
    await act(async () => vi.advanceTimersByTimeAsync(70));
    const sync = invoke.mock.calls.filter(([name]) => name === Invokes.ApplyAdjustmentsToPaths);
    expect(sync).toHaveLength(1);
    expect(sync[0][1]).toMatchObject({
      paths: ['/photos/B.ARW', '/photos/C.ARW'],
      adjustments: expected,
    });
  } finally {
    await act(async () => root.unmount());
  }
});
