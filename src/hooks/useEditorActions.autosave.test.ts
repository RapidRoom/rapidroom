import { afterEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { mockCommand, invoke } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { rememberAppliedStyleStack, hashPresetAdjustments } from '../utils/appliedPreset';
import { changeStyleStack } from '../utils/styleStack';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import '../i18n';
import { useEditorStore } from '../store/useEditorStore';
import { saveCatalogPresets } from '../store/usePresetCatalog';
import { forgetCleanEditorDraft } from '../utils/editorAutosave';
import { enqueueLibraryMetadataWrite, trackKeywordWrite } from '../utils/libraryMetadataWrites';
import {
  debouncedSave,
  editorCloseGuard,
  flushEditorDraft,
  markEditorDraftLoaded,
  markEditorDraftPersisted,
  prepareEditorDraftForXmpImport,
  waitForPendingEditorSaves,
} from './useEditorActions';

const finishWrites: Array<() => void> = [];

function pendingWrite() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((done, fail) => {
    resolve = done;
    reject = fail;
  });
  finishWrites.push(resolve);
  return { promise, resolve, reject };
}

afterEach(async () => {
  debouncedSave.cancel();
  finishWrites.splice(0).forEach((finish) => finish());
  await waitForPendingEditorSaves();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe('waiting for editor writes before XMP import', () => {
  it('does not save a clean photo selected while an older write drains', async () => {
    vi.useFakeTimers();
    const write = pendingWrite();
    let saves = 0;
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => (++saves === 1 ? write.promise : undefined));
    const image = (path: string) => ({
      path,
      exif: {},
      width: 100,
      height: 100,
      isRaw: true,
      isReady: true,
      thumbnailUrl: '',
    });
    const first = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
    const clean = { ...INITIAL_ADJUSTMENTS, exposure: 2 };
    useEditorStore.setState({ selectedImage: image('/photos/a.NEF'), adjustments: first });
    debouncedSave('/photos/a.NEF', first);
    debouncedSave.flush();
    const preparing = prepareEditorDraftForXmpImport('/photos/a.NEF');
    useEditorStore.setState({ selectedImage: image('/photos/b.NEF'), adjustments: clean });
    write.resolve();
    const pause = await preparing;
    // For a photo that is no longer open, the import writes the edit again to be sure.
    expect(pause.draft).toEqual({ path: '/photos/a.NEF', adjustments: first, unsaved: { history: null } });
    pause.finish([]);
    vi.advanceTimersByTime(1000);
    await waitForPendingEditorSaves();
    expect(
      invoke.mock.calls
        .filter(([name]) => name === Invokes.SaveMetadataAndUpdateThumbnail)
        .map(([, args]) => args?.path),
    ).toEqual(['/photos/a.NEF']);
    expect(useEditorStore.getState().adjustments).toBe(clean);
  });

  it('waits for the latest started draft write', async () => {
    vi.useFakeTimers();
    const write = pendingWrite();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => write.promise);
    debouncedSave('/photos/a.NEF', { ...INITIAL_ADJUSTMENTS, exposure: 0.5 });
    debouncedSave('/photos/a.NEF', { ...INITIAL_ADJUSTMENTS, exposure: 0.75 });
    vi.advanceTimersByTime(300);
    let finished = false;
    const flush = waitForPendingEditorSaves().then(() => {
      finished = true;
    });
    await Promise.resolve();
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path: '/photos/a.NEF',
      adjustments: expect.objectContaining({ exposure: 0.75 }),
    });
    expect(finished).toBe(false);
    write.resolve();
    await flush;
    expect(finished).toBe(true);
  });

  it('waits for an already running autosave when no debounce is queued', async () => {
    vi.useFakeTimers();
    const write = pendingWrite();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => write.promise);
    debouncedSave('/photos/a.NEF', INITIAL_ADJUSTMENTS);
    vi.advanceTimersByTime(300);
    let finished = false;
    const flush = waitForPendingEditorSaves().then(() => {
      finished = true;
    });
    await Promise.resolve();
    expect(finished).toBe(false);
    write.resolve();
    await flush;
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(finished).toBe(true);
  });

  it('holds new write requests across the whole pause and drains multiple existing writes', async () => {
    vi.useFakeTimers();
    const first = pendingWrite();
    const second = pendingWrite();
    let started = 0;
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => (++started === 1 ? first.promise : second.promise));
    useEditorStore.setState({ selectedImage: null });
    debouncedSave('/photos/a.NEF', INITIAL_ADJUSTMENTS);
    debouncedSave.flush();
    debouncedSave('/photos/b.NEF', INITIAL_ADJUSTMENTS);
    debouncedSave.flush();
    let prepared = false;
    const operation = prepareEditorDraftForXmpImport().then((pause) => {
      prepared = true;
      return pause;
    });
    const latest = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };
    debouncedSave('/photos/c.NEF', latest);
    debouncedSave.flush();
    vi.advanceTimersByTime(600);
    expect(started).toBe(2);
    first.resolve();
    for (let i = 0; i < 10; i++) await Promise.resolve();
    expect(prepared).toBe(false);
    second.resolve();
    const pause = await operation;
    expect(started).toBe(2);
    pause.finish(['/photos/a.NEF', '/photos/b.NEF']);
    vi.advanceTimersByTime(300);
    expect(invoke).toHaveBeenLastCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path: '/photos/c.NEF',
      adjustments: latest,
    });
  });

  it('keeps the pause until every started write settles even when one fails', async () => {
    vi.useFakeTimers();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const first = pendingWrite();
    const second = pendingWrite();
    let started = 0;
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => (++started === 1 ? first.promise : second.promise));
    useEditorStore.setState({ selectedImage: null });
    debouncedSave('/photos/a.NEF', INITIAL_ADJUSTMENTS);
    debouncedSave.flush();
    debouncedSave('/photos/b.NEF', INITIAL_ADJUSTMENTS);
    debouncedSave.flush();
    let settled = false;
    const operation = prepareEditorDraftForXmpImport().finally(() => {
      settled = true;
    });
    const refusal = expect(operation).rejects.toThrow('disk full');
    const latest = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };
    debouncedSave('/photos/c.NEF', latest);
    first.reject(new Error('disk full'));
    for (let i = 0; i < 10; i++) await Promise.resolve();
    vi.advanceTimersByTime(600);
    expect(settled).toBe(false);
    expect(started).toBe(2);
    second.resolve();
    await refusal;
    vi.advanceTimersByTime(300);
    expect(invoke).toHaveBeenLastCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path: '/photos/c.NEF',
      adjustments: latest,
    });
  });

  it('refuses to continue after a pending write fails', async () => {
    vi.useFakeTimers();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const write = pendingWrite();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => write.promise);
    debouncedSave('/photos/a.NEF', INITIAL_ADJUSTMENTS);
    vi.advanceTimersByTime(300);
    const flush = waitForPendingEditorSaves();
    const refusal = expect(flush).rejects.toThrow('disk full');
    write.reject(new Error('disk full'));
    await refusal;
  });
});

