// @vitest-environment jsdom
import { act, type ReactElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import ConfirmModal from './ConfirmModal';
import DataManagementSettings, { type DataConfirmRequest } from '../panel/settings/DataManagementSettings';
import HistoryList from '../panel/editor/HistoryList';
import SnapshotsSection from '../panel/right/SnapshotsSection';
import PortableSnapshotsSection from '../rapidroom/history/PortableSnapshotsSection';
import { useSnapshotStore } from '../../store/useSnapshotStore';
import { useUIStore } from '../../store/useUIStore';
import { useSavedHistoryStore } from '../../utils/savedHistory';
import type { AppSettings } from '../../types/settings';
import type { Option } from '../../types/ui';

const mocks = vi.hoisted(() => ({ videoKind: 'none', menu: [] as Array<unknown> }));
// Something is stored of each kind, so that its Clear button is enabled.
vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (command: string) =>
    command === 'get_storage_usage' ? { immichExports: 1, thumbnails: 1 } : undefined,
  ),
  convertFileSrc: (path: string) => path,
}));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
  initReactI18next: { type: '3rdParty', init: () => {} },
}));
vi.mock('../../context/ContextMenuContext', () => ({
  useContextMenu: () => ({ showContextMenu: (_x: number, _y: number, options: unknown[]) => (mocks.menu = options) }),
}));
vi.mock('../../store/videoIntegration', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  clearProjectHistory: vi.fn(),
  restoreAfterCacheClear: vi.fn(),
  useHistoryList: () => ({ labels: ['step'], steps: [], index: 0, goTo: vi.fn() }),
  useVideoKind: () => mocks.videoKind,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const unmounts: Array<() => void> = [];
afterEach(async () => {
  await act(async () => unmounts.splice(0).forEach((unmount) => unmount()));
  useUIStore.setState({ confirmModalState: { isOpen: false } });
  mocks.videoKind = 'none';
  mocks.menu = [];
});

const render = async (element: ReactElement) => {
  const node = document.createElement('div');
  document.body.append(node);
  const root = createRoot(node);
  unmounts.push(() => {
    root.unmount();
    node.remove();
  });
  await act(async () => root.render(element));
  return node;
};

type Question = Parameters<typeof ConfirmModal>[0] | DataConfirmRequest;

const rightClick = (element: Element) =>
  act(async () => {
    element.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
  });
const choose = (label: string) =>
  act(async () => void (mocks.menu as Option[]).find((option) => option.label === label)!.onClick!());
const asked = () => useUIStore.getState().confirmModalState as Question;

// Presses the Clear button in the row that carries this tooltip.
const fromSettings = async (tooltip: string) => {
  const onRequestConfirm = vi.fn();
  const node = await render(
    <DataManagementSettings
      appSettings={{} as AppSettings}
      rootPaths={['/photos']}
      onLibraryRefresh={vi.fn()}
      onRequestConfirm={onRequestConfirm}
      onSettingsChange={vi.fn()}
    />,
  );
  let row = node.querySelector(`[data-tooltip="${tooltip}"]`);
  while (row && !row.querySelector('button')) row = row.parentElement;
  await act(async () => row!.querySelector('button')!.click());
  return onRequestConfirm.mock.calls[0][0] as DataConfirmRequest;
};

const fromHistory = async (kind: string) => {
  mocks.videoKind = kind;
  const { useEditorStore } = await import('../../store/useEditorStore');
  useEditorStore.setState({ selectedImage: { path: '/photos/a.jpg' } as never });
  const node = await render(<HistoryList />);
  await rightClick(node.querySelector('button')!);
  await choose('editor.history.clear');
  return asked();
};

const irreversible: Array<[string, () => Promise<Question>]> = [
  ['remove AI keywords', () => fromSettings('settings.data.aiTagsDesc')],
  ['remove all keywords', () => fromSettings('settings.data.allTagsDesc')],
  ['clear the kept Immich exports', () => fromSettings('settings.data.storage.immichExportsDesc')],
  [
    'delete a snapshot',
    async () => {
      useSnapshotStore.setState({ path: '/photos/a.jpg', snapshots: [{ id: '1', name: 'One', at: 1 }] });
      const node = await render(<SnapshotsSection path="/photos/a.jpg" isOpen onToggle={vi.fn()} />);
      await rightClick(node.querySelector('[data-tooltip="One"]')!);
      await choose('editor.snapshots.delete');
      return asked();
    },
  ],
  [
    'delete a saved history snapshot',
    async () => {
      useSavedHistoryStore.setState({
        path: '/photos/a.jpg',
        writable: true,
        snapshots: [{ id: '1', name: 'Two', created: 1, adjustments: {} }] as never,
      });
      const node = await render(<PortableSnapshotsSection path="/photos/a.jpg" />);
      await rightClick([...node.querySelectorAll('button')].find((b) => b.textContent?.includes('Two'))!);
      await choose('history.delete');
      return asked();
    },
  ],
  ['clear the History of a photo', () => fromHistory('none')],
  ['clear the History of a video project', () => fromHistory('project')],
];

const answer = async (question: Question) => {
  const onConfirm = vi.fn();
  await render(<ConfirmModal {...question} isOpen onClose={vi.fn()} onConfirm={onConfirm} />);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 30)));
  const confirm = [...document.querySelectorAll('button')].find((b) => b.textContent === question.confirmText)!;
  // jsdom presses no button by itself. A browser does, unless the keydown was prevented.
  const pressEnter = () =>
    act(async () => {
      const target = document.activeElement!;
      const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
      if (target.dispatchEvent(event) && target instanceof HTMLButtonElement) target.click();
    });
  return { onConfirm, confirm, pressEnter };
};

it.each(irreversible)('Enter does not %s, a click does', async (_name, ask) => {
  const question = await ask();
  const { onConfirm, confirm, pressEnter } = await answer(question);
  await pressEnter();
  expect(onConfirm).not.toHaveBeenCalled();
  await act(async () => confirm.click());
  expect(onConfirm).toHaveBeenCalledTimes(1);
});

it('Enter still clears a cache that is made again', async () => {
  const { onConfirm, confirm, pressEnter } = await answer(await fromSettings('settings.data.storage.thumbnailsDesc'));
  expect(document.activeElement).toBe(confirm);
  await pressEnter();
  expect(onConfirm).toHaveBeenCalledTimes(1);
});
