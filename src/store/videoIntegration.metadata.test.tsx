// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';
import { LibraryDisplayMode, type AppSettings } from '../types/settings';
import { type ImageFile } from '../types/library';
import { useEditorStore } from './useEditorStore';
import { useLibraryStore } from './useLibraryStore';
import { useSettingsStore } from './useSettingsStore';
import { useUIStore } from './useUIStore';
import { useMetadataFile } from './videoIntegration';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = {
  editor: useEditorStore.getState(),
  library: useLibraryStore.getState(),
  settings: useSettingsStore.getState(),
  ui: useUIStore.getState(),
};

afterEach(() => {
  useEditorStore.setState(initial.editor, true);
  useLibraryStore.setState(initial.library, true);
  useSettingsStore.setState(initial.settings, true);
  useUIStore.setState(initial.ui, true);
});

async function readMetadataFile() {
  let result!: ReturnType<typeof useMetadataFile>;
  function Probe() {
    result = useMetadataFile();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Probe)));
  await act(async () => root.unmount());
  return result;
}

it('shows the active photo of a selection when none could be opened (#1221)', async () => {
  const [path, other] = ['/photos/broken.jpg', '/photos/fine.jpg'];
  useLibraryStore.setState({
    libraryActivePath: path,
    multiSelectedPaths: [path, other],
    imageList: [path, other].map((entry) => ({ path: entry, exif: null }) as ImageFile),
  });
  for (const activeView of ['library', 'editor'] as const) {
    useUIStore.setState({ activeView });
    expect(await readMetadataFile()).toMatchObject({ file: { path }, editable: true });
  }
  useLibraryStore.setState({ libraryActivePath: null, multiSelectedPaths: [] });
  expect((await readMetadataFile()).file).toBeNull();
});

describe('useMetadataFile in culling', () => {
  const path = '/photos/cull-a.ARW';

  function cull(mode: LibraryDisplayMode) {
    useSettingsStore.setState({ appSettings: { libraryDisplayMode: mode } as AppSettings });
    useUIStore.setState({ activeView: 'library' });
    useLibraryStore.setState({
      libraryActivePath: path,
      imageList: [{ path, exif: { Model: 'ILCE-7CM2' } } as unknown as ImageFile],
      exifByPath: { [path]: { Model: 'ILCE-7CM2', PixelXDimension: '7008', PixelYDimension: '4672' } },
    });
  }

  it('shows the active photo from the library when none is open in the editor', async () => {
    cull(LibraryDisplayMode.Cull);
    const { file, editable } = await readMetadataFile();
    expect(editable).toBe(true);
    expect(file).toMatchObject({ path, exif: { Model: 'ILCE-7CM2' }, width: 7008, height: 4672 });
  });

  it('falls back to the image list EXIF and keeps the dimensions empty when unknown', async () => {
    cull(LibraryDisplayMode.Cull);
    useLibraryStore.setState({ exifByPath: {} });
    const { file } = await readMetadataFile();
    expect(file).toMatchObject({ path, exif: { Model: 'ILCE-7CM2' }, width: 0, height: 0 });
  });

  it('keeps showing the editor image outside culling', async () => {
    cull(LibraryDisplayMode.Grid);
    useEditorStore.setState({
      selectedImage: { path: '/photos/other.ARW', exif: {}, isReady: true, width: 1, height: 1 } as never,
    });
    const { file, editable } = await readMetadataFile();
    expect(editable).toBe(true);
    expect(file?.path).toBe('/photos/other.ARW');
  });
});
