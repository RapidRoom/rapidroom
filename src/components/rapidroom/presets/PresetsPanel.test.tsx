// @vitest-environment jsdom
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, it, expect, vi } from 'vitest';
import type { Preset } from '../../../types/editor';
import { invoke, mockCommand } from '../../../test/tauriMock';
import { Invokes } from '../../../types/invokes';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { PRESET_HOVER_INTENT_DELAY_MS, clearPresetHoverPreview } from '../../../utils/presetHoverPreview';
import { useRecentPresetsStore } from '../../../utils/rapidroom/recentPresets';
import { debouncedSetHistory } from '../../../hooks/useEditorActions';
import PresetsPanel from './PresetsPanel';
const fixtures = vi.hoisted(() => ({
  presets: [{ preset: { id: 'warm', name: 'Warm', adjustments: { exposure: 2 } } as Preset }],
  isLoading: false,
}));
vi.mock('../../../hooks/usePresets', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../../hooks/usePresets')>()),
  usePresets: () => fixtures,
}));
vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (k: string) => k }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root | undefined;
let container: HTMLDivElement | undefined;
afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
  fixtures.presets[0].preset.cameraModelRestriction = undefined;
  clearPresetHoverPreview();
  useRecentPresetsStore.getState().clearRecentPresets();
  debouncedSetHistory.cancel();
  vi.useRealTimers();
});
it('search removal clears an owned hover preview', async () => {
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: { path: '/review.raw', isReady: true, exif: {} } as NonNullable<
      ReturnType<typeof useEditorStore.getState>['selectedImage']
    >,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
  const row = [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === 'Warm')!;
  expect(row).toBeTruthy();
  await act(async () => row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 25));
  });
  expect(useEditorStore.getState().previewOverride?.exposure).toBe(2);
  const input = container.querySelector('input[aria-label="editor.presets.search"]') as HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, 'no matches');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 400));
  });
  expect(container!.textContent).not.toContain('Warm');
  expect(useEditorStore.getState().previewOverride).toBeNull();
});

it('compatibility filtering clears only the preview owned by this panel', async () => {
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: { path: '/review.raw', isReady: true, exif: {} } as NonNullable<
      ReturnType<typeof useEditorStore.getState>['selectedImage']
    >,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
  const row = [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === 'Warm')!;
  await act(async () => row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 25));
  });
  expect(useEditorStore.getState().previewOverride?.exposure).toBe(2);
  fixtures.presets[0].preset.cameraModelRestriction = 'Sony';
  await act(async () => (container!.querySelector('label input[type=checkbox]') as HTMLInputElement).click());
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 400));
  });
  expect((container!.querySelector('label input[type=checkbox]') as HTMLInputElement).checked).toBe(true);
  expect(container.textContent).not.toContain('Warm');
  expect(useEditorStore.getState().previewOverride).toBeNull();
  const foreign = { ...INITIAL_ADJUSTMENTS, exposure: 3 };
  useEditorStore.setState({ previewOverride: foreign });
  await act(async () => (container!.querySelector('label input[type=checkbox]') as HTMLInputElement).click());
  expect(useEditorStore.getState().previewOverride).toBe(foreign);
});

it('renders no row thumbnails across photo switches and still previews a hovered preset', async () => {
  const oldPresets = fixtures.presets;
  const oldEditor = useEditorStore.getState();
  const oldUI = useUIStore.getState();
  fixtures.presets = Array.from({ length: 12 }, (_, i) => ({
    preset: { id: `style-${i}`, name: `Style ${i}`, adjustments: { exposure: i + 1 } } as Preset,
  }));

  const select = (path: string) =>
    useEditorStore.setState({
      selectedImage: { path, isReady: true, exif: {} } as NonNullable<typeof oldEditor.selectedImage>,
      previewOverride: null,
    });
  mockCommand(Invokes.GeneratePresetPreview, () => new Uint8Array([1, 2, 3]));
  vi.stubGlobal(
    'URL',
    class extends URL {
      static createObjectURL = vi.fn(() => 'blob:preset-test');
      static revokeObjectURL = vi.fn();
    },
  );

  try {
    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
    select('/first.raw');
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
    await act(async () => select('/second.raw'));

    const row = [...container.querySelectorAll('[role=button]')].find((element) => element.textContent === 'Style 0')!;
    expect(row).toBeTruthy();
    await act(async () => row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 25));
    });
    expect(useEditorStore.getState().previewOverride?.exposure).toBe(1);
    expect(invoke.mock.calls.filter(([command]) => command === Invokes.GeneratePresetPreview)).toHaveLength(0);
  } finally {
    await act(async () => root?.unmount());
    root = undefined;
    fixtures.presets = oldPresets;
    useEditorStore.setState(oldEditor);
    useUIStore.setState(oldUI);
    vi.unstubAllGlobals();
  }
});

