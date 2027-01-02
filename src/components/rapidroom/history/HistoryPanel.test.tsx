// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import HistoryPanel from './HistoryPanel';
import { useEditorStore } from '../../../store/useEditorStore';
import { useSavedHistoryStore } from '../../../utils/savedHistory';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import type { SelectedImage } from '../../../types/editor';

vi.mock('../../panel/right/SnapshotsSection', () => ({ default: () => null }));
vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
}));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditor = useEditorStore.getState();
const initialSaved = useSavedHistoryStore.getState();
const snapshot = { id: 'one', name: 'Before', createdAt: 1_700_000_000_000, adjustments: INITIAL_ADJUSTMENTS };
let root: Root;
let node: HTMLDivElement;

const open = (path: string) => {
  useSavedHistoryStore.setState({ path, snapshots: [snapshot], compacted: 0, warning: null, writable: true });
  useEditorStore.setState({ selectedImage: { path, isReady: true } as SelectedImage });
};
const press = async (text: string) => {
  const button = [...node.querySelectorAll('button')].find((candidate) => candidate.textContent === text);
  await act(async () => button!.click());
};

beforeEach(async () => {
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, '/photo.raw');
  open('/photo.raw');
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

it('takes the name dialog away when another photo opens by itself', async () => {
  await press('history.addSnapshot');
  const input = document.querySelector('input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'Before sky');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => open('/developed.tif'));
  // Enter while the dialog fades out.
  await act(async () => void input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  expect(useSavedHistoryStore.getState().snapshots).toEqual([snapshot]);
  await act(async () => new Promise((resolve) => setTimeout(resolve, 400)));
  expect(document.querySelector('input')).toBeNull();
});

it('takes the question about a snapshot away when another photo opens by itself', async () => {
  await press('history.delete');
  expect(document.querySelector('[role="alertdialog"]')).not.toBeNull();
  await act(async () => open('/developed.tif'));
  expect(document.querySelector('[role="alertdialog"]')).toBeNull();
});
