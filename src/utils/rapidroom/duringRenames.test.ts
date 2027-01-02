import { beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { startSwap } from '../../test/renames';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { Mask } from '../../types/masks';
import { INITIAL_ADJUSTMENTS, type Adjustments, type AiPatch } from '../adjustments';
import { debouncedSave, holdEditorSaves, markEditorDraftLoaded } from '../editorAutosave';
import { copySpots } from './copiedSpots';
import { listMcpStyles } from './mcpStyles';

const A = '/a.jpg';
const B = '/b.jpg';
const swapped = (path: string) => (path === A ? B : path === B ? A : path);
const edit = (exposure: number): Adjustments => ({ ...INITIAL_ADJUSTMENTS, exposure });
const later = () => new Promise((resolve) => setTimeout(resolve, 20));

beforeEach(() => {
  resetTauriMock();
  debouncedSave.cancel();
  useEditorStore.setState({ selectedImage: null });
});

it('edits from before and after the list shows the new names reach the photos that the user saw', async () => {
  const saved: unknown[] = [];
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, (args) => {
    saved.push([args?.path, (args?.adjustments as Adjustments).exposure]);
    return null;
  });
  const image = { path: A, isReady: true } as SelectedImage;
  markEditorDraftLoaded(A, INITIAL_ADJUSTMENTS);
  useEditorStore.setState({ selectedImage: image, adjustments: INITIAL_ADJUSTMENTS });
  const release = await holdEditorSaves(image, [A, B]);
  useEditorStore.setState({ adjustments: edit(1) });
  debouncedSave(A, edit(1));
  release.giveNames(swapped, [A, B]);
  useEditorStore.setState({ selectedImage: null });
  debouncedSave(A, edit(2));
  await later();
  expect(saved).toEqual([]);
  release(swapped, [A, B]);
  await vi.waitFor(() =>
    expect(saved).toEqual([
      [B, 1],
      [A, 2],
    ]),
  );
});

it('the copied clone and heal spots are those of the photo', async () => {
  // The files have their new names already.
  mockCommand(Invokes.CopySpots, (args) => (args?.path === B ? 'its own' : 'of the other photo'));
  const stamp = { id: 's', visible: true, subMasks: [{ type: Mask.Clone }] } as unknown as AiPatch;
  const end = startSwap(A, B);
  const copied = copySpots(A, { ...INITIAL_ADJUSTMENTS, aiPatches: [stamp] });
  await later();
  end();
  expect(await copied).toBe('its own');
});

it("an assistant reads the photo's own Styles", async () => {
  const read = vi.fn<(args?: Record<string, unknown>) => unknown>(() => ({
    saved: '',
    adjustments: null,
    record: null,
    size: null,
    cameraModel: null,
  }));
  mockCommand('read_batch_style_photo', read);
  const end = startSwap(A, B);
  const styles = listMcpStyles(A);
  await later();
  end();
  await styles;
  expect(read.mock.lastCall?.[0]).toMatchObject({ path: B });
});