it('a paste on the open photo that is undone at once is saved, also right after the same values were', async () => {
  vi.useFakeTimers();
  const path = '/photos/a.NEF';
  const edited = { ...INITIAL_ADJUSTMENTS, exposure: 1 };
  const saves = vi.fn();
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, saves);
  const selectedImage = { path, exif: {}, width: 100, height: 100, isRaw: true, isReady: true, thumbnailUrl: '' };
  useEditorStore.setState({ selectedImage, adjustments: INITIAL_ADJUSTMENTS });
  useEditorStore.setState({ adjustments: edited });
  flushEditorDraft();
  await waitForPendingEditorSaves();
  expect(saves).toHaveBeenCalledOnce();
  // The paste writes the file by itself; its undo shows the very same object again.
  forgetCleanEditorDraft();
  debouncedSave(path, edited);
  await vi.advanceTimersByTimeAsync(300);
  expect(saves).toHaveBeenCalledTimes(2);
});

it('serializes a delayed older autosave before a newer paired Style stack and controls', async () => {
  vi.useFakeTimers();
  const first = pendingWrite();
  const path = '/queue-style.raw';
  const writes: number[] = [];
  let controls = 0;
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, async (args) => {
    const exposure = (args?.adjustments as typeof INITIAL_ADJUSTMENTS).exposure;
    if (exposure === 1) await first.promise;
    controls = exposure;
    writes.push(exposure);
  });
  mockCommand('save_applied_preset', (args) => {
    controls = (args?.adjustments as typeof INITIAL_ADJUSTMENTS).exposure;
    writes.push(controls);
  });
  debouncedSave(path, { ...INITIAL_ADJUSTMENTS, exposure: 1 });
  debouncedSave.flush();
  debouncedSave(path, { ...INITIAL_ADJUSTMENTS, exposure: 2 });
  debouncedSave.flush();
  const base = { ...INITIAL_ADJUSTMENTS, exposure: 2 };
  const stack = changeStyleStack(
    null,
    base,
    { preset: { id: 'look', name: 'Look', presetType: 'style', adjustments: { exposure: 3 } }, amount: 100 },
    { width: 6000, height: 4000 },
  );
  await hashPresetAdjustments(stack.result);
  const saved = rememberAppliedStyleStack(path, stack, stack.result);
  await vi.advanceTimersByTimeAsync(300);
  expect(writes).toEqual([]);
  first.resolve();
  await saved;
  await waitForPendingEditorSaves();
  expect(writes).toEqual([1, 2, 3]);
  expect(controls).toBe(3);
});

