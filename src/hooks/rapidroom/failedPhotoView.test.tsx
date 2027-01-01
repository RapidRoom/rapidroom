// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '../../i18n';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { useVideoStore } from '../../store/useVideoStore';
import { Invokes } from '../../types/invokes';
import { FlagStatus, ImageFlag, type ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { forgetLibraryChanges, recordLibraryChange } from '../../utils/libraryUndo';
import { failedPhotoPath, useFailedPhoto } from '../../utils/rapidroom/failedPhoto';
import { useAppNavigation, type AppNavigationProps } from '../useAppNavigation';
import { useFileOperations } from '../useFileOperations';
import { useImageLoader } from '../useImageLoader';
import { useKeyboardShortcuts } from '../useKeyboardShortcuts';
import { useLibraryActions } from '../useLibraryActions';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
const video = useVideoStore.getState();
let root: Root;
let open: (path: string, inEditor?: boolean) => Promise<void>;
let fail: (error: string) => void;
let remove: (paths: string[]) => Promise<void>;
let refresh = async () => {};
let library: ReturnType<typeof useLibraryActions>;

const LOADED = { width: 6000, height: 4000, metadata: { adjustments: null }, exif: {}, is_raw: true };

beforeEach(async () => {
  resetTauriMock();
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: INITIAL_ADJUSTMENTS }));
  mockCommand(Invokes.LoadImage, () => new Promise((_, reject) => (fail = reject)));
  vi.spyOn(toast, 'error').mockImplementation(() => 'error');
  vi.spyOn(console, 'error').mockImplementation(() => {});
  refresh = async () => {};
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
    const navigation = useAppNavigation({ clearThumbnailQueue: () => {}, refs });
    open = navigation.handleImageSelect;
    library = useLibraryActions();
    const sortedImageList = useLibraryStore((state) => state.imageList);
    remove = useFileOperations(
      () => refresh(),
      async () => {},
      open,
      navigation.handleBackToLibrary,
      sortedImageList,
    ).executeDelete;
    useKeyboardShortcuts({
      sortedImageList,
      handleBackToLibrary: navigation.handleBackToLibrary,
      handleDeleteSelected: () => {},
      handleDeleteRejected: () => {},
      handleGoHome: () => {},
      handleImageSelect: open,
      handlePasteFiles: () => {},
      handleZoomChange: () => {},
    });
    useImageLoader(useRef(null));
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});

afterEach(async () => {
  await act(async () => root.unmount());
  useVideoStore.setState(video, true);
  useFailedPhoto.setState({ failed: null });
  useSettingsStore.setState({ appSettings: null });
  forgetLibraryChanges();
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
  expect(failedPhotoPath()).toBeNull();
  // That one fails too, with nothing after it: it was opened from the editor.
  await settle();
  await act(async () => fail('Unsupported file'));
  await settle();
  expect(useUIStore.getState().activeView).toBe('editor');
  expect(failedPhotoPath()).toBe('/photos/good.ARW');
});

const press = (code: string, init: KeyboardEventInit = {}) =>
  act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, key: code, bubbles: true, cancelable: true, ...init }));
  });