it('delays hover preview by 150 ms and cancels if the pointer leaves before the delay', async () => {
  vi.useFakeTimers();
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: { path: '/delay.raw', isReady: true, exif: {} } as NonNullable<
      ReturnType<typeof useEditorStore.getState>['selectedImage']
    >,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
  const row = [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === 'Warm')!;

  await act(async () => row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS - 1));
  expect(useEditorStore.getState().previewOverride).toBeNull();

  // Leaving before the delay cancels the preview completely.
  await act(async () => row.dispatchEvent(new MouseEvent('mouseout', { bubbles: true })));
  await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 2));
  expect(useEditorStore.getState().previewOverride).toBeNull();

  // Resting for the full delay starts the preview without touching history.
  const historyBefore = useEditorStore.getState().history;
  await act(async () => row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS));
  expect(useEditorStore.getState().previewOverride?.exposure).toBe(2);
  expect(useEditorStore.getState().history).toBe(historyBefore);
});

it('ignores WebKit fake mouse moves at unchanged coordinates', async () => {
  vi.useFakeTimers();
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: { path: '/layout-hover.raw', isReady: true, exif: {} } as NonNullable<
      ReturnType<typeof useEditorStore.getState>['selectedImage']
    >,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
  const row = [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === 'Warm')!;
  const list = container.querySelector('.grow.overflow-y-auto')!;
  const move = (target: Element, clientX: number) =>
    act(async () => target.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX, clientY: 40 })));

  await move(list, 100);
  await act(async () => row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true, clientX: 100, clientY: 40 })));
  await move(row, 100);
  await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 2));
  expect(useEditorStore.getState().previewOverride).toBeNull();

  await move(row, 101);
  await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS));
  expect(useEditorStore.getState().previewOverride?.exposure).toBe(2);
});

it('starts one preview 150 ms after the first of three moves inside a row', async () => {
  vi.useFakeTimers();
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: { path: '/row-moves.raw', isReady: true, exif: {} } as NonNullable<
      ReturnType<typeof useEditorStore.getState>['selectedImage']
    >,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
  const row = [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === 'Warm')!;
  const list = container.querySelector('.grow.overflow-y-auto')!;
  const move = (clientX: number) =>
    act(async () => row.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX, clientY: 40 })));

  await act(async () => list.dispatchEvent(new MouseEvent('mousemove', { bubbles: true, clientX: 10, clientY: 40 })));
  await move(11);
  await act(async () => vi.advanceTimersByTime(50));
  await move(12);
  await act(async () => vi.advanceTimersByTime(50));
  await move(13);
  await act(async () => vi.advanceTimersByTime(49));
  expect(useEditorStore.getState().previewOverride).toBeNull();
  await act(async () => vi.advanceTimersByTime(1));
  expect(useEditorStore.getState().previewOverride?.exposure).toBe(2);

  const preview = useEditorStore.getState().previewOverride;
  await move(14);
  await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS));
  expect(useEditorStore.getState().previewOverride).toBe(preview);
});

it('shows Recently used folder after apply, applies from it identically, and drops deleted presets', async () => {
  const oldPresets = fixtures.presets;
  fixtures.presets = [
    { preset: { id: 'warm', name: 'Warm', presetType: 'style', adjustments: { exposure: 2 } } as Preset },
    { preset: { id: 'cool', name: 'Cool', presetType: 'style', adjustments: { contrast: 30 } } as Preset },
  ];
  try {
    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    useEditorStore.setState({
      selectedImage: { path: '/recent-a.raw', isReady: true, exif: {} } as NonNullable<
        ReturnType<typeof useEditorStore.getState>['selectedImage']
      >,
      previewOverride: null,
      isSliderDragging: false,
      showOriginal: false,
    });
    useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));

    // Hidden when empty.
    expect(container.querySelector('[data-virtual-folder="recent"]')).toBeNull();

    const clickCatalog = async (name: string) => {
      const target = [...container!.querySelectorAll('[role=button]')].find((e) => e.textContent?.startsWith(name))!;
      await act(async () => target.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    };
    await clickCatalog('Warm');
    await clickCatalog('Cool');

    const recentSection = container.querySelector('[data-virtual-folder="recent"]')!;
    expect(recentSection).not.toBeNull();
    const recentRows = [...recentSection.querySelectorAll('[role=button]')];
    expect(recentRows.map((el) => el.textContent)).toEqual(['Cool2', 'Warm1']);

    // Switch to another photo and apply Warm directly from the Recently used folder.
    await act(async () => {
      useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
      useEditorStore.setState({
        selectedImage: { path: '/recent-b.raw', isReady: true, exif: {} } as NonNullable<
          ReturnType<typeof useEditorStore.getState>['selectedImage']
        >,
        previewOverride: null,
      });
    });
    const recentWarm = [...container.querySelectorAll('[data-virtual-folder="recent"] [role=button]')].find((el) =>
      el.textContent?.startsWith('Warm'),
    )!;
    await act(async () => recentWarm.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    expect(useEditorStore.getState().adjustments.exposure).toBe(2);
    expect(
      [...container.querySelectorAll('[data-virtual-folder="recent"] [role=button]')].map((el) => el.textContent),
    ).toEqual(['Warm1', 'Cool']);

    // Removing Cool from the catalog drops it gracefully from Recently used.
    fixtures.presets = [fixtures.presets[0]];
    await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
    expect(
      [...container.querySelectorAll('[data-virtual-folder="recent"] [role=button]')].map((el) => el.textContent),
    ).toEqual(['Warm1']);
  } finally {
    fixtures.presets = oldPresets;
  }
});