it('holds paired Style writes across native XMP import and retains only their recipe after the old controls are consumed', async () => {
  vi.useFakeTimers();
  const path = '/styles-import.raw';
  const stack = changeStyleStack(
    null,
    INITIAL_ADJUSTMENTS,
    { preset: { id: 'look', name: 'Look', presetType: 'style', adjustments: { contrast: 40 } }, amount: 100 },
    { width: 6000, height: 4000 },
  );
  useEditorStore.setState({
    selectedImage: { path, width: 6000, height: 4000, isReady: true, isRaw: true, thumbnailUrl: '', exif: {} },
    adjustments: stack.result,
  });
  await hashPresetAdjustments(stack.result);
  const writes: unknown[] = [];
  mockCommand('save_applied_preset', (args) => writes.push(args));
  const saving = rememberAppliedStyleStack(path, stack, stack.result);
  const pause = await prepareEditorDraftForXmpImport(path);
  await vi.advanceTimersByTimeAsync(400);
  expect(writes).toEqual([]);
  pause.finish([path]);
  await saving;
  expect(writes).toHaveLength(1);
  expect(writes[0]).toMatchObject({ path, record: { stack: { entries: [{ presetId: 'look', amount: 100 }] } } });
  expect(writes[0]).not.toHaveProperty('adjustments');
});

it('drains an in-flight paired Style save before permitting a native XMP import', async () => {
  vi.useFakeTimers();
  const path = '/styles-import-inflight.raw';
  const stack = changeStyleStack(
    null,
    INITIAL_ADJUSTMENTS,
    { preset: { id: 'look', name: 'Look', presetType: 'style', adjustments: { contrast: 40 } }, amount: 100 },
    { width: 6000, height: 4000 },
  );
  useEditorStore.setState({
    selectedImage: { path, width: 6000, height: 4000, isReady: true, isRaw: true, thumbnailUrl: '', exif: {} },
    adjustments: stack.result,
  });
  await hashPresetAdjustments(stack.result);
  const write = pendingWrite();
  let started = false;
  mockCommand('save_applied_preset', () => {
    started = true;
    return write.promise;
  });
  const saving = rememberAppliedStyleStack(path, stack, stack.result);
  await vi.advanceTimersByTimeAsync(400);
  expect(started).toBe(true);
  let ready = false;
  const preparing = prepareEditorDraftForXmpImport(path).then((pause) => {
    ready = true;
    return pause;
  });
  await Promise.resolve();
  expect(ready).toBe(false);
  write.resolve();
  const pause = await preparing;
  expect(ready).toBe(true);
  pause.finish([]);
  await saving;
});

