// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { listWork } from '../../test/listWork';
import { invoke, mockCommand } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Invokes } from '../../types/invokes';
import type { ImageFile } from '../../types/library';
import AutoStackModal from './AutoStackModal';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibrary = useLibraryStore.getState();
let root: Root | undefined;
let container: HTMLDivElement | undefined;

const image = (path: string, overrides: Partial<ImageFile> = {}): ImageFile => ({
  path,
  is_edited: false,
  modified: 0,
  rating: 0,
  flag: null,
  tags: null,
  exif: null,
  is_virtual_copy: false,
  is_cloud_placeholder: false,
  is_raw: false,
  is_video: false,
  group_id: null,
  ...overrides,
});

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
  container = undefined;
  useLibraryStore.setState(initialLibrary, true);
});

it('previews only local original image files', async () => {
  mockCommand(Invokes.PreviewPhotoStacks, () => []);
  useLibraryStore.setState({
    stackPreviewOpen: true,
    imageList: [
      image('/photos/a.raw', { is_raw: true }),
      image('/photos/a.jpg'),
      image('/photos/clip.mp4', { is_video: true }),
      image('/photos/project.rrproj', { is_video_project: true }),
      image('/photos/copy.jpg', { is_virtual_copy: true }),
      image('/photos/cloud.jpg', { is_cloud_placeholder: true }),
    ],
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<AutoStackModal />));
  const preview = Array.from(container.querySelectorAll('button')).find(
    (button) => button.textContent === 'stacks.preview',
  );
  expect(preview).toBeDefined();
  await act(async () => preview!.click());
  expect(invoke).toHaveBeenCalledWith(Invokes.PreviewPhotoStacks, {
    paths: ['/photos/a.raw', '/photos/a.jpg'],
    seconds: 1,
  });
});

it('looks up a large selection once after stacking other photos', async () => {
  const count = 2000;
  const photos = (folder: string) => Array.from({ length: count }, (_, i) => `/${folder}/DSC${i}.ARW`);
  const grouped = photos('bursts');
  const groups = Array.from({ length: count / 2 }, (_, i) => grouped.slice(i * 2, i * 2 + 2));
  mockCommand(Invokes.PreviewPhotoStacks, () => groups);
  mockCommand(Invokes.ApplyPhotoStacks, () => []);
  const selection = photos('single');
  useLibraryStore.setState({
    stackPreviewOpen: true,
    imageList: [...grouped, ...selection].map((path) => image(path)),
    multiSelectedPaths: selection,
    libraryActivePath: selection[0],
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<AutoStackModal />));
  const click = (label: string) =>
    act(async () =>
      Array.from(container!.querySelectorAll('button'))
        .find((button) => button.textContent === label)!
        .click(),
    );
  await click('stacks.preview');
  expect(await listWork(() => click('stacks.apply'))).toBeLessThan(count * 150);
  expect(useLibraryStore.getState().multiSelectedPaths).toEqual([]);
});