it('moving between rows never flashes the original between the two previews', async () => {
  const oldPresets = fixtures.presets;
  fixtures.presets = [
    { preset: { id: 'warm', name: 'Warm', presetType: 'style', adjustments: { exposure: 2 } } as Preset },
    { preset: { id: 'cool', name: 'Cool', presetType: 'style', adjustments: { contrast: 30 } } as Preset },
  ];
  const seen: Array<number | null> = [];
  const unsubscribe = useEditorStore.subscribe((state, previous) => {
    if (state.previewOverride !== previous.previewOverride) {
      seen.push(state.previewOverride ? state.previewOverride.exposure || state.previewOverride.contrast : null);
    }
  });
  try {
    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    useEditorStore.setState({
      selectedImage: { path: '/switch.raw', isReady: true, exif: {} } as NonNullable<
        ReturnType<typeof useEditorStore.getState>['selectedImage']
      >,
      previewOverride: null,
      isSliderDragging: false,
      showOriginal: false,
    });
    useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
    vi.useFakeTimers();
    const row = (name: string) =>
      [...container!.querySelectorAll('[role=button]')].find((e) => e.textContent === name)!;
    const [warm, cool] = [row('Warm'), row('Cool')];
    const fire = (el: Element, type: string, relatedTarget: Element | null) =>
      act(async () => el.dispatchEvent(new MouseEvent(type, { bubbles: true, relatedTarget })));

    await fire(warm, 'mouseover', null);
    await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS));
    await fire(warm, 'mouseout', cool);
    await fire(cool, 'mouseover', warm);
    await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 3));
    expect(seen).toEqual([2, 30]);

    await fire(cool, 'mouseout', null);
    await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 3));
    expect(seen).toEqual([2, 30, null]);
  } finally {
    unsubscribe();
    fixtures.presets = oldPresets;
  }
});

it('removing an applied style leaves Recently used alone and scrolling cancels a pending hover preview', async () => {
  const oldPresets = fixtures.presets;
  fixtures.presets = [
    { preset: { id: 'warm', name: 'Warm', presetType: 'style', adjustments: { exposure: 2 } } as Preset },
    { preset: { id: 'cool', name: 'Cool', presetType: 'style', adjustments: { contrast: 30 } } as Preset },
  ];
  try {
    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    useEditorStore.setState({
      selectedImage: { path: '/remove.raw', isReady: true, exif: {} } as NonNullable<
        ReturnType<typeof useEditorStore.getState>['selectedImage']
      >,
      previewOverride: null,
      isSliderDragging: false,
      showOriginal: false,
    });
    useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
    const click = async (el: Element) => act(async () => el.dispatchEvent(new MouseEvent('click', { bubbles: true })));
    const catalogRow = (name: string) =>
      [...container!.querySelectorAll('[role=button]')].find((e) => e.textContent?.startsWith(name))!;

    await click(catalogRow('Warm'));
    await click(catalogRow('Cool'));
    expect(useRecentPresetsStore.getState().recentPresetIds).toEqual(['cool', 'warm']);
    // A second click on an applied style removes it; that is not a use.
    await click(catalogRow('Warm'));
    expect(useRecentPresetsStore.getState().recentPresetIds).toEqual(['cool', 'warm']);

    vi.useFakeTimers();
    await act(async () => catalogRow('Warm').dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
    await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS - 50));
    const list = container.querySelector('.grow.overflow-y-auto')!;
    await act(async () => list.dispatchEvent(new Event('scroll')));
    await act(async () => vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 2));
    expect(useEditorStore.getState().previewOverride).toBeNull();
  } finally {
    fixtures.presets = oldPresets;
  }
});
