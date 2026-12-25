// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { editStack } from '../../utils/photoStacks';
import { debouncedSave, debouncedSetHistory, useEditorActions } from '../useEditorActions';
import { useRapidRoomNavigation } from '../useRapidRoomNavigation';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initial = [
  useEditorStore.getState(),
  useLibraryStore.getState(),
  useSettingsStore.getState(),
  useUIStore.getState(),
] as const;
const image = (path: string, isReady = true) =>
  ({ path, width: 6000, height: 4000, isRaw: false, exif: {}, isReady, thumbnailUrl: '' }) as SelectedImage;
let root: Root;
let actions: ReturnType<typeof useEditorActions>;
let click: (path: string) => void;

beforeEach(async () => {
  resetTauriMock();
  useEditorStore.setState(initial[0], true);
  useLibraryStore.setState(initial[1], true);
  useSettingsStore.setState(initial[2], true);
  useUIStore.setState(initial[3], true);
  mockCommand(Invokes.LoadMetadata, (args) => ({
    adjustments: { ...INITIAL_ADJUSTMENTS, exposure: args?.path === '/new.jpg' ? 1.5 : -1 },
  }));
  mockCommand(Invokes.GetDefaultRawLensAdjustments, () => ({}));
  mockCommand(Invokes.GetDefaultAdjustments, () => structuredClone(INITIAL_ADJUSTMENTS));
  useEditorStore.setState({
    selectedImage: image('/old.jpg'),
    adjustments: { ...INITIAL_ADJUSTMENTS, exposure: -1 },
  });
  function Harness() {
    actions = useEditorActions();
    click = useRapidRoomNavigation({
      refs: { transformWrapperRef: { current: null }, selectedImagePathRef: { current: null } },
      getActions: vi.fn(),
    }).beginImageSelection;
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  click('/new.jpg');
});

afterEach(async () => {
  await act(async () => root.unmount());
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
});

const copied = () => useEditorStore.getState().copiedAdjustments?.exposure;

it.each(['library', 'editor'] as const)(
  'Ctrl+C right after a click in the %s copies the clicked photo, not the one still open behind it',
  async (activeView) => {
    useUIStore.setState({ activeView });
    await act(async () => {
      const copy = actions.handleCopyAdjustments();
      // The editor session catches up with the click while the copy is still being read.
      useEditorStore.setState({ selectedImage: image('/new.jpg', false) });
      await copy;
    });
    expect(copied()).toBe(1.5);
  },
);

it("reads the clicked photo from disk while the editor still holds the previous photo's recipe", async () => {
  useUIStore.setState({ activeView: 'library' });
  useEditorStore.setState({ selectedImage: image('/new.jpg', false) });
  await act(async () => actions.handleCopyAdjustments());
  expect(copied()).toBe(1.5);
});

it('copies the open photo in the editor after another photo became the cover of its stack', async () => {
  useUIStore.setState({ activeView: 'editor' });
  click('/old.jpg');
  mockCommand(Invokes.EditPhotoStack, () => []);
  await act(async () => editStack(['/new.jpg'], 'cover'));
  await act(async () => actions.handleCopyAdjustments());
  expect(copied()).toBe(-1);
});
