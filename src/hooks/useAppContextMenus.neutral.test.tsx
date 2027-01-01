import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { debouncedSave, debouncedSetHistory } from './useEditorActions';
import { useEditorStore } from '../store/useEditorStore';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import { Invokes } from '../types/invokes';
import { type Option } from '../types/ui';
import { mockCommand } from '../test/tauriMock';

const menu = vi.hoisted(() => vi.fn());
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const path = '/photos/a.NEF';

/** #1172: without the mark, the reds of a new photo would turn pink again. */
it('keeps the new way to fit strong colours when the editor resets a raw to neutral', async () => {
  const edit = { ...INITIAL_ADJUSTMENTS, exposure: 1, colorFitVersion: 1 } as Adjustments;
  const defaults = { ...INITIAL_ADJUSTMENTS, cameraMatch: true, colorFitVersion: 1 } as Adjustments;
  mockCommand(Invokes.GetDefaultAdjustments, () => ({ adjustments: defaults, camera: null, source: 'allCameras' }));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
  useEditorStore.getState().resetHistory(edit);
  useEditorStore.setState({
    selectedImage: { path, exif: {}, height: 100, width: 100, isRaw: true, isReady: true, thumbnailUrl: '' },
    adjustments: edit,
    imageDefaults: { path, adjustments: defaults, camera: null, source: 'allCameras' } as never,
  });
  let actions!: ReturnType<typeof useAppContextMenus>;
  function Probe() {
    actions = useAppContextMenus({ refreshImageList: vi.fn(async () => {}) } as unknown as UseAppContextMenusProps);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  const event = { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 1, clientY: 1 };
  actions.handleEditorContextMenu(event as unknown as MouseEvent<HTMLElement>);
  const find = (options: Option[]): Option | undefined =>
    options
      .flatMap((option) => [option, ...(option.submenu ? [find(option.submenu)] : [])])
      .find((option) => option?.label === 'contextMenus.editor.resetToNeutral');
  await find(menu.mock.calls.at(-1)![2] as Option[])!.onClick!();
  const { adjustments } = useEditorStore.getState();
  expect(adjustments.exposure).toBe(0);
  expect(adjustments.cameraMatch).toBeFalsy();
  expect(adjustments.colorFitVersion).toBe(1);
  debouncedSave.cancel();
  debouncedSetHistory.cancel();
});
