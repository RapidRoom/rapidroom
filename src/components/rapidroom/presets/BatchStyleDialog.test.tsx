// @vitest-environment jsdom
import { act, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { startRename, startSwap } from '../../../test/renames';
import { mockCommand } from '../../../test/tauriMock';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../../utils/adjustments';
import type { AppliedPreset } from '../../../utils/appliedPreset';
import { debouncedSave, prepareEditorDraftForXmpImport } from '../../../utils/editorAutosave';
import { holdPhotoWrites } from '../../../utils/photoWriteQueue';
import { preparePresetApplication } from '../../../utils/presetApplication';
import { changeStyleStack } from '../../../utils/styleStack';
import { useEditorStore } from '../../../store/useEditorStore';
import { useLibraryStore } from '../../../store/useLibraryStore';
import type { Preset } from '../../../types/editor';
import { Invokes } from '../../../types/invokes';
import type { ImageFile } from '../../../types/library';
import { buildBatchStyleMenu } from '../../../hooks/rapidroom/useBatchStyleMenu';
import { usePresetCatalog } from '../../../store/usePresetCatalog';
import { useUIStore } from '../../../store/useUIStore';
import { useRecentPresetsStore } from '../../../utils/rapidroom/recentPresets';
import { nextLibraryRedo, nextLibraryUndo, useLibraryHistory } from '../../../utils/libraryUndo';
import overlay from '../../../i18n/locales/rapidroom/en.json';
import BatchStyleDialog, { applyBatchStyle, chooseBatchStyle, runBatchStyle } from './BatchStyleDialog';

const { webcrypto } = await vi.importActual<{ webcrypto: Crypto }>('node:crypto');
const { TextEncoder } = await vi.importActual<{ TextEncoder: typeof globalThis.TextEncoder }>('node:util');

const { toast } = vi.hoisted(() => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), dismiss: vi.fn(), isActive: () => false }),
}));
vi.mock('react-toastify', () => ({ toast }));

const warm: Preset = { id: 'warm', name: 'Warm', presetType: 'style', adjustments: { exposure: 1 } };
const size: [number, number] = [640, 480];
const dimensions = { width: size[0], height: size[1] };
const photo = (id: string) => `/photos/${id}.jpg`;
const fullPath = photo('full');
const a = photo('a');
const b = photo('b');
const failedPath = photo('failed');
const controls = (exposure = 0): Adjustments => ({ ...INITIAL_ADJUSTMENTS, exposure });

interface Saved {
  adjustments: Adjustments | null;
  appliedPreset: AppliedPreset | null;
}

interface Write {
  path: string;
  expected: string;
  next: string;
}

const disk = new Map<string, string>();
const batch = new Map<string, { before: string; after: string }>();
const reads = vi.fn();
const writes = vi.fn();
let camera: { cameraMake: string | null; cameraModel: string | null };
let root: Root;
let host: HTMLDivElement;

function fullPhoto(path = fullPath, firstStyle = 'one', firstAmount = 100) {
  const stack = [firstStyle, 'two', 'three'].reduce<NonNullable<AppliedPreset['stack']> | null>(
    (prior, id, index) =>
      changeStyleStack(
        prior,
        prior?.result ?? controls(),
        { preset: { ...warm, id }, amount: index === 0 ? firstAmount : 100 },
        dimensions,
      ),
    null,
  )!;
  const appliedPreset = { id: 'three', name: 'Three', amount: 100, adjustmentsHash: 'unused-for-stack', stack };
  disk.set(path, JSON.stringify({ adjustments: stack.result, appliedPreset }));
}

const button = (label: string) =>
  [...document.querySelectorAll('button')].find((element) => element.textContent === label)!;
const click = (label: string) => act(async () => button(label).click());
const until = (assertion: () => void) =>
  act(async () => {
    await vi.waitFor(assertion);
  });

function start(paths: string[]) {
  let operation!: Promise<void>;
  act(() => {
    operation = runBatchStyle(paths, warm);
  });
  return operation;
}

