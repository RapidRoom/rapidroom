// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { open } from '@tauri-apps/plugin-dialog';
import { useUIStore } from '../store/useUIStore';
import { invoke, mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { useProductivityActions } from './useProductivityActions';

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/path', () => ({
  dirname: async (path: string) => path.slice(0, path.lastIndexOf('/')),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialUi = useUIStore.getState();

afterEach(() => {
  useUIStore.setState(initialUi, true);
});

it('lets a merge opened from a card save into a chosen library folder', async () => {
  const sourcePaths = ['/card/DCIM/first.arw', '/card/DCIM/second.arw'];
  const mergeModalState = { ...initialUi.mergeModalState, isOpen: true, sourcePaths };
  useUIStore.setState({ mergeModalState });
  vi.mocked(open).mockResolvedValueOnce('/full').mockResolvedValueOnce('/library');
  mockCommand(Invokes.SaveMerge, ({ destinationDir } = {}) => {
    if (destinationDir === '/full') throw new Error('The disk is full');
    return '/library/first_HDR.dng';
  });
  const refresh = vi.fn(async () => {});
  const root = createRoot(document.createElement('div'));
  let save!: ReturnType<typeof useProductivityActions>['handleSaveMerge'];
  function Harness() {
    save = useProductivityActions(refresh).handleSaveMerge;
    return null;
  }
  await act(async () => root.render(createElement(Harness)));
  try {
    await act(async () => {
      await expect(save()).rejects.toThrow('The disk is full');
    });
    expect(useUIStore.getState().mergeModalState.error).toBeNull();
    await act(async () => {
      expect(await save()).toBe('/library/first_HDR.dng');
    });
    expect(open).toHaveBeenCalledWith({ directory: true, defaultPath: '/card/DCIM' });
    expect(invoke).toHaveBeenCalledWith(Invokes.SaveMerge, {
      settings: mergeModalState.settings,
      destinationDir: '/library',
    });
    expect(refresh).toHaveBeenCalledOnce();
  } finally {
    await act(async () => root.unmount());
  }
});

it('finishes a saved image whose sidecar failed without asking for a folder or writing another image', async () => {
  const mergeModalState = { ...initialUi.mergeModalState, isOpen: true, sourcePaths: ['/card/DCIM/first.arw'] };
  useUIStore.setState({ mergeModalState });
  vi.mocked(open).mockReset();
  vi.mocked(open).mockResolvedValueOnce('/library');
  const saved = '/library/first_HDR.dng';
  mockCommand(Invokes.SaveMerge, ({ destinationDir } = {}) => {
    if (destinationDir)
      throw `MERGE_SIDECAR_INCOMPLETE:The merged image was saved as ${saved}, but its settings failed`;
    return saved;
  });
  const refresh = vi.fn(async () => {});
  const root = createRoot(document.createElement('div'));
  let save!: ReturnType<typeof useProductivityActions>['handleSaveMerge'];
  function Harness() {
    save = useProductivityActions(refresh).handleSaveMerge;
    return null;
  }
  await act(async () => root.render(createElement(Harness)));
  try {
    await act(async () => {
      await expect(save()).rejects.toMatch('MERGE_SIDECAR_INCOMPLETE');
    });
    expect(refresh).not.toHaveBeenCalled();
    await act(async () => {
      expect(await save()).toBe(saved);
    });
    expect(open).toHaveBeenCalledOnce();
    expect(invoke).toHaveBeenLastCalledWith(Invokes.SaveMerge, {
      settings: mergeModalState.settings,
      destinationDir: null,
    });
    expect(refresh).toHaveBeenCalledOnce();
  } finally {
    await act(async () => root.unmount());
  }
});