it.each([
  { active: true, delay: 0 },
  { active: false, delay: 0 },
  { active: false, delay: 400 },
])(
  'preserves imported controls when the pending Style intent is active=$active and import finishes after $delay ms',
  async ({ active, delay }) => {
    vi.useFakeTimers();
    const path = `/style-intent-${active}-${delay}.raw`;
    const stack = changeStyleStack(
      null,
      INITIAL_ADJUSTMENTS,
      {
        preset: { id: 'look', name: 'Look', presetType: 'style', adjustments: { exposure: 2 } },
        amount: 100,
      },
      { width: 6000, height: 4000 },
    );
    useEditorStore.setState({
      selectedImage: {
        path: active ? path : '/other-active.raw',
        width: 6000,
        height: 4000,
        isReady: true,
        isRaw: true,
        thumbnailUrl: '',
        exif: {},
      },
      adjustments: active ? stack.result : INITIAL_ADJUSTMENTS,
    });
    await hashPresetAdjustments(stack.result);
    let diskExposure: number;
    const writes: Array<Record<string, unknown>> = [];
    mockCommand('save_applied_preset', (args) => {
      writes.push(args!);
      if (args?.adjustments) diskExposure = (args.adjustments as typeof INITIAL_ADJUSTMENTS).exposure;
    });
    const saving = rememberAppliedStyleStack(path, stack, stack.result);
    const pause = await prepareEditorDraftForXmpImport(path);
    expect(pause.draft?.adjustments).toBe(stack.result);
    diskExposure = 3; // A real importer owns the sidecar during this pause.
    if (delay) await vi.advanceTimersByTimeAsync(delay);
    expect(writes).toEqual([]);
    pause.finish([path]);
    await vi.advanceTimersByTimeAsync(400);
    await saving;
    expect(diskExposure).toBe(3);
    expect(writes).toHaveLength(1);
    expect(writes[0]).not.toHaveProperty('adjustments');
    expect(writes[0]).toMatchObject({ record: { stack: { entries: [{ presetId: 'look', amount: 100 }] } } });
  },
);