beforeEach(async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  Object.defineProperty(globalThis, 'crypto', { value: webcrypto, configurable: true });
  Object.defineProperty(globalThis, 'TextEncoder', { value: TextEncoder, configurable: true });
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
  }
  await i18n.use(initReactI18next).init({
    lng: 'en',
    resources: {
      en: {
        translation: {
          ...overlay,
          modals: { confirm: { cancel: 'Cancel' } },
          contextMenus: { editor: { undo: 'Undo' } },
        },
      },
    },
  });
  toast.mockClear();
  toast.info.mockClear();
  useLibraryHistory.setState({ past: [], future: [] });
  disk.clear();
  camera = { cameraMake: null, cameraModel: null };
  reads.mockReset();
  writes.mockReset();
  mockCommand('read_batch_style_photo', (args) => {
    const path = String(args?.path);
    reads(path);
    const saved = disk.get(path) ?? '{"adjustments":null,"appliedPreset":null}';
    const before = JSON.parse(saved) as Saved;
    return { saved, adjustments: before.adjustments, record: before.appliedPreset, size, ...camera };
  });
  mockCommand('write_batch_style_photos', (args) => {
    const result = writes(args?.edits);
    const succeeded: string[] = result.succeeded ?? [];
    for (const { path, expected, next } of args?.edits as Write[])
      if (succeeded.includes(path)) batch.set(path, { before: expected, after: next });
    return result;
  });
  // Like rapidroom_batch_undo.rs.
  batch.clear();
  mockCommand('count_batch_edits', () => ({ count: batch.size }));
  mockCommand('swap_batch_edits', () => {
    const [restored, edited] = [true, false].map((isSame) =>
      [...batch.keys()].filter((path) => (disk.get(path) === batch.get(path)!.after) === isSame),
    );
    restored.forEach((path) => disk.set(path, batch.get(path)!.before));
    return { restored, skipped: edited.length, failed: [] };
  });
  writes.mockImplementation((edits: Write[]) => {
    const failed: { path: string; error: string }[] = [];
    const succeeded = edits
      .filter(({ path, expected, next }) => {
        // Like write_style_sidecar: refuse when the sidecar no longer holds the expected edit.
        const current = disk.get(path) ?? '{"adjustments":null,"appliedPreset":null}';
        const error = path === failedPath ? 'read-only' : current !== expected ? 'changed' : null;
        if (error) failed.push({ path, error });
        else disk.set(path, next);
        return !error;
      })
      .map(({ path }) => path);
    return { succeeded, failed };
  });
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(<BatchStyleDialog />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  useEditorStore.setState({ selectedImage: null });
  useLibraryStore.setState({ imageList: [] });
  usePresetCatalog.setState({ presets: [], loaded: false });
  useRecentPresetsStore.getState().clearRecentPresets();
});

it('prompts with the full-stack count and writes nothing on Cancel', async () => {
  fullPhoto();
  const operation = start([a, fullPath]);
  await until(() => expect(document.querySelector('dialog')?.textContent).toContain('1 photo already has 3 Styles'));
  expect(writes).not.toHaveBeenCalled();
  await click('Cancel');
  await operation;
  expect(writes).not.toHaveBeenCalled();
});

it('resets the chosen Style to 100 on a three-Style photo and only asks to skip a fourth Style', async () => {
  fullPhoto(a, warm.id, 40);
  fullPhoto();
  const unchanged = disk.get(fullPath);

  const operation = start([a, fullPath]);
  await until(() => expect(document.querySelector('dialog')?.textContent).toContain('1 photo already has 3 Styles'));
  expect(writes).not.toHaveBeenCalled();
  await click('Skip those');
  await act(async () => operation);

  const applied = JSON.parse(disk.get(a)!) as Saved;
  expect(applied.appliedPreset?.stack?.entries.map(({ presetId, amount }) => [presetId, amount])).toEqual([
    [warm.id, 100],
    ['two', 100],
    ['three', 100],
  ]);
  expect(disk.get(fullPath)).toBe(unchanged);
});

it('applies to each remaining baseline like Develop, reports partial failure and restores every success from one Undo', async () => {
  fullPhoto();
  const originals = new Map([
    [a, JSON.stringify({ adjustments: controls(2), appliedPreset: null })],
    [b, JSON.stringify({ adjustments: controls(-2), appliedPreset: null })],
    [fullPath, disk.get(fullPath)!],
  ]);
  for (const [path, saved] of originals) disk.set(path, saved);

  const expected = [a, b].map((path) => {
    const adjustments = (JSON.parse(originals.get(path)!) as Saved).adjustments!;
    useEditorStore.setState({ selectedImage: { ...dimensions, path, isReady: true } as never, adjustments });
    return preparePresetApplication(warm, 100).application.result;
  });
  useEditorStore.setState({ selectedImage: null });

  const operation = start([a, b, fullPath, failedPath]);
  await until(() => expect(button('Skip those')).toBeDefined());
  expect(writes).not.toHaveBeenCalled();
  await click('Skip those');
  await act(async () => operation);

  expect([a, b].map((path) => (JSON.parse(disk.get(path)!) as Saved).adjustments)).toEqual(expected);
  expect(disk.get(fullPath)).toBe(originals.get(fullPath));
  expect(disk.has(failedPath)).toBe(false);
  const renderNotice = toast.mock.calls[0][0] as (props: { closeToast(): void }) => ReactNode;
  await act(async () =>
    root.render(
      <>
        <BatchStyleDialog />
        {renderNotice({ closeToast: vi.fn() })}
      </>,
    ),
  );
  expect(host.textContent).toContain('Style applied to 2 photos · 1 failed');
  expect(toast.error).toHaveBeenCalledWith('Not saved: 1 of 4 photos. failed.jpg: read-only');
  expect(host.textContent).toContain('1 skipped (3 Styles)');
  await click('Undo');
  await until(() => expect(disk).toEqual(originals));
  expect(nextLibraryUndo()).toBeNull();
  expect(nextLibraryRedo()?.label).toBe('Apply a Style to 2 photos');
});

