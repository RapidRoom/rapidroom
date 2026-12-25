// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { useCullingPreviewPrefetch } from './useCullingPreviewPrefetch';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useProcessStore } from '../store/useProcessStore';
import { useUIStore } from '../store/useUIStore';
import type { SelectedImage } from '../types/editor';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

class LoadedImage {
  src = '';
  naturalWidth = 64;
  naturalHeight = 48;
  decode() {
    return Promise.resolve();
  }
}

const thumb = (edit: number) => `/cache/${edit.toString(16).padStart(64, '0')}_medium.jpg`;
const renders = () =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([command]) => command === 'generate_culling_preview_for_path')
    .map(([, args]) => (args as { path: string }).path);

async function settle() {
  for (let i = 0; i < 5; i++) await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
}

beforeEach(() => {
  vi.stubGlobal('Image', LoadedImage);
  URL.createObjectURL = vi.fn(() => 'blob:preview');
  URL.revokeObjectURL = vi.fn();
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    if (command === 'begin_culling_preview_batch') return 1;
    if (command === 'load_metadata') return { adjustments: { exposure: 0.5 } };
    if (command === 'generate_culling_preview_for_path') return new Uint8Array([1]);
    return undefined;
  });
  useUIStore.getState().setUI({ activeView: 'library' });
  useEditorStore.getState().setEditor({ selectedImage: null });
  useProcessStore.setState({ previews: {}, thumbnails: {}, mediumThumbnails: { A: thumb(1), B: thumb(100) } });
});

afterEach(() => {
  vi.mocked(invoke).mockReset();
  vi.unstubAllGlobals();
});

it('does not render culling previews behind the editor and catches up when the library is shown again', async () => {
  function Harness() {
    useCullingPreviewPrefetch(['A', 'B'], ['A'], 'A');
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));
  await settle();
  expect(renders()).toEqual(['A', 'B']);

  // Open A in the editor: the library stays mounted but hidden. Each edit regenerates A's thumbnail.
  await act(async () => {
    useEditorStore.getState().setEditor({ selectedImage: { path: 'A' } as SelectedImage });
    useUIStore.getState().setUI({ activeView: 'editor' });
  });
  const callsBeforeEdits = vi.mocked(invoke).mock.calls.length;
  for (let edit = 2; edit <= 6; edit++) {
    await act(async () => useProcessStore.setState({ mediumThumbnails: { A: thumb(edit), B: thumb(100) } }));
    await settle();
  }
  expect(renders()).toEqual(['A', 'B']);
  // Pausing keeps the retained decode that load_image promotes.
  expect(
    vi
      .mocked(invoke)
      .mock.calls.filter(([command]) => command === 'set_culling_retain_path')
      .at(-1),
  ).toEqual(['set_culling_retain_path', { path: 'A' }]);
  expect(vi.mocked(invoke).mock.calls).toHaveLength(callsBeforeEdits);

  // Back in the library, the latest edit is rendered once.
  await act(async () => useUIStore.getState().setUI({ activeView: 'library' }));
  await settle();
  expect(renders()).toEqual(['A', 'B', 'A']);
  expect(useProcessStore.getState().previews.A?.thumbKey).toBe(thumb(6).replace('_medium.jpg', ''));

  await act(async () => root.unmount());
});

it('lets the selected photo finish decoding when the editor opens, so the editor can join it', async () => {
  let finish: (bytes: Uint8Array) => void = () => undefined;
  vi.mocked(invoke).mockImplementation(async (command: string) => {
    if (command === 'begin_culling_preview_batch') return 1;
    if (command === 'load_metadata') return { adjustments: {} };
    if (command === 'generate_culling_preview_for_path')
      return new Promise<Uint8Array>((resolve) => (finish = resolve));
    return undefined;
  });
  function Harness() {
    useCullingPreviewPrefetch(['A', 'B'], ['A'], 'A');
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));
  await settle();
  expect(renders()).toEqual(['A']);
  const batches = () =>
    vi.mocked(invoke).mock.calls.filter(([command]) => command === 'begin_culling_preview_batch').length;
  const before = batches();

  await act(async () => {
    useEditorStore.getState().setEditor({ selectedImage: { path: 'A' } as SelectedImage });
    useUIStore.getState().setUI({ activeView: 'editor' });
  });
  await settle();
  // A new batch would cancel A's decode, and the editor loading A would have to start it again.
  expect(batches()).toBe(before);
  finish(new Uint8Array([1]));
  await settle();
  expect(renders()).toEqual(['A']);

  await act(async () => root.unmount());
});

