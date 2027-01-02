// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import { closeMergeModal, openMergeModal, useUIStore } from '../store/useUIStore';
import { startSwap } from '../test/renames';
import { useLibraryStore } from '../store/useLibraryStore';
import { invoke, mockCommand, resetTauriMock } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { DEFAULT_MERGE_SETTINGS, type MergeKind, type MergeSettings } from '../types/library';
import { useProductivityActions } from './useProductivityActions';

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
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
        get handleSaveDenoisedImage() {
          return actions.handleSaveDenoisedImage;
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
      expect(await actions.handleSaveMerge()).toBeNull();
      expect(toast.error).toHaveBeenLastCalledWith('Error: The disk is full');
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
      expect(await actions.handleSaveMerge()).toBeNull();
      expect(toast.error).toHaveBeenLastCalledWith(expect.stringMatching(/^The merged image was saved as/));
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
      expect(await actions.handleSaveMerge()).toBeNull();
      expect(toast.error).toHaveBeenLastCalledWith(expect.stringMatching(/^The merged image was saved as/));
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

it.each<MergeKind>(['hdr', 'panorama'])(
  'keeps a late %s preview of a closed window out of the next merge',
  async (kind) => {
    const remembered = '{"deghost":"low"}';
    localStorage.setItem('rapidroom.hdrMerge', remembered);
    let answer!: (preview: unknown) => void;
    mockCommand(Invokes.UpdateMergePreview, () => new Promise((resolve) => (answer = resolve)));
    mockCommand(Invokes.DiscardMerge, () => undefined);
    await withMerge(async (actions) => {
      await act(async () => openMergeModal(kind, ['/first/1.arw', '/first/2.arw']));
      let update!: Promise<void>;
      await act(async () => {
        update = actions.handleMergeSettingsChange({
          ...DEFAULT_MERGE_SETTINGS[kind],
          autoCrop: false,
        } as MergeSettings);
      });
      await act(async () => closeMergeModal());
      await act(async () => openMergeModal('hdr', ['/second/1.arw', '/second/2.arw']));
      await act(async () => {
        answer({ base64: 'first' });
        await update;
      });
    });
    expect(useUIStore.getState().mergeModalState.preview).toBeNull();
    expect(localStorage.getItem('rapidroom.hdrMerge')).toBe(remembered);
    localStorage.removeItem('rapidroom.hdrMerge');
  },
);

it('notes that the merged photo is being saved, then that it is saved', async () => {
  let finish!: (path: string) => void;
  mockCommand(Invokes.SaveMerge, () => new Promise<string>((resolve) => (finish = resolve)));
  await withMerge(async (actions) => {
    let saved!: Promise<string | null>;
    await act(async () => void (saved = actions.handleSaveMerge()));
    expect(useUIStore.getState().mergeModalState).toMatchObject({ isSaving: true, isSaved: false });
    await act(async () => {
      finish('/card/DCIM/first_HDR.dng');
      await saved;
    });
    expect(useUIStore.getState().mergeModalState).toMatchObject({ isSaving: false, isSaved: true });
  });
});

it('notes that the denoised photo is saved, and not after a failed save', async () => {
  useUIStore.setState({
    denoiseModalState: { ...initialUi.denoiseModalState, isOpen: true, jobId: 7, targetPaths: ['/a.arw'] },
  });
  mockCommand(Invokes.SaveDenoisedImage, () => {
    throw new Error('read-only');
  });
  await withMerge(async (actions) => {
    await act(async () => void (await actions.handleSaveDenoisedImage().catch(() => {})));
    expect(useUIStore.getState().denoiseModalState).toMatchObject({ isSaving: false, isSaved: false });
    mockCommand(Invokes.SaveDenoisedImage, () => '/a_denoised.tif');
    await act(async () => void (await actions.handleSaveDenoisedImage()));
    expect(useUIStore.getState().denoiseModalState).toMatchObject({ isSaving: false, isSaved: true });
  });
});

it('stacks the merged photo with its sources, not with a photo that got the name of one', async () => {
  useLibraryStore.setState({ stackMergedResults: true });
  const end = startSwap('/card/DCIM/first.arw', '/card/DCIM/second.arw');
  mockCommand(Invokes.SaveMerge, () => {
    end();
    return '/card/DCIM/first_HDR.dng';
  });
  mockCommand(Invokes.EditPhotoStack, () => []);
  await withMerge(async (actions) => {
    await act(async () => void (await actions.handleSaveMerge()));
  });
  useLibraryStore.setState({ stackMergedResults: false });
  expect(invoke).toHaveBeenCalledWith(Invokes.EditPhotoStack, {
    paths: ['/card/DCIM/first_HDR.dng', '/card/DCIM/second.arw'],
    action: 'stack',
  });
});
