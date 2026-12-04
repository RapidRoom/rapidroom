// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import TaggingSubMenu from './TaggingSubMenu';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { Invokes } from '../../../types/invokes';
import type { AppSettings } from '../../../types/settings';

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn() } }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibraryState = useLibraryStore.getState();
afterEach(() => {
  useLibraryStore.setState(initialLibraryState, true);
  mocks.invoke.mockReset();
});

const photo = (path: string, tags: string[]) => ({
  path,
  modified: 0,
  is_raw: true,
  is_edited: false,
  is_virtual_copy: false,
  is_video: false,
  is_cloud_placeholder: false,
  rating: 0,
  exif: null,
  group_id: 'group-1',
  tags,
  flag: null,
});

it('adds a keyword to group members that lack it even when the shown photo already has it', async () => {
  mocks.invoke.mockResolvedValue([]);
  useLibraryStore.setState({
    imageList: [photo('/a.raw', ['user:beach']), photo('/a.jpg', [])] as never,
  });
  const onTagsChanged = vi.fn();
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <TaggingSubMenu
          paths={['/a.raw']}
          initialTags={[{ tag: 'beach', isUser: true }]}
          onTagsChanged={onTagsChanged}
          appSettings={{ grouping: 'filename' } as unknown as AppSettings}
          hideContextMenu={() => {}}
        />,
      ),
    );
    const input = host.querySelector('input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'beach');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(mocks.invoke).toHaveBeenCalledWith(Invokes.AddTagForPaths, {
      paths: expect.arrayContaining(['/a.raw', '/a.jpg']),
      tag: 'user:beach',
    });
    expect(onTagsChanged).toHaveBeenCalledWith(['/a.raw'], { add: 'user:beach' }, []);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

it('still does nothing when the only photo written already has the keyword', async () => {
  useLibraryStore.setState({ imageList: [photo('/a.raw', ['user:beach'])] as never });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(
        <TaggingSubMenu
          paths={['/a.raw']}
          initialTags={[{ tag: 'beach', isUser: true }]}
          onTagsChanged={vi.fn()}
          appSettings={{ grouping: 'off' } as unknown as AppSettings}
          hideContextMenu={() => {}}
        />,
      ),
    );
    const input = host.querySelector('input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'beach');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(mocks.invoke).not.toHaveBeenCalled();
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
