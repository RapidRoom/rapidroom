// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import HistoryList from '../../components/panel/editor/HistoryList';
import { useEditorStore } from '../../store/useEditorStore';
import { invoke, mockCommand } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';

vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PATH = '/photos/A.ARW';
const initial = useEditorStore.getState();
const editor = () => useEditorStore.getState();
const previewed = () => editor().previewOverride?.exposure;
const wait = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
let root: Root;
let node: HTMLDivElement;

// Rows are listed newest first; the label of step n is "n".
const row = (step: number) => node.querySelector<HTMLButtonElement>(`[data-tooltip="${step}"]`)!;
const pointer = (type: 'mouseover' | 'mouseout', step: number) =>
  act(async () => void row(step).dispatchEvent(new MouseEvent(type, { bubbles: true, relatedTarget: document.body })));
const enter = (step: number) => pointer('mouseover', step);
const leave = (step: number) => pointer('mouseout', step);

beforeEach(async () => {
  vi.useFakeTimers();
  useEditorStore.setState(initial, true);
  editor().resetHistory(INITIAL_ADJUSTMENTS, PATH);
  useEditorStore.setState({ selectedImage: { path: PATH, isReady: true } as SelectedImage });
  for (const exposure of [1, 2, 3]) {
    const adjustments = { ...INITIAL_ADJUSTMENTS, exposure };
    editor().pushHistory(adjustments, String(exposure));
    useEditorStore.setState({ adjustments });
  }
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(createElement(HistoryList)));
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  vi.useRealTimers();
});

it('shows the step pointed at after a delay, and the photo again on leaving', async () => {
  const { adjustments, history, historyIndex } = editor();
  await enter(1);
  await wait(100);
  expect(previewed()).toBeUndefined();
  await wait(100);
  expect(previewed()).toBe(1);
  await leave(1);
  await wait(200);
  expect(editor().previewOverride).toBeNull();
  expect(editor().adjustments).toBe(adjustments);
  expect(editor().history).toBe(history);
  expect(editor().historyIndex).toBe(historyIndex);
  expect(invoke.mock.calls.filter(([command]) => String(command).startsWith('save_'))).toEqual([]);
});

it('previews only the last step of a fast pass over the list, and nothing for the current step', async () => {
  const seen: Array<number | undefined> = [];
  const stop = useEditorStore.subscribe((state, previous) => {
    if (state.previewOverride !== previous.previewOverride) seen.push(state.previewOverride?.exposure);
  });
  for (const step of [3, 2]) {
    await enter(step);
    await wait(20);
    await leave(step);
  }
  await enter(1);
  await wait(200);
  expect(seen).toEqual([1]);
  await leave(1);
  await enter(3);
  await wait(400);
  expect(editor().previewOverride).toBeNull();
  stop();
});

it('shows the step that has the keyboard focus', async () => {
  await act(async () => row(2).focus());
  await wait(200);
  expect(previewed()).toBe(2);
  await act(async () => row(2).blur());
  await wait(200);
  expect(editor().previewOverride).toBeNull();
});

it.each([
  ['a slider changes', () => useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 5 } })],
  ['a slider is grabbed', () => editor().setEditor({ isSliderDragging: true })],
  ['the last change is undone', () => editor().undo()],
  ['another photo is opened', () => editor().setEditor({ selectedImage: { path: '/b.ARW' } as SelectedImage })],
  ['the window loses focus', () => window.dispatchEvent(new Event('blur'))],
])('ends the preview, shown or waiting, when %s', async (_, change) => {
  for (const delay of [200, 50]) {
    await enter(1);
    await wait(delay);
    await act(async () => void change());
    await wait(400);
    expect(editor().previewOverride).toBeNull();
    await leave(1);
    await wait(200);
  }
});

it('jumps to a clicked step and leaves no preview behind', async () => {
  await enter(1);
  await wait(50);
  await act(async () => row(1).click());
  await wait(400);
  expect(editor().historyIndex).toBe(1);
  expect(editor().previewOverride).toBeNull();
});

it('shows a step of an earlier session once it has been read', async () => {
  mockCommand(Invokes.HistoryState, () => new Promise((resolve) => setTimeout(() => resolve({ exposure: -1 }), 300)));
  useEditorStore.setState(({ history, historySteps }) => ({
    history: history.map((entry, i) => (i === 1 ? null : entry)),
    historySteps: historySteps.map((step, i) => (i === 1 ? { ...step, id: 'saved' } : step)),
  }));
  await enter(1);
  await wait(200);
  expect(editor().previewOverride).toBeNull();
  await wait(400);
  expect(previewed()).toBe(-1);
});
