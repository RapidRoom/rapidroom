import { beforeEach, describe, expect, it } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { useEditorStore } from '../store/useEditorStore';
import type { Preset } from '../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import {
  hashPresetAdjustments,
  loadAppliedPreset,
  rememberAppliedPreset,
  rememberAppliedStyleStack,
  unsavedAppliedPreset,
  useAppliedPresetStore,
  waitForAppliedPresetWrites,
  type AppliedPreset,
} from './appliedPreset';
import { setLoadedBatches } from './autoSyncBatch';
import { markEditorDraftLoaded, prepareEditorDraftForXmpImport } from './editorAutosave';
import {
  holdPhotoWrites,
  pausePhotoWrites,
  pendingPhotoWriteDrafts,
  registerPhotoWriteIntent,
} from './photoWriteQueue';
import { activeStyleStack, commitPresetApplication, preparePresetApplication } from './presetApplication';
import { followWritten } from './rapidroom/batchEdits';

const style = { id: 'warm', name: 'Warm' };
const savedTo = () =>
  invoke.mock.calls
    .filter(([name]) => name === 'save_applied_preset')
    .map(([, args]) => (args as { path: string }).path);

const original = useEditorStore.getState();

beforeEach(async () => {
  await waitForAppliedPresetWrites();
  useEditorStore.setState(original, true);
  useAppliedPresetStore.setState({ records: {} });
  setLoadedBatches(undefined);
  invoke.mockClear();
  mockCommand('save_applied_preset', () => null);
  mockCommand('load_applied_preset', () => null);
});
const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

const rename = (names: Record<string, string | null>) => {
  const given = Object.keys(names);
  const { release } = holdPhotoWrites((path) => path in names, given);
  const named = Object.values(names).filter((name) => name !== null);
  return () => release((path) => (path in names ? names[path] : path), named);
};

it('writes a Style to its own photo when a rename ends before the write and gives the name to another', async () => {
  const end = rename({ '/a.NEF': '/b.NEF', '/b.NEF': '/a.NEF' });
  const saved = rememberAppliedPreset('/a.NEF', style, 100, { ...INITIAL_ADJUSTMENTS });
  await wait(50);
  end();
  await saved;
  expect(savedTo()).toEqual(['/b.NEF']);
});

it('writes no Style for a photo that was deleted before the write', async () => {
  const end = rename({ '/gone.NEF': null });
  const saved = rememberAppliedPreset('/gone.NEF', style, 100, { ...INITIAL_ADJUSTMENTS });
  await wait(50);
  end();
  await saved;
  expect(savedTo()).toEqual([]);
});

it('keeps the Style of a photo that was renamed while an import took its edit', async () => {
  const resume = pausePhotoWrites();
  const end = rename({ '/old.NEF': '/new.NEF' });
  const saved = rememberAppliedPreset('/old.NEF', style, 100, { ...INITIAL_ADJUSTMENTS });
  await wait(50);
  end();
  await wait(300);
  resume(() => false);
  await saved;
  expect(savedTo()).toEqual(['/new.NEF']);
});

/** What was written: the photo and the Styles that it then has. */
const saves = () =>
  invoke.mock.calls
    .filter(([name]) => name === 'save_applied_preset')
    .map(([, args]) => {
      const { path, record } = args as { path: string; record: AppliedPreset | null };
      return [path, record?.stack?.entries.map(({ name }) => name) ?? record?.name ?? null];
    });
const recordOf = (path: string) => useAppliedPresetStore.getState().records[path]?.name;
const edit = (exposure: number): Adjustments => ({ ...INITIAL_ADJUSTMENTS, exposure });
const open = (path: string, adjustments: Adjustments) =>
  useEditorStore.setState({
    selectedImage: { path, isReady: true, width: 6000, height: 4000, exif: {}, isRaw: true, thumbnailUrl: '' },
    adjustments,
    history: [adjustments],
    historyIndex: 0,
  });
const setStyle = (name: string, adjustments: Partial<Adjustments>) => {
  const preset: Preset = { id: name, name, presetType: 'style', adjustments };
  commitPresetApplication(preparePresetApplication(preset, 100), (next) =>
    useEditorStore.setState({ adjustments: next }),
  );
  return useEditorStore.getState().adjustments;
};
const shownStyles = () => activeStyleStack()?.entries.map(({ name }) => name) ?? [];

