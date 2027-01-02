// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import HistoryPanel from './HistoryPanel';
import { useEditorStore } from '../../../store/useEditorStore';
import { useSavedHistoryStore } from '../../../utils/savedHistory';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import type { SelectedImage } from '../../../types/editor';

vi.mock('./SnapshotsSection', () => ({ default: () => <div data-testid="rrdata-snapshots" /> }));
vi.mock('../editor/HistoryList', () => ({ default: () => <div data-testid="history-steps" /> }));
vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
}));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const path = '/photo.raw';
const initialEditor = useEditorStore.getState();
const initialSaved = useSavedHistoryStore.getState();
let root: Root;
let node: HTMLDivElement;

beforeEach(async () => {
  useEditorStore.setState(initialEditor, true);
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, path);
  useEditorStore.setState({ selectedImage: { path, isReady: true } as SelectedImage });
  useSavedHistoryStore.setState({
    path,
    snapshots: [
      {
        id: 'portable-1',
        name: 'Before contrast',
        createdAt: 1_700_000_000_000,
        adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2 },
      },
    ],
    compacted: 0,
    warning: null,
    writable: true,
    stepIds: [],
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<HistoryPanel />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  useEditorStore.setState(initialEditor, true);
  useSavedHistoryStore.setState(initialSaved, true);
});

it('shows and restores portable rrhistory snapshots beside rrdata snapshots in Modern', async () => {
  expect(node.querySelector('[data-testid="rrdata-snapshots"]')).not.toBeNull();
  const snapshot = [...node.querySelectorAll('button')].find((button) =>
    button.textContent?.includes('Before contrast'),
  );
  expect(snapshot).toBeDefined();

  await act(async () => snapshot!.click());

  expect(useEditorStore.getState().adjustments.exposure).toBe(2);
  expect(useEditorStore.getState().historyDetails.at(-1)?.label).toBe('Snapshot: Before contrast');
});

it('takes the name dialog away when another photo opens by itself', async () => {
  const add = [...node.querySelectorAll('button')].find((button) =>
    [button.textContent, button.getAttribute('aria-label'), button.dataset.tooltip].includes('history.addSnapshot'),
  );
  await act(async () => add!.click());
  const input = document.querySelector('input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'Before sky');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });

  const other = '/developed.tif';
  await act(async () => {
    useSavedHistoryStore.setState({ path: other, snapshots: [] });
    useEditorStore.setState({ selectedImage: { path: other, isReady: true } as SelectedImage });
  });
  // Enter while the dialog fades out.
  await act(async () => void input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  expect(useSavedHistoryStore.getState().snapshots).toEqual([]);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 400)));
  expect(document.querySelector('input')).toBeNull();
});