it('allows cancellation during an in-flight chunk and starts no later writes', async () => {
  const paths = Array.from({ length: 24 }, (_, index) => photo(String(index)));
  let finishChunk!: () => void;
  writes.mockImplementationOnce(
    (edits: Write[]) =>
      new Promise((resolve) => {
        finishChunk = () => resolve({ succeeded: edits.map(({ path }) => path), failed: [] });
      }),
  );
  const operation = start(paths);
  await until(() => expect(writes).toHaveBeenCalledTimes(1));
  await click('Cancel');
  await act(async () => {
    finishChunk();
    await operation;
  });
  expect(writes).toHaveBeenCalledTimes(1);
  const notice = toast.mock.calls[0][0] as (props: { closeToast(): void }) => ReactNode;
  await act(async () => root.render(notice({ closeToast: vi.fn() })));
  expect(host.textContent).toContain('Style applied to 8 photos · Canceled');
});

it('gives the keys back as soon as the Style is given, so that Ctrl+Z takes it back', async () => {
  const operation = start(['/one.raw']);
  expect(useUIStore.getState().openModals).toBe(1);
  await act(() => operation);
  expect(useUIStore.getState().openModals).toBe(0);
});

it('asks above 200 photos before reading or writing the selection', async () => {
  const paths = Array.from({ length: 201 }, (_, index) => photo(String(index)));
  const operation = start(paths);
  await until(() => expect(document.querySelector('dialog')?.textContent).toContain('Apply this Style to 201 photos?'));
  expect(reads).not.toHaveBeenCalled();
  await click('Cancel');
  await operation;
  expect(writes).not.toHaveBeenCalled();
});

it('offers recent and favorite Styles and an All picker, excluding Tools and videos', async () => {
  const video = photo('video');
  useLibraryStore.setState({ imageList: [{ path: a }, { path: video, is_video: true }] as ImageFile[] });
  usePresetCatalog.setState({
    loaded: true,
    presets: [
      { preset: { ...warm, favorite: true } },
      { preset: { ...warm, id: 'tool', presetType: 'tool', favorite: true } },
    ],
  });
  useRecentPresetsStore.getState().recordRecentPreset(warm.id);
  const [item] = buildBatchStyleMenu(i18n.t, [a, video]);
  expect(item.label).toBe('Apply Style');
  expect(item.submenu?.map(({ label }) => label)).toEqual(['Recently used', 'Favorites', 'All…']);
  expect(item.submenu?.slice(0, 2).map((group) => group.submenu?.map(({ label }) => label))).toEqual([
    ['Warm'],
    ['Warm'],
  ]);
  await act(async () => {
    item.submenu?.[2].onClick?.();
  });
  await click('Warm');
  await until(() => expect(toast).toHaveBeenCalledTimes(1));
  expect(reads.mock.calls).toEqual([[a]]);
});

it('Undo keeps a photo edited after the batch and says so', async () => {
  const operation = start([a, b]);
  await act(async () => operation);
  const edited = JSON.stringify({ adjustments: controls(5), appliedPreset: null });
  disk.set(b, edited);
  const renderNotice = toast.mock.calls[0][0] as (props: { closeToast(): void }) => ReactNode;
  await act(async () =>
    root.render(
      <>
        <BatchStyleDialog />
        {renderNotice({ closeToast: vi.fn() })}
      </>,
    ),
  );
  await click('Undo');
  await until(() =>
    expect(toast.info).toHaveBeenCalledWith('1 photo was edited, moved or deleted since and was left alone'),
  );
  expect(disk.get(b)).toBe(edited);
  expect(disk.get(a)).toBe('{"adjustments":null,"appliedPreset":null}');
});