describe('a Style that still waits to be written when its photo gets another name', () => {
  it('is shown under the new name, and the next Style is added to it', async () => {
    open('/p1.NEF', edit(0));
    const end = rename({ '/p1.NEF': '/p2.NEF' });
    const edited = setStyle('Warm', { exposure: 1 });
    end();
    // The Editor reads the edit again under the new name, before the file has the Style.
    open('/p2.NEF', { ...edited });
    await loadAppliedPreset('/p2.NEF');
    expect(shownStyles()).toEqual(['Warm']);
    setStyle('Crisp', { contrast: 20 });
    await waitForAppliedPresetWrites();
    expect(saves()).toEqual([['/p2.NEF', ['Warm', 'Crisp']]]);
  });

  it('is shown when the Editor looked for it under the new name before the rename was over', async () => {
    open('/q1.NEF', edit(0));
    const end = rename({ '/q1.NEF': '/q2.NEF' });
    const edited = setStyle('Warm', { exposure: 1 });
    open('/q2.NEF', { ...edited });
    await loadAppliedPreset('/q2.NEF');
    end();
    await wait(20);
    expect(shownStyles()).toEqual(['Warm']);
    await waitForAppliedPresetWrites();
    expect(saves()).toEqual([['/q2.NEF', ['Warm']]]);
  });

  it('is replaced by one that is set or undone under the new name', async () => {
    const end = rename({ '/r1.NEF': '/r2.NEF', '/u1.NEF': '/u2.NEF' });
    void rememberAppliedPreset('/r1.NEF', style, 100, edit(1));
    void rememberAppliedPreset('/u1.NEF', style, 100, edit(1));
    end();
    void rememberAppliedPreset('/r2.NEF', { id: 'cold', name: 'Cold' }, 100, edit(2));
    void rememberAppliedStyleStack('/u2.NEF', null, edit(0));
    await waitForAppliedPresetWrites();
    expect(saves().sort()).toEqual([
      ['/r2.NEF', 'Cold'],
      ['/u2.NEF', null],
    ]);
  });

  it('does not replace one that was set under the new name right before the rename was over', async () => {
    const end = rename({ '/n1.NEF': '/n2.NEF' });
    void rememberAppliedPreset('/n1.NEF', style, 100, edit(1));
    void rememberAppliedPreset('/n2.NEF', { id: 'cold', name: 'Cold' }, 100, edit(2));
    end();
    expect(recordOf('/n2.NEF')).toBe('Cold');
    await waitForAppliedPresetWrites();
    expect(saves()).toEqual([['/n2.NEF', 'Cold']]);
  });

  it('stays apart from that of a photo that swaps names with it', async () => {
    const end = rename({ '/s1.NEF': '/s2.NEF', '/s2.NEF': '/s1.NEF' });
    void rememberAppliedPreset('/s1.NEF', style, 100, edit(1));
    void rememberAppliedPreset('/s2.NEF', { id: 'cold', name: 'Cold' }, 100, edit(2));
    end();
    expect([recordOf('/s1.NEF'), recordOf('/s2.NEF')]).toEqual(['Cold', 'Warm']);
    // Only the photo that is called s1 now.
    void rememberAppliedPreset('/s1.NEF', { id: 'soft', name: 'Soft' }, 100, edit(3));
    await waitForAppliedPresetWrites();
    expect(saves().sort()).toEqual([
      ['/s1.NEF', 'Soft'],
      ['/s2.NEF', 'Warm'],
    ]);
    expect([recordOf('/s1.NEF'), recordOf('/s2.NEF')]).toEqual(['Soft', 'Warm']);
  });

  it('follows two renames, and is dropped when the photo is deleted after one', async () => {
    const first = rename({ '/t1.NEF': '/t2.NEF', '/d1.NEF': '/d2.NEF' });
    void rememberAppliedPreset('/t1.NEF', style, 100, edit(1));
    void rememberAppliedPreset('/d1.NEF', style, 100, edit(1));
    first();
    rename({ '/t2.NEF': '/t3.NEF', '/d2.NEF': null })();
    await waitForAppliedPresetWrites();
    expect(saves()).toEqual([['/t3.NEF', 'Warm']]);
    // From here on, the file counts.
    expect(unsavedAppliedPreset('/t3.NEF')).toBeUndefined();
  });

  it('keeps the mark of the Library step that the photo was loaded with', async () => {
    const batches = [{ id: 7, undone: false }];
    const end = rename({ '/m1.NEF': '/m2.NEF' });
    void rememberAppliedPreset('/m1.NEF', style, 100, edit(1));
    end();
    setLoadedBatches({ path: '/m2.NEF', adjustments: edit(1), batches });
    await waitForAppliedPresetWrites();
    expect(invoke).toHaveBeenCalledWith('save_applied_preset', expect.objectContaining({ path: '/m2.NEF', batches }));
  });

  it('gives way to a Lightroom import right after the rename', async () => {
    open('/i1.NEF', edit(0));
    const end = rename({ '/i1.NEF': '/i2.NEF' });
    const edited = setStyle('Warm', { exposure: 1 });
    end();
    useEditorStore.setState({ selectedImage: null });
    const { draft, finish } = await prepareEditorDraftForXmpImport('/i2.NEF');
    finish(['/i2.NEF']);
    expect(draft).toMatchObject({ path: '/i2.NEF', adjustments: edited });
    await waitForAppliedPresetWrites();
    // Only the list of Styles: with `adjustments`, the imported values would be overwritten.
    expect(saves()).toEqual([['/i2.NEF', ['Warm']]]);
    expect(invoke.mock.calls.at(-1)![1]).not.toHaveProperty('adjustments');
  });

  it('gives way to an import that read the photo before the rename was over', async () => {
    open('/j1.NEF', edit(0));
    const end = rename({ '/j1.NEF': '/j2.NEF' });
    setStyle('Warm', { exposure: 1 });
    const resume = pausePhotoWrites();
    end();
    resume((path) => path !== '/j1.NEF');
    await waitForAppliedPresetWrites();
    expect(saves()).toEqual([['/j2.NEF', ['Warm']]]);
    expect(invoke.mock.calls.at(-1)![1]).not.toHaveProperty('adjustments');
  });
});