describe('a photo that can not be opened', () => {
  const photo = (name: string) => `/photos/${name}.ARW`;
  const openFirst = async () => {
    mockCommand(Invokes.LoadImage, (args) =>
      (args as { path: string }).path === photo('b') ? Promise.reject('Unsupported file') : LOADED,
    );
    useLibraryStore.setState({
      currentFolderPath: '/photos',
      imageList: ['a', 'b', 'c'].map((name) => ({ path: photo(name) }) as ImageFile),
    });
    await act(async () => open(photo('a')));
    await settle();
  };

  it('keeps the editor open with its name, and the next arrow goes on', async () => {
    await openFirst();
    await press('ArrowRight');
    await settle();
    const { selectedImage } = useEditorStore.getState();
    expect([selectedImage, useUIStore.getState().activeView]).toEqual([null, 'editor']);
    expect(useFailedPhoto.getState().failed).toEqual({
      path: photo('b'),
      message: 'Can’t open b.ARW: Unsupported file',
    });
    expect(toast.error).not.toHaveBeenCalled();
    await press('ArrowRight');
    await settle();
    expect(useEditorStore.getState().selectedImage?.path).toBe(photo('c'));
    expect(failedPhotoPath()).toBeNull();
    await press('ArrowLeft');
    await settle();
    await press('ArrowLeft');
    await settle();
    expect(useEditorStore.getState().selectedImage?.path).toBe(photo('a'));
  });

  it('brings the Library back with its name when it was opened from there', async () => {
    await openFirst();
    await act(async () => useUIStore.getState().setUI({ activeView: 'library' }));
    await act(async () => open(photo('b')));
    await settle();
    expect([useUIStore.getState().activeView, failedPhotoPath()]).toEqual(['library', null]);
    // One message, also when a double click opens it twice.
    const toastId = `cannot-open:${photo('b')}`;
    expect(toast.error).toHaveBeenCalledWith('Can’t open b.ARW: Unsupported file', { toastId });
  });

  it('lets Ctrl+Z take back the last step in the Library, and nothing of the photo before', async () => {
    await openFirst();
    // Its edits can not be read either, so the steps of the photo before are still there.
    mockCommand(Invokes.LoadMetadata, () => Promise.reject('Permission denied'));
    useEditorStore.getState().pushHistory({ ...INITIAL_ADJUSTMENTS, exposure: 1 }, 'Exposure');
    await press('ArrowRight');
    await settle();
    expect(failedPhotoPath()).toBe(photo('b'));
    await press('KeyZ', { ctrlKey: true });
    expect(useEditorStore.getState().historyIndex).toBe(1);
    const undo = vi.fn(async () => true);
    recordLibraryChange({ label: 'Stars', undo, redo: undo });
    await press('KeyZ', { ctrlKey: true });
    await settle();
    expect(undo).toHaveBeenCalledTimes(1);
  });

  it('gives its place to the next photo when it is deleted', async () => {
    await openFirst();
    await press('ArrowRight');
    await settle();
    mockCommand('delete_files_from_disk', () => ({ notTrashed: [], unfinishedRequests: [], keptCount: 0 }));
    const left = ['a', 'c'].map((name) => ({ path: photo(name) }) as ImageFile);
    refresh = async () => useLibraryStore.setState({ imageList: left });
    await act(async () => remove([photo('b')]));
    await settle();
    expect(useEditorStore.getState().selectedImage?.path).toBe(photo('c'));
  });

  it('stays the active photo when others are chosen with Ctrl, and when the choice is cleared', async () => {
    await openFirst();
    await press('ArrowRight');
    await settle();
    await act(async () => library.handleImageClick(photo('a'), { ctrlKey: true, metaKey: false, shiftKey: false }));
    expect(useLibraryStore.getState().libraryActivePath).toBe(photo('b'));
    await act(async () => library.handleClearSelection());
    const { libraryActivePath, multiSelectedPaths } = useLibraryStore.getState();
    expect([libraryActivePath, multiSelectedPaths]).toEqual([photo('b'), [photo('b')]]);
  });

  it('gives its place to the next photo when a flag hides it', async () => {
    await openFirst();
    mockCommand(Invokes.SetFlagForPaths, () => []);
    const { filterCriteria } = useLibraryStore.getState();
    useLibraryStore.setState({ filterCriteria: { ...filterCriteria, flagStatus: FlagStatus.Unflagged } });
    useUIStore.setState({ imageSelectHandler: open });
    await press('ArrowRight');
    await settle();
    await act(async () => library.handleSetFlag(ImageFlag.Reject, [photo('b')]));
    await settle();
    await settle();
    expect(useEditorStore.getState().selectedImage?.path).toBe(photo('c'));
    useLibraryStore.setState({ filterCriteria });
    useUIStore.setState({ imageSelectHandler: null });
  });
});

it('stays in a video project that was opened while the photo was loading', async () => {
  await act(async () => open('/photos/broken.ARW'));
  await settle();
  useVideoStore.setState({ session: { kind: 'project', path: '/videos/trip.rapidvideo', draft: false } });
  await act(async () => fail('Unsupported file'));
  await settle();
  expect(useUIStore.getState().activeView).toBe('editor');
});
