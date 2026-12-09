// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import LightroomSidebar from './LightroomSidebar';
import { useEditorStore } from '../../store/useEditorStore';
import type { SelectedImage } from '../../types/editor';
vi.mock('../rapidroom/presets/PresetsPanel', () => ({ default: () => <div data-testid="presets" /> }));
vi.mock('../rapidroom/history/HistoryPanel', () => ({ default: () => <div data-testid="history" /> }));
const translations = vi.hoisted(() => ({ t: (key: string) => key }));
vi.mock('react-i18next', () => ({ useTranslation: () => translations }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
let node: HTMLDivElement;
const editor = useEditorStore.getState();
const onZoom = vi.fn();
beforeEach(async () => {
  useEditorStore.setState({
    selectedImage: { path: '/photo.raw', isReady: true } as SelectedImage,
    previewOverride: null,
    showOriginal: false,
    isSliderDragging: false,
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () =>
    root.render(
      <LightroomSidebar onNavigateToCommunity={() => {}} onZoom={onZoom}>
        <div data-testid="folders" />
      </LightroomSidebar>,
    ),
  );
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  useEditorStore.setState(editor, true);
  onZoom.mockClear();
});
it('stacks Navigator, Presets, the existing Snapshots/History panel and folders in Lightroom order', () => {
  const titles = [...node.querySelectorAll('summary')].map((summary) => summary.textContent);
  expect(titles).toEqual([
    'lightroomWorkspace.navigator',
    'lightroomWorkspace.presets',
    'lightroomWorkspace.snapshotsHistory',
    'lightroomWorkspace.collections',
  ]);
  for (const id of ['presets', 'history', 'folders']) expect(node.querySelector(`[data-testid=${id}]`)).not.toBeNull();
});
it('zooms the Navigator through the shared editor zoom handler', async () => {
  const buttons = [...node.querySelectorAll('button')];
  await act(async () => buttons[0].click());
  await act(async () => buttons[1].click());
  await act(async () => buttons[2].click());
  expect(onZoom.mock.calls).toEqual([[0, true], [1], [2]]);
});
