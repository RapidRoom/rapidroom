// @vitest-environment jsdom
import { act, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import type { SelectedImage } from '../../types/editor';
import { Theme, type AppSettings } from '../../types/settings';
import { Panel } from '../../types/ui';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { makeCompareStep } from '../../utils/rapidroom/compareStep';
import Editor from './Editor';

vi.mock('../../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('./editor/ImageCanvas', () => ({ default: () => null }));
vi.mock('./editor/EditorToolbar', () => ({ default: () => null }));
vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PATH = '/photos/A.ARW';
const stores = [useEditorStore, useUIStore, useSettingsStore] as const;
const initial = stores.map((store) => store.getState());
let root: Root;
let node: HTMLDivElement;

beforeEach(async () => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.History });
  useSettingsStore.setState({
    osPlatform: 'linux',
    appSettings: { theme: Theme.Dark, lastRootPath: null, useWgpuRenderer: false } as AppSettings,
  });
  useEditorStore.setState({
    selectedImage: {
      path: PATH,
      isReady: true,
      loadGeneration: 1,
      width: 1000,
      height: 800,
      isRaw: true,
      exif: {},
      thumbnailUrl: '',
    } as SelectedImage,
    compareView: 'sideBySide',
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () =>
    root.render(
      <Editor
        onBackToLibrary={() => {}}
        onContextMenu={() => {}}
        transformWrapperRef={createRef()}
        wgpuBackgroundRef={createRef()}
      />,
    ),
  );
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  stores.forEach((store, index) => (store.setState as (state: unknown, replace: true) => void)(initial[index], true));
  vi.unstubAllGlobals();
});

const choose = (label: string) => {
  const compareStep = makeCompareStep({ path: PATH, kind: 'history', label, adjustments: INITIAL_ADJUSTMENTS });
  useEditorStore.setState({ compareStep });
  return compareStep.id;
};
const picture = (step?: number) =>
  act(async () =>
    useEditorStore.setState({
      originalPreview: { path: PATH, sourcePath: PATH, url: 'blob:picture', ...(step ? { step } : {}) },
    }),
  );
const shown = () => node.querySelector('[data-compare-view]')!.getAttribute('data-compare-view');
const label = () => node.querySelector('[data-testid="compare-step-label"]');

it('shows only the picture of the step that is chosen now', async () => {
  let first = 0;
  let second = 0;
  await act(async () => void (first = choose('Exposure 1')));
  await picture();
  expect(shown()).toBe('off');
  await picture(first);
  expect(shown()).toBe('sideBySide');
  await act(async () => void (second = choose('Exposure 2')));
  expect(shown()).toBe('off');
  await picture(second);
  expect(shown()).toBe('sideBySide');
  await act(async () => useEditorStore.setState({ compareStep: null }));
  expect(shown()).toBe('off');
});

it('names the step on the canvas, but not while cropping', async () => {
  expect(label()).toBeNull();
  await act(async () => void choose('Exposure 1'));
  expect(label()).not.toBeNull();
  await act(async () => useUIStore.setState({ activePanel: Panel.Crop }));
  expect(label()).toBeNull();
});

it('draws the step in the same kind of box as the photo, so that both are rounded alike', async () => {
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(472);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(636);
  await act(async () =>
    useEditorStore.setState(({ selectedImage }) => ({
      selectedImage: { ...selectedImage!, width: 1500, height: 1000 },
    })),
  );
  let step = 0;
  await act(async () => void (step = choose('Exposure 1')));
  await picture(step);
  const image = node.querySelector('[href="blob:picture"]')!;
  expect(image.tagName).toBe('image');
  // In an <img> the two sides were up to half a pixel apart, and zoomed in that is ten pixels and more.
  expect(node.querySelector('[src="blob:picture"]')).toBeNull();
  const box = image.closest('svg')!.style;
  expect([box.position, box.left, box.width, box.overflow]).toEqual(['absolute', '0px', '472px', 'visible']);
  expect([parseFloat(box.top), parseFloat(box.height)]).toEqual([expect.closeTo(160.67, 1), expect.closeTo(314.67, 1)]);
  vi.restoreAllMocks();
});
