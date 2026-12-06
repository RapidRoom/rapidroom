// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import DuplicatesModal from './DuplicatesModal';
import { useLibraryStore } from '../../store/useLibraryStore';
import type { ImageFile } from '../../types/library';

const invoke = vi.fn();
vi.mock('@tauri-apps/api/core', () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn() }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) =>
      options && 'extras' in options ? `${key}:${options.extras}` : key,
  }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement;

const image = (path: string, extra: Partial<ImageFile> = {}): ImageFile => ({
  path,
  modified: 0,
  is_edited: false,
  rating: 0,
  flag: null,
  tags: null,
  exif: null,
  is_virtual_copy: false,
  is_cloud_placeholder: false,
  is_raw: false,
  is_video: false,
  group_id: null,
  ...extra,
});

const file = (path: string, modified: number) => ({ path, size: 1000, modified, sidecarBytes: 0 });

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => {
    if (command === 'find_duplicate_files') {
      return {
        scanned: 5,
        failed: [],
        groups: [
          // The untouched copy is older, but the rated one must win.
          { hash: 'h1', size: 1000, files: [file('/a/IMG_1.jpg', 10), file('/b/IMG_1.jpg', 20)] },
          {
            hash: 'h2',
            size: 1000,
            files: [file('/a/IMG_2.jpg', 10), file('/b/IMG_2.jpg', 20), file('/c/IMG_2.jpg', 30)],
          },
        ],
      };
    }
    throw new Error(`unexpected command ${command}`);
  });
  useLibraryStore.setState({
    imageList: [
      image('/a/IMG_1.jpg'),
      image('/b/IMG_1.jpg', { rating: 3 }),
      image('/a/IMG_2.jpg'),
      image('/b/IMG_2.jpg'),
      image('/c/IMG_2.jpg'),
    ],
    imageRatings: {},
  });
});

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
});

const button = (prefix: string) => {
  const found = Array.from(container.querySelectorAll('button')).find((b) => b.textContent?.startsWith(prefix));
  if (!found) throw new Error(`button ${prefix} not found`);
  return found;
};

const scanAndOpen = async (imageList: ImageFile[], groups: unknown[]) => {
  invoke.mockImplementation(async () => ({ scanned: 4, failed: [], groups }));
  useLibraryStore.setState({ imageList, imageRatings: {} });
  const onMarkRejected = vi.fn();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  const paths = imageList.filter((i) => !i.is_virtual_copy).map((i) => i.path);
  await act(async () => {
    root?.render(<DuplicatesModal isOpen onClose={vi.fn()} imagePaths={paths} onMarkRejected={onMarkRejected} />);
  });
  await act(async () => {
    button('modals.duplicates.start').click();
  });
  return onMarkRejected;
};

describe('DuplicatesModal worked copies', () => {
  it('starts a group unticked when two copies were both worked on', async () => {
    const onMarkRejected = await scanAndOpen(
      [
        image('/a/IMG.jpg', { rating: 2 }),
        image('/b/IMG.jpg', { is_edited: true }),
        image('/c/X.jpg'),
        image('/d/X.jpg'),
      ],
      [
        { hash: 'w', size: 1000, files: [file('/a/IMG.jpg', 10), file('/b/IMG.jpg', 20)] },
        { hash: 'x', size: 1000, files: [file('/c/X.jpg', 10), file('/d/X.jpg', 20)] },
      ],
    );
    const boxes = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'));
    expect(boxes.map((box) => box.checked)).toEqual([false, true]);
    await act(async () => {
      button('modals.duplicates.markRejected').click();
    });
    expect(onMarkRejected).toHaveBeenCalledWith(['/d/X.jpg']);
  });

  it('keeps a copy whose virtual copy carries edits', async () => {
    const onMarkRejected = await scanAndOpen(
      [
        image('/a/IMG.jpg'),
        image('/b/IMG.jpg'),
        image('/b/IMG.jpg?vc=abc', { is_virtual_copy: true, is_edited: true }),
      ],
      [{ hash: 'v', size: 1000, files: [file('/a/IMG.jpg', 10), file('/b/IMG.jpg', 20)] }],
    );
    await act(async () => {
      button('modals.duplicates.markRejected').click();
    });
    expect(onMarkRejected).toHaveBeenCalledWith(['/a/IMG.jpg']);
  });
});

describe('DuplicatesModal', () => {
  it('scans, keeps the worked copy, and only asks to flag the extras', async () => {
    const onMarkRejected = vi.fn();
    const onClose = vi.fn();
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    const paths = useLibraryStore.getState().imageList.map((i) => i.path);
    await act(async () => {
      root?.render(<DuplicatesModal isOpen onClose={onClose} imagePaths={paths} onMarkRejected={onMarkRejected} />);
    });
    await act(async () => {
      button('modals.duplicates.start').click();
    });

    expect(invoke).toHaveBeenCalledWith('find_duplicate_files', { paths });
    const checked = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="radio"]:checked')).map(
      (radio) => radio.closest('label')?.querySelector('[title]')?.getAttribute('title'),
    );
    expect(checked).toEqual(['/b/IMG_1.jpg', '/a/IMG_2.jpg']);

    await act(async () => {
      button('modals.duplicates.markRejected').click();
    });
    expect(onMarkRejected).toHaveBeenCalledTimes(1);
    expect(onMarkRejected).toHaveBeenCalledWith(['/a/IMG_1.jpg', '/b/IMG_2.jpg', '/c/IMG_2.jpg']);
    // Only the read-only scan reached the backend: nothing deletes, moves or trashes files.
    expect(invoke.mock.calls.map(([command]) => command)).toEqual(['find_duplicate_files']);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('leaves out a group the user unticks', async () => {
    const onMarkRejected = vi.fn();
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    const paths = useLibraryStore.getState().imageList.map((i) => i.path);
    await act(async () => {
      root?.render(<DuplicatesModal isOpen onClose={vi.fn()} imagePaths={paths} onMarkRejected={onMarkRejected} />);
    });
    await act(async () => {
      button('modals.duplicates.start').click();
    });
    await act(async () => {
      container.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    });
    expect(button('modals.duplicates.markRejected').textContent).toBe('modals.duplicates.markRejected:2');
    await act(async () => {
      button('modals.duplicates.markRejected').click();
    });
    expect(onMarkRejected).toHaveBeenCalledWith(['/b/IMG_2.jpg', '/c/IMG_2.jpg']);
  });
});
