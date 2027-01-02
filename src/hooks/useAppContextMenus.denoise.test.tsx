import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import type { SelectedImage } from '../types/editor';
import type { ImageFile } from '../types/library';
import type { Option } from '../types/ui';

const menu = vi.hoisted(() => vi.fn());
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const raw = '/photos/a.ARW';
const copy = `${raw}?vc=abc123`;
const jpeg = '/photos/b.jpg';

it.each([
  ['raws while a JPEG is open', [raw, copy], jpeg, true],
  ['raws while no photo is open', [raw], null, true],
  ['a JPEG while a raw is open', [jpeg], raw, false],
  ['raws with a JPEG among them', [raw, jpeg], jpeg, true],
])('denoise in the Library offers the methods for %s', (_, chosen, open, isRaw) => {
  useSettingsStore.setState({ supportedTypes: { raw: ['arw'], nonRaw: ['jpg'], video: [], audio: [] } as never });
  useEditorStore.setState({
    selectedImage: open ? ({ path: open, isRaw: open === raw, isReady: true } as SelectedImage) : null,
  });
  useLibraryStore.setState({
    cardBrowseRoot: null,
    multiSelectedPaths: chosen,
    imageList: [raw, copy, jpeg].map(
      (path) => ({ path, is_virtual_copy: path === copy, group_id: null }) as unknown as ImageFile,
    ),
  });
  let actions!: ReturnType<typeof useAppContextMenus>;
  renderToStaticMarkup(
    createElement(() => {
      actions = useAppContextMenus({} as UseAppContextMenusProps);
      return null;
    }),
  );
  const event = { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 0, clientY: 0 };
  actions.handleThumbnailContextMenu(event as unknown as MouseEvent<HTMLElement>, chosen[0]);
  const all = (options: Option[]): Option[] => options.flatMap((option) => [option, ...all(option.submenu ?? [])]);
  const denoise = all(menu.mock.calls.at(-1)![2] as Option[]).find(
    ({ label }) => label === 'contextMenus.thumbnail.denoise',
  )!;
  denoise.submenu!.find(({ label }) => label === 'contextMenus.thumbnail.enable')!.onClick!();
  expect(useUIStore.getState().denoiseModalState).toMatchObject({ isOpen: true, targetPaths: chosen, isRaw });
});