describe('flushing pending editor drafts on navigation and window close', () => {
  const readyImage = (path: string) => ({
    path,
    exif: {},
    width: 100,
    height: 100,
    isRaw: true,
    isReady: true,
    thumbnailUrl: '',
  });

  it('saves an edit made before the 50 ms idle timer arms debouncedSave and avoids a duplicate save', async () => {
    vi.useFakeTimers();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
    const path = '/photos/quick-edit.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const edited = { ...INITIAL_ADJUSTMENTS, exposure: 1.25 };

    useEditorStore.setState({ selectedImage: readyImage(path), adjustments: initial });
    markEditorDraftPersisted(path, initial);
    // Unedited photo should not trigger a write on flush.
    flushEditorDraft();
    expect(invoke).not.toHaveBeenCalled();

    // Edit adjustments and flush before the 50 ms dragIdleTimer could queue debouncedSave.
    useEditorStore.setState({ adjustments: edited });
    vi.advanceTimersByTime(20);
    flushEditorDraft();
    await waitForPendingEditorSaves();

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path,
      adjustments: edited,
    });

    // If the 50 ms idle timer fires afterward with the same adjustments object, it does not write twice.
    debouncedSave(path, edited);
    vi.advanceTimersByTime(500);
    await waitForPendingEditorSaves();
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it('waits in editorCloseGuard until a flushed edit finishes writing', async () => {
    vi.useFakeTimers();
    const write = pendingWrite();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => write.promise);
    const path = '/photos/close-edit.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const edited = { ...INITIAL_ADJUSTMENTS, contrast: 35 };

    useEditorStore.setState({ selectedImage: readyImage(path), adjustments: initial });
    useEditorStore.setState({ adjustments: edited });
    vi.advanceTimersByTime(10);

    let closed = false;
    const guard = editorCloseGuard().then((allowed) => {
      closed = allowed;
      return allowed;
    });
    await Promise.resolve();

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path,
      adjustments: edited,
    });
    expect(closed).toBe(false);

    write.resolve();
    await expect(guard).resolves.toBe(true);
    expect(closed).toBe(true);
  });

  it('offers close-anyway or retry when a save fails, and retries on a subsequent close attempt', async () => {
    vi.useFakeTimers();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const firstAttempt = pendingWrite();
    const secondAttempt = pendingWrite();
    const thirdAttempt = pendingWrite();
    let calls = 0;
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => {
      calls += 1;
      if (calls === 1) return firstAttempt.promise;
      if (calls === 2) return secondAttempt.promise;
      return thirdAttempt.promise;
    });
    const path = '/photos/fail-then-retry.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const edited = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };

    useEditorStore.setState({ selectedImage: readyImage(path), adjustments: initial });
    useEditorStore.setState({ adjustments: edited });

    // Cancel keeps the window open so the user can retry.
    const cancelOnFail = vi.fn(async () => false);
    const firstGuard = editorCloseGuard(cancelOnFail);
    await Promise.resolve();
    expect(calls).toBe(1);
    firstAttempt.reject(new Error('disk full'));
    await expect(firstGuard).resolves.toBe(false);
    expect(cancelOnFail).toHaveBeenCalledTimes(1);
    expect(cancelOnFail).toHaveBeenCalledWith(expect.stringContaining('unsaved edits will be lost'), {
      okLabel: 'Close anyway (unsaved edits will be lost)',
      cancelLabel: 'Cancel',
    });

    // Draft must not have been marked clean on failure, so a second close retries the write.
    const secondGuard = editorCloseGuard(cancelOnFail);
    await Promise.resolve();
    expect(calls).toBe(2);
    secondAttempt.resolve();
    await expect(secondGuard).resolves.toBe(true);
    expect(cancelOnFail).toHaveBeenCalledTimes(1);

    // On a persistent failure, choosing "Close anyway" permits closing instead of trapping the window.
    const editedAgain = { ...INITIAL_ADJUSTMENTS, exposure: 2.0 };
    useEditorStore.setState({ adjustments: editedAgain });
    const allowCloseOnFail = vi.fn(async () => true);
    const thirdGuard = editorCloseGuard(allowCloseOnFail);
    await Promise.resolve();
    expect(calls).toBe(3);
    thirdAttempt.reject(new Error('read-only filesystem'));
    await expect(thirdGuard).resolves.toBe(true);
    expect(allowCloseOnFail).toHaveBeenCalledTimes(1);
    expect(allowCloseOnFail).toHaveBeenCalledWith(expect.stringContaining('unsaved edits will be lost'), {
      okLabel: 'Close anyway (unsaved edits will be lost)',
      cancelLabel: 'Cancel',
    });
  });

  // #1195
  it('asks when a rating or keywords that are still being saved fail, and only once', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    useEditorStore.setState({ selectedImage: null });
    const cancel = vi.fn(async () => false);
    const rate = (save: () => Promise<void>) =>
      enqueueLibraryMetadataWrite({
        paths: ['/a.NEF'],
        values: { rating: 3 },
        apply: () => () => {},
        save,
        onError() {},
      });
    for (const startFailing of [
      (write: Promise<void>) => rate(() => write),
      (write: Promise<void>) => void trackKeywordWrite(write).catch(() => {}),
    ]) {
      cancel.mockClear();
      const write = pendingWrite();
      startFailing(write.promise);
      const guard = editorCloseGuard(cancel);
      write.reject(new Error('disk full'));
      await expect(guard).resolves.toBe(false);
      expect(cancel).toHaveBeenCalledExactlyOnceWith(
        expect.stringContaining('could not be saved'),
        expect.objectContaining({ cancelLabel: 'Cancel' }),
      );
      // The failed value is gone from the grid and has its message: the next time nothing waits.
      await expect(editorCloseGuard(cancel)).resolves.toBe(true);
      expect(cancel).toHaveBeenCalledTimes(1);
    }
    // Saved for some photos only (#1194).
    const partly = pendingWrite();
    enqueueLibraryMetadataWrite({
      paths: ['/a.NEF', '/b.NEF'],
      values: { rating: 3 },
      apply: () => () => {},
      save: () => partly.promise.then(() => [{ path: '/b.NEF', reason: 'disk full' }]),
      onError() {},
    });
    const closing = editorCloseGuard(cancel);
    partly.resolve();
    await expect(closing).resolves.toBe(false);
    rate(async () => {});
    await expect(editorCloseGuard(cancel)).resolves.toBe(true);
  });

  it('writes a preset change made right before, and asks when that fails', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const message = vi.spyOn(toast, 'error').mockReturnValue('');
    useEditorStore.setState({ selectedImage: null });
    const cancel = vi.fn(async () => false);
    const save = vi.fn();
    mockCommand(Invokes.SavePresets, save);

    saveCatalogPresets([]);
    await expect(editorCloseGuard(cancel)).resolves.toBe(true);
    expect(save).toHaveBeenCalledTimes(1);

    save.mockRejectedValueOnce(new Error('disk full'));
    saveCatalogPresets([]);
    await expect(editorCloseGuard(cancel)).resolves.toBe(false);
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(message).toHaveBeenCalledWith(expect.stringContaining('disk full'), expect.anything());

    saveCatalogPresets([]);
    await expect(editorCloseGuard(cancel)).resolves.toBe(true);
  });

  it('updates the clean marker when an earlier write succeeds while a newer write fails, so undo flushes original', async () => {
    vi.useFakeTimers();
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const e1Write = pendingWrite();
    const e2Write = pendingWrite();
    let calls = 0;
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => {
      calls += 1;
      if (calls === 1) return e1Write.promise;
      if (calls === 2) return e2Write.promise;
      return undefined;
    });
    const path = '/photos/overlapping-writes.NEF';
    const original = { ...INITIAL_ADJUSTMENTS };
    const edit1 = { ...INITIAL_ADJUSTMENTS, exposure: 0.75 };
    const edit2 = { ...INITIAL_ADJUSTMENTS, exposure: 1.5 };

    useEditorStore.setState({ selectedImage: readyImage(path), adjustments: original });
    markEditorDraftLoaded(path, original);

    // E1 starts saving; before E1 finishes, E2 also starts and takes over inFlightEditorDraft.
    useEditorStore.setState({ adjustments: edit1 });
    debouncedSave(path, edit1);
    debouncedSave.flush();
    useEditorStore.setState({ adjustments: edit2 });
    debouncedSave(path, edit2);
    debouncedSave.flush();
    expect(calls).toBe(1);

    // E1 succeeds on disk, then E2 fails.
    e1Write.resolve();
    for (let i = 0; i < 5; i += 1) {
      await Promise.resolve();
    }
    expect(calls).toBe(2);
    e2Write.reject(new Error('temporary I/O error'));
    await expect(waitForPendingEditorSaves()).rejects.toThrow('temporary I/O error');

    // Undo back to the original object reference and flush: disk holds E1, so O must be written.
    useEditorStore.setState({ adjustments: original });
    flushEditorDraft();
    await waitForPendingEditorSaves();

    expect(calls).toBe(3);
    expect(invoke).toHaveBeenLastCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path,
      adjustments: original,
    });
  });

  it('asks for user confirmation when a pending save exceeds the close timeout', async () => {
    vi.useFakeTimers();
    const write = pendingWrite();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => write.promise);
    const path = '/photos/slow-close.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const edited = { ...INITIAL_ADJUSTMENTS, contrast: 25 };

    useEditorStore.setState({ selectedImage: readyImage(path), adjustments: initial });
    useEditorStore.setState({ adjustments: edited });

    const confirmCancel = vi.fn(async () => false);
    const guardCancel = editorCloseGuard(confirmCancel);
    await vi.advanceTimersByTimeAsync(3000);
    await expect(guardCancel).resolves.toBe(false);
    expect(confirmCancel).toHaveBeenCalledTimes(1);

    const confirmAllow = vi.fn(async () => true);
    const guardAllow = editorCloseGuard(confirmAllow);
    await vi.advanceTimersByTimeAsync(3000);
    await expect(guardAllow).resolves.toBe(true);
    expect(confirmAllow).toHaveBeenCalledTimes(1);

    write.resolve();
    await waitForPendingEditorSaves();
  });

  it('does not write an undone edit that was still queued when flushing on switch or close', async () => {
    vi.useFakeTimers();
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
    const path = '/photos/undo-before-flush.NEF';
    const initial = { ...INITIAL_ADJUSTMENTS };
    const edited = { ...INITIAL_ADJUSTMENTS, exposure: 0.9 };

    useEditorStore.setState({ selectedImage: readyImage(path), adjustments: initial });
    markEditorDraftLoaded(path, initial);

    // Edit and let the 50 ms timer queue debouncedSave(path, edited), then undo back to initial before 300 ms.
    useEditorStore.setState({ adjustments: edited });
    debouncedSave(path, edited);
    useEditorStore.setState({ adjustments: initial });

    flushEditorDraft();
    vi.advanceTimersByTime(500);
    await waitForPendingEditorSaves();

    // The stale queued edit was cancelled because disk already holds initial.
    expect(invoke).not.toHaveBeenCalled();

    // Conversely, if an edit was already written to disk and then undone, flushing must write initial.
    useEditorStore.setState({ adjustments: edited });
    debouncedSave(path, edited);
    debouncedSave.flush();
    await waitForPendingEditorSaves();
    expect(invoke).toHaveBeenCalledTimes(1);

    useEditorStore.setState({ adjustments: initial });
    flushEditorDraft();
    await waitForPendingEditorSaves();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith(Invokes.SaveMetadataAndUpdateThumbnail, {
      path,
      adjustments: initial,
    });
  });
});
