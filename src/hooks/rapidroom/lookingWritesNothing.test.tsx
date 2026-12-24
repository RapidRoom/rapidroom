// @vitest-environment jsdom
import { act, createElement, type RefObject } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { globalImageCache } from '../../utils/ImageLRUCache';
import { useSavedHistoryStore } from '../../utils/savedHistory';
import { useAppNavigation, type AppNavigationProps } from '../useAppNavigation';
import { debouncedSave, useEditorActions } from '../useEditorActions';
import { useImageLoader } from '../useImageLoader';
import { useImageProcessing } from '../useImageProcessing';
import { useSavedHistorySync } from '../useRapidRoomHistory';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('../../utils/decodeImage', () => ({ decodeImage: () => Promise.resolve() }));

const A = '/photos/A.ARW';
const B = '/photos/B.ARW';
const stores = [useEditorStore, useLibraryStore, useSettingsStore, useUIStore, useSavedHistoryStore].map((store) => {
  const initial = store.getState();
  return () => (store.setState as (state: unknown, replace: true) => void)(initial, true);
});

let root: Root;
let navigation: ReturnType<typeof useAppNavigation>;
let actions: ReturnType<typeof useEditorActions>;
/** The fake disk; every write takes `writeMs` before it lands there. */
let disk: Map<string, Adjustments>;
let writeMs: number;

const after = async <T,>(ms: number, value: () => T) => {
  await new Promise((resolve) => setTimeout(resolve, ms));
  return value();
};
const wait = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const open = async (path: string, ms: number) => {
  await act(async () => void navigation.handleImageSelect(path));
  await wait(ms);
};
const saves = () => invoke.mock.calls.filter(([command]) => String(command).startsWith('save_metadata'));

beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal(
    'URL',
    class extends URL {
      static createObjectURL = () => 'blob:preview';
      static revokeObjectURL = () => {};
    },
  );
  resetTauriMock();
  disk = new Map();
  writeMs = 10;
  const save = (args?: Record<string, unknown>) =>
    after(writeMs, () => {
      disk.set(args!.path as string, args!.adjustments as Adjustments);
      return { history: args!.history ?? null, adjustments: args!.adjustments, historyWarning: null };
    });
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, (args) =>
    after(20, () => ({ adjustments: structuredClone(disk.get(args!.path as string) ?? null) })),
  );
  mockCommand(Invokes.LoadImage, () =>
    after(20, () => ({ load_generation: 1, exif: {}, height: 400, width: 600, is_raw: true, metadata: null })),
  );
  mockCommand(Invokes.ReadEditHistory, () => after(10, () => ({ history: null, warning: null, writable: true })));
  mockCommand(Invokes.HistoryList, () => []);
  mockCommand(Invokes.HistoryState, () => INITIAL_ADJUSTMENTS);
  mockCommand(Invokes.ApplyAdjustments, () => new ArrayBuffer(8));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, save);
  mockCommand(Invokes.SaveMetadataAndEditHistory, save);

  useSettingsStore.setState({ appSettings: { useWgpuRenderer: false } as AppSettings });
  useLibraryStore.setState({ imageList: [A, B].map((path) => ({ path }) as ImageFile) });
  const refs = {
    transformWrapperRef: { current: null },
    preloadedDataRef: { current: null },
    cachedEditStateRef: { current: null },
    selectedImagePathRef: { current: null },
    isBackendReadyRef: { current: true },
    latestRenderedJobIdRef: { current: 0 },
    previewJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
    prevAdjustmentsRef: { current: null },
  } as AppNavigationProps['refs'];
  function Harness() {
    navigation = useAppNavigation({ clearThumbnailQueue: () => {}, refs });
    actions = useEditorActions();
    useSavedHistorySync();
    useImageLoader(refs.cachedEditStateRef as unknown as RefObject<Record<string, unknown> | null>);
    useImageProcessing(refs.transformWrapperRef as never, refs.prevAdjustmentsRef as never, refs);
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});

afterEach(async () => {
  await act(async () => root.unmount());
  debouncedSave.cancel();
  globalImageCache.clear();
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  stores.forEach((reset) => reset());
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('going back before the next photo has loaded writes nothing', async () => {
  await open(A, 1000);
  await open(B, 10);
  expect(globalImageCache.get(A)).toBeDefined();
  await open(A, 1000);
  expect(saves()).toEqual([]);
});

it('loading a photo again writes nothing', async () => {
  await open(A, 1000);
  await open(B, 10);
  globalImageCache.clear();
  await open(A, 1000);
  expect(useEditorStore.getState().selectedImage?.isReady).toBe(true);
  expect(saves()).toEqual([]);
});

it('taking over values another program wrote meanwhile writes nothing', async () => {
  await open(A, 1000);
  await open(B, 10);
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
  await open(A, 1000);
  expect(useEditorStore.getState().adjustments.exposure).toBe(0.4);
  expect(saves()).toEqual([]);
});

it('opening a photo with steps in the catalog writes nothing', async () => {
  mockCommand(Invokes.HistoryList, () =>
    after(100, () => [{ id: 's1', at: 1, kind: 'edit', keys: ['exposure'], label: null }]),
  );
  await open(A, 1000);
  expect(useEditorStore.getState().history).toHaveLength(2);
  expect(saves()).toEqual([]);
});

it('an edit survives coming back while it is still being written', async () => {
  writeMs = 2000;
  await open(A, 1000);
  await act(async () => actions.setAdjustments({ exposure: 0.7 }));
  await open(B, 100);
  globalImageCache.clear();
  await open(A, 5000);
  expect(useEditorStore.getState().adjustments.exposure).toBe(0.7);
  expect(disk.get(A)?.exposure).toBe(0.7);
  expect(saves().map(([, args]) => args?.path)).toEqual([A]);
});

it.each([
  ['opened', false],
  ['opened again', true],
])('a slider dragged as soon as a photo is %s is saved, also when its History cannot be', async (_, isAgain) => {
  mockCommand(Invokes.ReadEditHistory, () => ({ history: null, warning: 'unreadable', writable: false }));
  if (isAgain) {
    await open(A, 1000);
    await open(B, 10);
    globalImageCache.clear();
  }
  await open(A, 1);
  while (!useEditorStore.getState().selectedImage?.isReady) await wait(1);
  await wait(10);
  const { setEditor } = useEditorStore.getState();
  await act(async () => setEditor({ isSliderDragging: true }));
  await act(async () => actions.setAdjustments({ exposure: 0.7 }));
  await wait(200);
  await act(async () => setEditor({ isSliderDragging: false }));
  await wait(2000);
  expect(disk.get(A)?.exposure).toBe(0.7);
});

it('a photo left while its write runs is not read afterwards', async () => {
  writeMs = 2000;
  await open(A, 1000);
  await act(async () => actions.setAdjustments({ exposure: 0.7 }));
  await open(B, 100);
  globalImageCache.clear();
  const reads = () =>
    invoke.mock.calls.filter(([command, args]) => command === Invokes.LoadMetadata && args?.path === A).length;
  const before = reads();
  await open(A, 100);
  await open(B, 5000);
  expect(reads()).toBe(before);
});
