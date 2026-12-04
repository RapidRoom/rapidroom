import { createElement, type MouseEvent } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useAppContextMenus, type UseAppContextMenusProps } from './useAppContextMenus';
import { useLibraryStore } from '../store/useLibraryStore';
import type { ImageFile } from '../types/library';
import type { Option } from '../types/ui';
import { resetTauriMock } from '../test/tauriMock';

const { menu } = vi.hoisted(() => ({ menu: vi.fn() }));
vi.mock('../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const original = '/photos/a.ARW';
const uuidCopy = `${original}?vc=0f8fad5b-d9cb-469f-a165-70867728950e`;
const shortCopy = `${original}?vc=abc123`;
const image = (path: string): ImageFile =>
  ({ path, is_virtual_copy: path.includes('?vc='), group_id: null }) as unknown as ImageFile;

function deleteChoices(selection: string[]) {
  useLibraryStore.setState({
    cardBrowseRoot: null,
    multiSelectedPaths: selection,
    imageList: [original, uuidCopy, shortCopy].map(image),
  });
  let actions!: ReturnType<typeof useAppContextMenus>;
  function Probe() {
    actions = useAppContextMenus({} as UseAppContextMenusProps);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  actions.handleThumbnailContextMenu(
    { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 0, clientY: 0 } as unknown as MouseEvent<HTMLElement>,
    selection[0],
  );
  const options = menu.mock.calls.at(-1)![2] as Option[];
  const remove = options.find((option) => option.isDestructive && option.submenu)!;
  return remove.submenu!.map((option) => option.label);
}

describe('deleting virtual copies', () => {
  beforeEach(() => {
    resetTauriMock();
    menu.mockClear();
  });

  it.each([[[uuidCopy]], [[shortCopy]], [[uuidCopy, shortCopy]]])(
    'never offers Delete + Associated for the virtual-only selection %j',
    (selection) => {
      expect(deleteChoices(selection)).not.toContain('contextMenus.thumbnail.deleteAssociated');
    },
  );

  it('still offers Delete + Associated when the original is deliberately selected too', () => {
    expect(deleteChoices([original, uuidCopy])).toContain('contextMenus.thumbnail.deleteAssociated');
  });
});
