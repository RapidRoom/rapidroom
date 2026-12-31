import { beforeEach, expect, it, vi } from 'vitest';
import { debouncedSave } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { createVirtualCopy } from '../../store/useNavigatorStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS } from '../adjustments';
import { rememberAppliedStyleStack } from '../appliedPreset';
import { copySaved } from './copySaved';
import { moveWithEdits } from './moveWithEdits';

// #990: a copy made right after an edit has the edit.

const PATH = '/p/a.raw';
let log: string[] = [];
let endSave = () => {};

beforeEach(() => {
  resetTauriMock();
  log = [];
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, async (args) => {
    log.push('save');
    if (log.length === 1) await new Promise<void>((resolve) => (endSave = resolve));
    log.push(`saved ${(args?.adjustments as { exposure: number }).exposure}`);
  });
  mockCommand(Invokes.CreateVirtualCopy, (args) => void log.push(`copy ${args?.sourceVirtualPath}`));
  debouncedSave.cancel();
  useEditorStore.setState({
    selectedImage: { path: PATH, isReady: true } as SelectedImage,
    adjustments: INITIAL_ADJUSTMENTS,
  });
});

const edit = (exposure: number) => {
  const adjustments = { ...INITIAL_ADJUSTMENTS, exposure };
  useEditorStore.setState({ adjustments });
  void debouncedSave(PATH, adjustments);
};

it('a virtual copy waits for the edit that is still to be saved, and is made once', async () => {
  edit(1);
  const copied = createVirtualCopy(PATH);
  await vi.waitFor(() => expect(log).toEqual(['save']));
  edit(2);
  endSave();
  await copied;
  expect(log.filter((entry) => entry.startsWith('copy'))).toEqual([`copy ${PATH}`]);
  expect(log.slice(0, -1)).toEqual(['save', 'saved 1', 'save', 'saved 2']);
});

it('a copy given while the photo moves is made of the file in its new place', async () => {
  useEditorStore.setState({ selectedImage: null });
  let endMove = () => {};
  const moving = moveWithEdits(
    [PATH],
    () => new Promise<void>((resolve) => (endMove = resolve)),
    () => ({ [PATH]: '/q/a.raw' }),
  );
  await new Promise((resolve) => setTimeout(resolve, 10));
  const copy = vi.fn(async () => {});
  const copied = copySaved(PATH, copy);
  await new Promise((resolve) => setTimeout(resolve, 10));
  expect(copy).not.toHaveBeenCalled();
  endMove();
  await Promise.all([moving, copied]);
  expect(copy).toHaveBeenCalledExactlyOnceWith('/q/a.raw');
});

it('a copy right after a Style has the list of Styles too', async () => {
  mockCommand('save_applied_preset', () => void log.push('styles'));
  edit(1);
  const { adjustments } = useEditorStore.getState();
  const entries = [{ presetId: 's', name: 'S', amount: 100, adjustments: { exposure: 1 } }];
  const stack = { version: 1 as const, base: INITIAL_ADJUSTMENTS, entries, overrides: [], result: adjustments };
  void rememberAppliedStyleStack(PATH, stack, adjustments);
  const copied = createVirtualCopy(PATH);
  await vi.waitFor(() => expect(log).toEqual(['save']));
  endSave();
  await copied;
  await new Promise((resolve) => setTimeout(resolve, 400));
  expect(log).toContain('styles');
  expect(log.at(-1)).toBe(`copy ${PATH}`);
});
