// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { useVideoStore } from '../../store/useVideoStore';
import { Invokes } from '../../types/invokes';
import type { AppSettings } from '../../types/settings';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { useAppNavigation, type AppNavigationProps } from '../useAppNavigation';
import { useImageLoader } from '../useImageLoader';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
const video = useVideoStore.getState();
let root: Root;
let open: (path: string, inEditor?: boolean) => Promise<void>;
let fail: (error: string) => void;

beforeEach(async () => {
  resetTauriMock();
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: INITIAL_ADJUSTMENTS }));
  mockCommand(Invokes.LoadImage, () => new Promise((_, reject) => (fail = reject)));
  vi.spyOn(toast, 'error').mockImplementation(() => 'error');
  vi.spyOn(console, 'error').mockImplementation(() => {});
  useUIStore.setState({ activeView: 'library' });
  useEditorStore.setState({ selectedImage: null, wgpuPhase: 'hidden' });
  useLibraryStore.setState({ multiSelectedPaths: [], libraryActivePath: null });
  function Harness() {
    const refs = useRef({
      transformWrapperRef: { current: null },
      preloadedDataRef: { current: null },
      cachedEditStateRef: { current: null },
      selectedImagePathRef: { current: null },
      isBackendReadyRef: { current: false },
      latestRenderedJobIdRef: { current: 0 },
      previewJobIdRef: { current: 0 },
      currentResRef: { current: 0 },
      prevAdjustmentsRef: { current: null },
    } as AppNavigationProps['refs']).current;
    open = useAppNavigation({ clearThumbnailQueue: () => {}, refs }).handleImageSelect;
    useImageLoader(useRef(null));
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});

afterEach(async () => {
  await act(async () => root.unmount());
  useVideoStore.setState(video, true);
  vi.restoreAllMocks();
});

it('stays in the editor for the next photo, when the one before fails while that is opening', async () => {
  await act(async () => open('/photos/broken.ARW'));
  await settle();
  let answer!: (isCached: boolean) => void;
  mockCommand('is_image_cached', () => new Promise((resolve) => (answer = resolve)));
  useSettingsStore.setState({ appSettings: { useWgpuRenderer: true } as AppSettings });
  useEditorStore.setState({ wgpuPhase: 'live' });
  let next!: Promise<void>;
  await act(async () => void (next = open('/photos/good.ARW')));
  await act(async () => fail('Unsupported file'));
  await settle();
  expect(useEditorStore.getState().selectedImage).toBeNull();
  await act(async () => {
    answer(false);
    await next;
  });
  expect(useEditorStore.getState().selectedImage?.path).toBe('/photos/good.ARW');
  expect(useUIStore.getState().activeView).toBe('editor');
  // That one fails too, with nothing after it.
  await settle();
  await act(async () => fail('Unsupported file'));
  await settle();
  expect(useUIStore.getState().activeView).toBe('library');
});

it('stays in a video project that was opened while the photo was loading', async () => {
  await act(async () => open('/photos/broken.ARW'));
  await settle();
  useVideoStore.setState({ session: { kind: 'project', path: '/videos/trip.rapidvideo', draft: false } });
  await act(async () => fail('Unsupported file'));
  await settle();
  expect(useUIStore.getState().activeView).toBe('editor');
});
