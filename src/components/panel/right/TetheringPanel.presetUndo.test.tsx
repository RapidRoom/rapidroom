// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useTetheringStore } from '../../../store/useTetheringStore';
import { mockCommand, resetTauriMock } from '../../../test/tauriMock';
import type { BatchMark } from '../../../utils/autoSyncBatch';
import { forgetLibraryChanges, undoLibraryChange, useLibraryHistory } from '../../../utils/libraryUndo';
import TetheringPanel from './TetheringPanel';

interface MenuItem {
  onClick?: () => void;
}
let menu: MenuItem[] = [];

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { error: vi.fn(), info: vi.fn(), warn: vi.fn(), isActive: () => false }),
}));
vi.mock('../../../context/ContextMenuContext', () => ({
  useContextMenu: () => ({ showContextMenu: (_x: number, _y: number, items: MenuItem[]) => (menu = items) }),
}));
const warm: Record<string, unknown> = { id: 'warm', name: 'Warm', adjustments: { exposure: 1.25 } };
vi.mock('../../../hooks/usePresets', () => ({ usePresets: () => ({ presets: [{ preset: warm }] }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

interface Apply {
  paths: string[];
  adjustments: unknown;
  batches: BatchMark[];
  resolve: () => void;
  reject: (error: Error) => void;
}

let root: Root;
let host: HTMLDivElement;
let applies: Apply[];
let written: Set<number>;
let swapped: unknown[];

const flush = () => act(() => new Promise((done) => setTimeout(done, 20)));
const changes = () => useLibraryHistory.getState().past.map(({ change }) => change);
const click = async (text: string) => {
  const button = [...host.querySelectorAll('button')].find((element) => element.textContent?.includes(text))!;
  expect(button.disabled).toBe(false);
  await act(async () => button.click());
  await flush();
};

beforeEach(async () => {
  resetTauriMock();
  forgetLibraryChanges();
  delete warm.cameraModelRestriction;
  applies = [];
  written = new Set();
  swapped = [];
  let shot = 0;
  // A fake camera: every capture is a new file.
  mockCommand('tether_capture', () => `/shots/${(shot += 1)}.raw`);
  mockCommand('tether_list_cameras', () => ['Fake']);
  mockCommand('tether_get_settings', () => ({}));
  mockCommand(
    'apply_adjustments_to_paths',
    (args) =>
      new Promise((resolve, reject) => {
        const { paths, batches, adjustments } = args as unknown as Apply;
        const succeed = () => {
          batches.forEach(({ id }) => written.add(id));
          resolve(undefined);
        };
        applies.push({ paths, batches, adjustments, resolve: succeed, reject });
      }),
  );
  mockCommand('count_batch_edits', (args) => ({ count: written.has(args!.id as number) ? 1 : 0, isTooLarge: false }));
  mockCommand('swap_batch_edits', (args) => {
    swapped.push(args);
    return { restored: [], skipped: 0, failed: [] };
  });
  useLibraryStore.setState({ currentFolderPath: '/shots' });
  useTetheringStore.setState({
    autoApplyPreset: null,
    selfTimer: 0,
    isConnected: true,
    cameras: ['Fake'],
    isCapturing: false,
    autoOpenCaptured: false,
  });

  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  await act(async () =>
    root.render(
      createElement(TetheringPanel, {
        onLibraryRefresh: async () => {},
        onImageSelect: () => {},
      } as never),
    ),
  );
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.clearAllMocks();
});

const choosePreset = async () => {
  await click('editor.masks.settings.select');
  await act(async () => menu[0].onClick!());
};

it('a tethered preset is one Library undo step, named after the preset', async () => {
  await choosePreset();
  await click('tethering.triggerCapture');
  expect(applies[0].paths).toEqual(['/shots/1.raw']);
  // It shows, also if the camera's defaults have that section off (#1340).
  expect(applies[0].adjustments).toEqual({ exposure: 1.25, activeTools: { basic: true } });
  await act(async () => applies[0].resolve());
  await flush();

  expect(changes().map(({ label }) => label)).toEqual(['Warm']);
  expect(useTetheringStore.getState().isCapturing).toBe(false);
  await act(async () => void (await undoLibraryChange()));
  await flush();
  expect(swapped).toEqual([{ ids: [applies[0].batches[0].id], undo: true }]);
});

it('a second capture during the first write gets its own step, and a failed apply leaves none', async () => {
  await choosePreset();
  await click('tethering.triggerCapture');
  // A reconnect frees the button while the first write still runs.
  await act(async () => useTetheringStore.setState({ isCapturing: false }));
  await click('tethering.triggerCapture');
  expect(applies.map(({ paths }) => paths)).toEqual([['/shots/1.raw'], ['/shots/2.raw']]);
  expect(applies[1].batches[0].id).not.toBe(applies[0].batches[0].id);

  await act(async () => applies[1].resolve());
  await act(async () => applies[0].reject(new Error('disk full')));
  await flush();

  expect(changes()).toHaveLength(1);
  expect(toast.error).toHaveBeenCalledWith('tethering.toasts.presetApplyFailed');
  await act(async () => void (await undoLibraryChange()));
  await flush();
  expect(swapped).toEqual([{ ids: [applies[1].batches[0].id], undo: true }]);
});

it('a preset made for one camera is only used for captures of that camera (#1335)', async () => {
  warm.cameraModelRestriction = 'Sony ILCE-7CM2';
  let photo = { Make: 'Canon', Model: 'Canon EOS R5' };
  mockCommand('read_exif_for_paths', (args) => ({ [(args!.paths as string[])[0]]: photo }));
  await choosePreset();
  await click('tethering.triggerCapture');
  expect(applies).toEqual([]);
  expect(toast.warn).toHaveBeenCalledTimes(1);
  expect(useTetheringStore.getState().isCapturing).toBe(false);

  photo = { Make: 'SONY', Model: 'ILCE-7CM2' };
  await click('tethering.triggerCapture');
  expect(applies.map(({ paths }) => paths)).toEqual([['/shots/2.raw']]);
  await act(async () => applies[0].resolve());
  await flush();
  expect(toast.warn).toHaveBeenCalledTimes(1);
});
