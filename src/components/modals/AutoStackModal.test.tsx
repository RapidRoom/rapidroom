// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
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
