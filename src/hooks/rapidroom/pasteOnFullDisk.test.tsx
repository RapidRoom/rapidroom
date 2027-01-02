// @vitest-environment jsdom
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { markEditorDraftLoaded } from '../../utils/editorAutosave';
import { reportUnsavedDraft } from '../../utils/rapidroom/unsavedPhotos';
import { debouncedSave, useEditorActions } from '../useEditorActions';

const shown = vi.hoisted(() => new Map<number, string>());
vi.mock('i18next', () => ({
  default: {
    t: (key: string, options?: { failed?: number; total?: number }) =>
      options?.failed ? `${options.failed} of ${options.total}` : key,
    language: 'en',
  },
}));
vi.mock('react-toastify', () => {
  let id = 0;
  const error = vi.fn((text: string) => {
    shown.set(++id, text);
    return id;
  });
  const isActive = (id: number) => shown.has(id);
  return { toast: Object.assign(vi.fn(), { error, isActive, dismiss: (id: number) => shown.delete(id) }) };
});

const OPEN = '/open.raw';
const OTHER = '/other.raw';
const FULL = 'No space left on device';
let isCounted = false;
/** The Editor's own save of what it shows, as `useImageProcessing` asks for it. */
const autosave = async () => {
  await Promise.resolve(debouncedSave(OPEN, useEditorStore.getState().adjustments)).catch(() => {});
  await Promise.resolve(debouncedSave.flush()).catch(() => {});
};
const paste = (paths: string[]) => {
  let actions!: ReturnType<typeof useEditorActions>;
  renderToStaticMarkup(
    createElement(() => {
      actions = useEditorActions();
      return null;
    }),
  );
  actions.handlePasteAdjustments(paths);
};
const finished = () => vi.waitFor(() => expect(isCounted).toBe(true));

beforeEach(() => {
  resetTauriMock();
  shown.clear();
  vi.mocked(toast.error).mockClear();
  vi.spyOn(console, 'error').mockImplementation(() => {});
  isCounted = false;
  mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => ({
    succeeded: [],
    failed: (args!.paths as string[]).map((path) => ({ path, error: FULL })),
  }));
  mockCommand('save_metadata_and_edit_history', () => Promise.reject(FULL));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => Promise.reject(FULL));
  mockCommand('count_batch_edits', () => {
    isCounted = true;
    return { count: 0, isTooLarge: false };
  });
  const adjustments = structuredClone(INITIAL_ADJUSTMENTS);
  useSettingsStore.setState({ appSettings: {} as never });
  useEditorStore.setState({
    selectedImage: { path: OPEN, isReady: true, isRaw: true } as SelectedImage,
    copiedAdjustments: { ...INITIAL_ADJUSTMENTS, contrast: 20 },
  });
  useEditorStore.getState().resetHistory(adjustments, OPEN);
  markEditorDraftLoaded(OPEN, adjustments);
});

it.each(['after', 'before'])('a paste on a full disk has one message, the Editor saves %s it', async (when) => {
  paste([OPEN, OTHER]);
  expect(useEditorStore.getState().adjustments.contrast).toBe(20);
  if (when === 'before') reportUnsavedDraft(useEditorStore.getState().adjustments, FULL);
  await vi.waitFor(() => expect([...shown.values()]).toContain('2 of 2'));
  await autosave();
  await finished();
  expect([...shown.values()]).toEqual(['2 of 2']);
});

it('an edit that could not be saved is named once while the message shows, and the next edit again', async () => {
  const edit = (contrast: number) =>
    useEditorStore.setState(({ adjustments }) => ({ adjustments: { ...adjustments, contrast } }));
  edit(5);
  await autosave();
  await autosave();
  expect([...shown.values()]).toEqual([`Failed to save changes: ${FULL}`]);
  edit(6);
  await autosave();
  expect(shown.size).toBe(2);
  // Closed by the user: the photo is still not saved, so that it is said again.
  shown.clear();
  await autosave();
  expect(shown.size).toBe(1);
});

it('a paste that fails only for other photos leaves the message of the open one', async () => {
  mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({
    succeeded: [OPEN],
    failed: [{ path: OTHER, error: FULL }],
  }));
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: null }));
  paste([OPEN, OTHER]);
  await autosave();
  await finished();
  expect([...shown.values()].sort()).toEqual(['1 of 2', `Failed to save changes: ${FULL}`]);
});
