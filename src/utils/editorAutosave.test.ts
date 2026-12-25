import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../store/useEditorStore';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS } from './adjustments';
import { debouncedSave, flushEditorDraftForImage } from './editorAutosave';

const image = { path: '/a.jpg', isReady: true } as SelectedImage;
const saves = () => invoke.mock.calls.filter(([command]) => command === 'save_metadata_and_update_thumbnail').length;

beforeEach(() => {
  vi.useFakeTimers();
  resetTauriMock();
  mockCommand('save_metadata_and_update_thumbnail', () => null);
  useEditorStore.getState().setEditor({ selectedImage: image });
  useEditorStore.getState().resetHistory(structuredClone(INITIAL_ADJUSTMENTS), image.path);
});

afterEach(() => {
  debouncedSave.cancel();
  vi.useRealTimers();
});

// An undo queues its save at once, for the History, and again from the Editor's timer. When a Library
// undo flushed the first one, the second came after it and overwrote what it had put back.
it('saves an edit once when a command flushes it between its two save requests', async () => {
  const adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
  useEditorStore.getState().setEditor({ adjustments });
  debouncedSave(image.path, adjustments);
  flushEditorDraftForImage(image);
  expect(saves()).toBe(1);
  debouncedSave(image.path, adjustments);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saves()).toBe(1);

  const next = { ...adjustments, exposure: 2 };
  debouncedSave(image.path, next);
  debouncedSave(image.path, adjustments);
  await vi.advanceTimersByTimeAsync(1000);
  expect(saves()).toBe(2);
});