it('an import gets the edits that wait under the new names, and none of a deleted photo', () => {
  const waiting = ['/w1.NEF', '/x1.NEF'].map((path) => registerPhotoWriteIntent(path, edit(1)));
  rename({ '/w1.NEF': '/w2.NEF', '/x1.NEF': null })();
  const drafts = pendingPhotoWriteDrafts();
  waiting.forEach((intent) => intent.release());
  expect(drafts).toEqual([{ path: '/w2.NEF', adjustments: edit(1) }]);
});

it('Styles read before a swap are not shown on the photo that has the name now', async () => {
  let answer = (_: AppliedPreset | null) => {};
  mockCommand('load_applied_preset', () => new Promise((resolve) => (answer = resolve)));
  const reading = loadAppliedPreset('/v1.NEF');
  rename({ '/v1.NEF': '/v2.NEF', '/v2.NEF': '/v1.NEF' })();
  answer({ ...style, amount: 100, adjustmentsHash: '' });
  await reading;
  expect(recordOf('/v1.NEF')).toBeUndefined();
});

it('saves a Style with what Auto has written into the file since (#1328)', async () => {
  open('/auto.NEF', edit(0));
  markEditorDraftLoaded('/auto.NEF', useEditorStore.getState().adjustments);
  mockCommand('load_metadata', () => ({ adjustments: { ...edit(0), contrast: 30 } }));
  setStyle('Warm', { exposure: 1 });
  followWritten(['/auto.NEF']);
  await waitForAppliedPresetWrites();
  const call = invoke.mock.calls.findLast(([name]) => name === 'save_applied_preset');
  const { adjustments, record } = call![1] as { adjustments: Adjustments; record: AppliedPreset };
  expect([adjustments.exposure, adjustments.contrast]).toEqual([1, 30]);
  expect(record.adjustmentsHash).toBe(await hashPresetAdjustments(adjustments));
});