it('leaves out the photo the Editor is still opening', async () => {
  useEditorStore.setState({ selectedImage: { ...dimensions, path: b, isReady: false } as never });
  const operation = start([a, b]);
  await act(async () => operation);
  expect(reads.mock.calls).toEqual([[a]]);
  expect(writes.mock.calls.flat(2).map(({ path }: Write) => path)).toEqual([a]);
  expect(toast.error).toHaveBeenCalledWith(expect.stringContaining('b.jpg: The photo is still opening'));
});

const written = () => writes.mock.calls.flat(2).map(({ path }: Write) => path);

it('given during a rename, it reads and writes the photo, not the one that gets its name', async () => {
  const end = startSwap(a, b);
  const operation = start([a]);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  end();
  await act(async () => operation);
  expect(reads.mock.calls).toEqual([[b]]);
  expect(written()).toEqual([b]);
});

it('a Style chosen in a window that was open while a rename ended goes to the photos it was opened for', async () => {
  const c = photo('c');
  await act(async () => chooseBatchStyle([a, c], [warm]));
  await act(async () => startRename({ [a]: b, [b]: a, [c]: null })());
  await click(warm.name);
  await until(() => expect(written()).toEqual([b]));
});

it('given during an XMP import, it reads a photo after the edit that the import holds back', async () => {
  const order: string[] = [];
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => order.push('edit') && null);
  reads.mockImplementation(() => order.push('read'));
  const pause = await prepareEditorDraftForXmpImport();
  debouncedSave(a, controls(2));
  const applied = applyBatchStyle([a], warm, {
    amount: 100,
    signal: new AbortController().signal,
    progress: () => {},
    confirm: async () => true,
  });
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(order).toEqual([]);
  pause.finish([]);
  await applied;
  expect(order.slice(0, 2)).toEqual(['edit', 'read']);
});

it('follows a rename while it asks, and leaves out a photo that is deleted', async () => {
  fullPhoto();
  const c = photo('c');
  const operation = start([a, c, fullPath]);
  await until(() => expect(button('Skip those')).toBeDefined());
  startRename({ [a]: b, [c]: null })();
  await click('Skip those');
  await act(async () => operation);
  expect(written()).toEqual([b]);
  expect(toast.error).not.toHaveBeenCalled();
});

it('a rename that starts right before it reads is over first, and a deleted photo is left out', async () => {
  const c = photo('c');
  const { result } = await applyBatchStyle([a, c], warm, {
    signal: new AbortController().signal,
    confirm: async () => true,
    progress: (phase, current) => {
      if (phase === 'reading' && current === 0) setTimeout(startRename({ [a]: b, [b]: a, [c]: null }), 20);
    },
  });
  expect(reads.mock.calls).toEqual([[b]]);
  expect(written()).toEqual([b]);
  expect(result.failed).toEqual([]);
});

it('knows the photo that the Editor is opening by its new name', async () => {
  const end = startSwap(a, b);
  const operation = start([a]);
  useEditorStore.setState({ selectedImage: { ...dimensions, path: b, isReady: false } as never });
  end();
  await act(async () => operation);
  expect(reads).not.toHaveBeenCalled();
});

it('a rename waits for the part that is being written', async () => {
  let finish: (() => void) | undefined;
  mockCommand(
    'write_batch_style_photos',
    () => new Promise((resolve) => (finish = () => resolve({ succeeded: [a], failed: [] }))),
  );
  const operation = start([a]);
  await until(() => expect(finish).toBeDefined());
  const hold = holdPhotoWrites((path) => path === a, [a]);
  let isSettled = false;
  void hold.settled.then(() => (isSettled = true));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  expect(isSettled).toBe(false);
  finish!();
  await act(async () => hold.settled);
  hold.release((path) => path);
  await act(async () => operation);
});
it('gives a Style made for one camera to its photos only, as the Editor does', async () => {
  const sony = { ...warm, cameraModelRestriction: 'Sony ILCE-7C' };
  camera = { cameraMake: 'SONY', cameraModel: 'ILCE-7C' };
  await act(() => runBatchStyle([a], sony));
  expect((JSON.parse(disk.get(a)!) as Saved).adjustments?.exposure).toBe(1);
  camera = { cameraMake: 'SONY', cameraModel: 'ILCE-7M4' };
  await act(() => runBatchStyle([b], sony));
  expect(disk.has(b)).toBe(false);
});
