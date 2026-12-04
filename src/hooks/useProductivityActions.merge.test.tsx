// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { open } from '@tauri-apps/plugin-dialog';
import { useUIStore } from '../store/useUIStore';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { useProductivityActions } from './useProductivityActions';

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/path', () => ({
  dirname: async (path: string) => path.slice(0, path.lastIndexOf('/')),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialUi = useUIStore.getState();
const SIDECAR_INCOMPLETE = 'MERGE_SIDECAR_INCOMPLETE:';
const UNWRITABLE = 'MERGE_DESTINATION_UNWRITABLE:';

beforeEach(() => {
  resetTauriMock();
  vi.mocked(open).mockReset();
  useUIStore.setState({
    mergeModalState: { ...initialUi.mergeModalState, isOpen: true, sourcePaths: ['/card/DCIM/first.arw'] },
  });
});
afterEach(() => {
  useUIStore.setState(initialUi, true);
});

async function withMerge(
  run: (actions: ReturnType<typeof useProductivityActions>, refresh: () => void) => Promise<void>,
) {
  const refresh = vi.fn(async () => {});
  const root = createRoot(document.createElement('div'));
  let actions!: ReturnType<typeof useProductivityActions>;
  function Harness() {
    actions = useProductivityActions(refresh);
    return null;
  }
  await act(async () => root.render(createElement(Harness)));
  try {
    await run(
      {
        get handleSaveMerge() {
          return actions.handleSaveMerge;
        },
        get handleMergeSettingsChange() {
          return actions.handleMergeSettingsChange;
        },
      } as ReturnType<typeof useProductivityActions>,
      refresh,
    );
  } finally {
    await act(async () => root.unmount());
  }
}
const saveCalls = () => invoke.mock.calls.filter(([name]) => name === Invokes.SaveMerge).map(([, args]) => args);

it('saves next to the first source without opening a folder dialog', async () => {
  mockCommand(Invokes.SaveMerge, () => '/card/DCIM/first_HDR.dng');
  await withMerge(async (actions, refresh) => {
    await act(async () => {
      expect(await actions.handleSaveMerge()).toBe('/card/DCIM/first_HDR.dng');
    });
    expect(open).not.toHaveBeenCalled();
    expect(saveCalls()).toEqual([{ settings: initialUi.mergeModalState.settings, destinationDir: '/card/DCIM' }]);
    expect(refresh).toHaveBeenCalledOnce();
  });
});

it('asks for a folder only when the source folder cannot be written to', async () => {
  vi.mocked(open).mockResolvedValueOnce('/library');
  mockCommand(Invokes.SaveMerge, ({ destinationDir } = {}) => {
    if (destinationDir === '/card/DCIM') throw `${UNWRITABLE}This folder is read-only.`;
    return '/library/first_HDR.dng';
  });
  await withMerge(async (actions) => {
    await act(async () => {
      expect(await actions.handleSaveMerge()).toBe('/library/first_HDR.dng');
    });
    expect(open).toHaveBeenCalledOnce();
    expect(open).toHaveBeenCalledWith({ directory: true, defaultPath: '/card/DCIM' });
    expect(saveCalls().map((args) => args?.destinationDir)).toEqual(['/card/DCIM', '/library']);
  });
});

it('asks for a folder on the save after a failed one', async () => {
  vi.mocked(open).mockResolvedValueOnce('/other');
  mockCommand(Invokes.SaveMerge, ({ destinationDir } = {}) => {
    if (destinationDir === '/card/DCIM') throw new Error('The disk is full');
    return '/other/first_HDR.dng';
  });
  await withMerge(async (actions) => {
    await act(async () => {
      await expect(actions.handleSaveMerge()).rejects.toThrow('The disk is full');
    });
    expect(open).not.toHaveBeenCalled();
    await act(async () => {
      expect(await actions.handleSaveMerge()).toBe('/other/first_HDR.dng');
    });
    expect(open).toHaveBeenCalledOnce();
    expect(useUIStore.getState().mergeModalState.error).toBeNull();
  });
});

it('finishes a saved image whose sidecar failed without asking for a folder or writing another image', async () => {
  const saved = '/card/DCIM/first_HDR.dng';
  mockCommand(Invokes.SaveMerge, ({ destinationDir } = {}) => {
    if (destinationDir) throw `${SIDECAR_INCOMPLETE}The merged image was saved as ${saved}, but its settings failed`;
    return saved;
  });
  await withMerge(async (actions, refresh) => {
    await act(async () => {
      await expect(actions.handleSaveMerge()).rejects.toMatch(SIDECAR_INCOMPLETE);
    });
    expect(refresh).not.toHaveBeenCalled();
    await act(async () => {
      expect(await actions.handleSaveMerge()).toBe(saved);
    });
    expect(open).not.toHaveBeenCalled();
    expect(saveCalls().map((args) => args?.destinationDir)).toEqual(['/card/DCIM', null]);
    expect(refresh).toHaveBeenCalledOnce();
  });
});

it('saves changed settings as a new image instead of finishing the earlier sidecar', async () => {
  const saved = '/card/DCIM/first_HDR.dng';
  mockCommand(Invokes.SaveMerge, ({ destinationDir } = {}) => {
    if (saveCalls().length === 1)
      throw `${SIDECAR_INCOMPLETE}The merged image was saved as ${saved}, but its settings failed`;
    return destinationDir ? '/card/DCIM/first_HDR_1.dng' : saved;
  });
  mockCommand(Invokes.UpdateMergePreview, () => ({}));
  await withMerge(async (actions) => {
    await act(async () => {
      await expect(actions.handleSaveMerge()).rejects.toMatch(SIDECAR_INCOMPLETE);
    });
    const settings = { ...initialUi.mergeModalState.settings } as typeof initialUi.mergeModalState.settings;
    await act(async () => {
      await actions.handleMergeSettingsChange(settings);
    });
    await act(async () => {
      expect(await actions.handleSaveMerge()).toBe('/card/DCIM/first_HDR_1.dng');
    });
    expect(saveCalls().map((args) => args?.destinationDir)).toEqual(['/card/DCIM', '/card/DCIM']);
  });
});