it('sends the retained path again when the editor closes, because opening the editor clears it', async () => {
  function Harness() {
    useCullingPreviewPrefetch(['A', 'B'], ['A'], 'A');
    return null;
  }
  const retainCalls = () => vi.mocked(invoke).mock.calls.filter(([command]) => command === 'set_culling_retain_path');
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness />));
  await settle();
  expect(retainCalls()).toEqual([['set_culling_retain_path', { path: 'A' }]]);

  await act(async () => {
    useEditorStore.getState().setEditor({ selectedImage: { path: 'A' } as SelectedImage });
    useUIStore.getState().setUI({ activeView: 'editor' });
  });
  await settle();
  expect(retainCalls()).toHaveLength(1);

  await act(async () => useUIStore.getState().setUI({ activeView: 'library' }));
  await settle();
  expect(retainCalls()).toEqual([
    ['set_culling_retain_path', { path: 'A' }],
    ['set_culling_retain_path', { path: 'A' }],
  ]);

  await act(async () => root.unmount());
});

it.each(['load_metadata', 'generate_culling_preview_for_path', 'set_culling_retain_path'] as const)(
  'starts no render or decode warm-up while the editor is open when %s settles late',
  async (pendingCommand) => {
    const hasCachedPreview = pendingCommand === 'set_culling_retain_path';
    const thumbKey = thumb(1).replace('_medium.jpg', '');
    if (hasCachedPreview) {
      useProcessStore.getState().setPreview('A', 'blob:cached', thumbKey, { width: 64, height: 48 });
    }
    let settleCommand: () => void = () => undefined;
    const invokeMock = vi.mocked(invoke);
    const invokeNormally = invokeMock.getMockImplementation()!;
    invokeMock.mockImplementation(async (command, args) => {
      if (command !== pendingCommand) return invokeNormally(command, args);
      return new Promise((resolve, reject) => {
        settleCommand = () => {
          invokeMock.mockImplementation(invokeNormally);
          if (pendingCommand === 'generate_culling_preview_for_path') reject(new Error('Render failed'));
          else resolve(invokeNormally(command, args));
        };
      });
    });

    function Harness() {
      useCullingPreviewPrefetch(['A', 'B'], ['A'], 'A');
      return null;
    }

    const root = createRoot(document.createElement('div'));
    try {
      await act(async () => root.render(<Harness />));
      await settle();
      expect(invokeMock).toHaveBeenCalledWith(pendingCommand, expect.objectContaining({ path: 'A' }));
      const before = pendingCommand === 'generate_culling_preview_for_path' ? ['A'] : [];
      expect(renders()).toEqual(before);

      await act(async () => {
        useEditorStore.getState().setEditor({ selectedImage: { path: 'A' } as SelectedImage });
        useUIStore.getState().setUI({ activeView: 'editor' });
      });
      await act(async () => settleCommand());
      await settle();
      expect(renders()).toEqual(before);
      expect(invokeMock.mock.calls.filter(([command]) => command === 'warm_culling_decode')).toHaveLength(0);

      await act(async () => useUIStore.getState().setUI({ activeView: 'library' }));
      await settle();
      expect(renders()).toEqual(hasCachedPreview ? ['B'] : [...before, 'A', 'B']);
      if (hasCachedPreview)
        expect(invokeMock).toHaveBeenCalledWith('warm_culling_decode', { path: 'A', generation: 1 });
      expect(useProcessStore.getState().previews.A?.thumbKey).toBe(thumbKey);
    } finally {
      await act(async () => root.unmount());
    }
  },
);

it('keeps the previews of all twelve panes while it steps through them', async () => {
  const paths = Array.from({ length: 20 }, (_, i) => 'photo-' + i);
  const panes = paths.slice(0, 12);
  let blob = 0;
  URL.createObjectURL = vi.fn(() => 'blob:' + blob++);
  useProcessStore.setState({ mediumThumbnails: Object.fromEntries(paths.map((path, i) => [path, thumb(i + 1)])) });
  // Only the pane list knows about the first six; the selection alone would not protect them.
  useLibraryStore.setState({ cullingPanePaths: panes, multiSelectedPaths: panes.slice(-6) });
  function Harness({ active }: { active: string }) {
    useCullingPreviewPrefetch(paths, panes, active);
    return null;
  }
  const root = createRoot(document.createElement('div'));
  try {
    for (const active of [panes[11], ...panes, panes[0]]) {
      await act(async () => root.render(<Harness active={active} />));
      for (let i = 0; i < 6; i++) await settle();
      const previews = useProcessStore.getState().previews;
      expect(panes.filter((path) => !previews[path])).toEqual([]);
    }
    // Every photo is rendered once: the panes and the two after them.
    expect([...renders()].sort()).toEqual([...paths.slice(0, 14)].sort());
  } finally {
    await act(async () => root.unmount());
    useLibraryStore.setState({ cullingPanePaths: null, multiSelectedPaths: [] });
  }
});
