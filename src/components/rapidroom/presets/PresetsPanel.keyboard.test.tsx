// @vitest-environment jsdom
import { act } from 'react';
import { toast, ToastContainer } from 'react-toastify';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from 'vitest';
import { save as saveDialog } from '@tauri-apps/plugin-dialog';
import '../../../i18n';
import { debouncedSetHistory } from '../../../hooks/useEditorActions';
import { useKeyboardShortcuts } from '../../../hooks/useKeyboardShortcuts';
import { useEditorStore } from '../../../store/useEditorStore';
import { usePresetCatalog } from '../../../store/usePresetCatalog';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useUIStore } from '../../../store/useUIStore';
import { useVideoStore } from '../../../store/useVideoStore';
import { invoke, mockCommand } from '../../../test/tauriMock';
import type { SelectedImage } from '../../../types/editor';
import { Invokes } from '../../../types/invokes';
import { Theme, type AppSettings } from '../../../types/settings';
import { Panel } from '../../../types/ui';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { isAppActionAvailable } from '../../../utils/appActions';
import { PRESET_HOVER_INTENT_DELAY_MS, PRESET_HOVER_LEAVE_DELAY_MS } from '../../../utils/presetHoverPreview';
import { useRecentPresetsStore } from '../../../utils/rapidroom/recentPresets';
import { createAdjustmentItem, createProject, lookOf, settingsFor } from '../../../utils/video/model';
import PresetsPanel from './PresetsPanel';

vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  initReactI18next: { type: '3rdParty', init: () => {} },
}));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: vi.fn(), open: vi.fn() }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const callbacks = {
  sortedImageList: [],
  handleBackToLibrary: vi.fn(),
  handleDeleteSelected: vi.fn(),
  handleDeleteRejected: vi.fn(),
  handleGoHome: vi.fn(),
  handleImageSelect: vi.fn(),
  handlePasteFiles: vi.fn(),
  handleZoomChange: vi.fn(),
};

const warm = { id: 'warm', name: 'Warm', adjustments: { contrast: 15 }, favorite: true, presetType: 'tool' } as const;
const cool = { id: 'cool', name: 'Cool', adjustments: { contrast: -15 }, favorite: true, presetType: 'tool' } as const;
const restricted = { ...warm, id: 'sony', name: 'Sony', cameraModelRestriction: 'Sony' };
const catalog = [
  { preset: warm },
  { preset: restricted },
  { folder: { id: 'looks', name: 'Looks', children: [cool] } },
];

function Harness({ showPanel }: { showPanel: boolean }) {
  useKeyboardShortcuts(callbacks);
  return showPanel && <PresetsPanel onNavigateToCommunity={() => {}} />;
}

let container: HTMLDivElement;
let root: Root;
const previousEditor = useEditorStore.getState();
const previousCatalog = usePresetCatalog.getState();
const previousSettings = useSettingsStore.getState();
const previousUI = useUIStore.getState();
const image: SelectedImage = {
  path: '/preset-keyboard.jpg',
  isReady: true,
  isRaw: false,
  exif: {},
  width: 1200,
  height: 800,
  thumbnailUrl: '',
};

beforeEach(() => {
  useEditorStore.setState({ ...previousEditor, selectedImage: image });
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  usePresetCatalog.setState({ presets: catalog, loaded: true, loadError: null, isLoading: false });
  useSettingsStore.setState({
    ...previousSettings,
    osPlatform: 'linux',
    appSettings: { lastRootPath: null, theme: Theme.Dark } as AppSettings,
  });
  useUIStore.setState({ ...previousUI, activeView: 'editor', presetCreationRequested: false });
  mockCommand('save_presets', () => undefined);
  mockCommand('load_presets', () => catalog);
  mockCommand('load_applied_preset', () => null);
  mockCommand('save_applied_preset', () => undefined);
  mockCommand(Invokes.GetDefaultAdjustments, () => ({
    adjustments: INITIAL_ADJUSTMENTS,
    camera: null,
    source: 'factory',
  }));
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  debouncedSetHistory.cancel();
  useEditorStore.setState(previousEditor, true);
  usePresetCatalog.setState(previousCatalog, true);
  useSettingsStore.setState(previousSettings, true);
  useUIStore.setState(previousUI, true);
  useRecentPresetsStore.getState().clearRecentPresets();
  vi.restoreAllMocks();
});

async function press(target: EventTarget, code: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key: code, code, bubbles: true, cancelable: true, ...options });
  await act(async () => target.dispatchEvent(event));
  return event;
}

function row(name: string) {
  return [...container.querySelectorAll<HTMLElement>('[data-preset-list-row]')].find((node) =>
    node.textContent?.startsWith(name),
  )!;
}

it('a preset switches on the section that it sets on a video clip too', async () => {
  mockCommand(Invokes.VideoSetProject, () => 1);
  mockCommand(Invokes.VideoRenderFrame, () => null);
  mockCommand('video_prepare', () => null);
  const previousVideo = useVideoStore.getState();
  onTestFinished(() => useVideoStore.setState(previousVideo, true));
  const project = createProject('Clip', settingsFor(undefined));
  const item = createAdjustmentItem(0, 120000);
  item.look = 'look';
  project.looks.look = { ...INITIAL_ADJUSTMENTS, activeTools: { basic: false, grain: false } };
  project.videoTracks[0].items.push(item);
  useVideoStore.setState({
    project,
    session: { kind: 'project', path: '/videos/test.rrp', draft: false },
    editorItemId: item.id,
    selection: [item.id],
  });
  await act(async () => root.render(<Harness showPanel />));
  await press(row('Warm'), 'Enter');
  const look = lookOf(useVideoStore.getState().project!, useVideoStore.getState().project!.videoTracks[0].items[0]);
  expect(look).toMatchObject({ contrast: 15, activeTools: { basic: true, grain: false } });
});

it('walks visible rows, skips unavailable presets, previews, and applies once on Enter', async () => {
  await act(async () => root.render(<Harness showPanel />));
  const favorites = row('editor.presets.favorites');
  const warmRow = row('Warm');
  const coolRow = row('Cool');
  const historyLength = useEditorStore.getState().history.length;
  await act(async () => favorites.focus());

  await press(favorites, 'ArrowDown');
  expect(document.activeElement).toBe(warmRow);
  await press(warmRow, 'ArrowDown');
  expect(document.activeElement).toBe(coolRow);
  await act(async () => new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 20)));
  expect(useEditorStore.getState().previewOverride?.contrast).toBe(-15);
  expect(useEditorStore.getState().adjustments.contrast).toBe(INITIAL_ADJUSTMENTS.contrast);
  expect(useEditorStore.getState().history).toHaveLength(historyLength);

  await press(coolRow, 'ArrowUp');
  expect(document.activeElement).toBe(warmRow);
  await press(warmRow, 'Enter');
  await press(warmRow, 'Enter', { repeat: true });
  expect(useEditorStore.getState().adjustments.contrast).toBe(15);
  expect(useEditorStore.getState().previewOverride).toBeNull();
  expect(useEditorStore.getState().history).toHaveLength(historyLength + 1);
  expect(useRecentPresetsStore.getState().recentPresetIds).toEqual(['warm']);
});

it('can open folders from the list and skips their children when closed', async () => {
  await act(async () => root.render(<Harness showPanel />));
  const folder = row('Looks');
  await act(async () => folder.focus());
  await press(folder, 'ArrowDown');
  expect(document.activeElement?.textContent).toBe('Warm');
  await press(document.activeElement!, 'ArrowUp');
  expect(document.activeElement).toBe(folder);
  await press(folder, 'Enter');
  expect(folder.getAttribute('aria-expanded')).toBe('true');
  await press(folder, 'ArrowDown');
  const folderPreset = document.activeElement!;
  expect(folderPreset.textContent).toBe('Cool');
  await press(folderPreset, 'ArrowUp');
  await press(folder, 'Enter');
  await press(folder, 'ArrowDown');
  expect(document.activeElement?.textContent).toBe('Warm');
});

it('applies the catalog Favorite in its numbered slot with the panel closed and preserves missing slots', async () => {
  usePresetCatalog.setState({ presets: [], loaded: false, isLoading: true });
  await act(async () => root.render(<Harness showPanel={false} />));
  expect(isAppActionAvailable('apply_favorite_preset_1')).toBe(true);
  expect(isAppActionAvailable('apply_favorite_preset_2')).toBe(false);
  expect(isAppActionAvailable('apply_favorite_preset_3')).toBe(true);
  expect(isAppActionAvailable('apply_favorite_preset_9')).toBe(false);

  await press(window, 'Digit2', { key: '2', altKey: true });
  expect(useRecentPresetsStore.getState().recentPresetIds).toEqual([]);
  const applied = await press(window, 'Digit3', { key: '3', altKey: true });
  expect(applied.defaultPrevented).toBe(true);
  expect(useEditorStore.getState().adjustments.contrast).toBe(-15);
  expect(useRecentPresetsStore.getState().recentPresetIds).toEqual(['cool']);
});

it('reports an already-applied favorite Style once per press while a click removes it silently', async () => {
  const preset = {
    id: 'already-style',
    name: 'Already',
    presetType: 'style',
    favorite: true,
    adjustments: { contrast: 15 },
  } as const;
  usePresetCatalog.setState({ presets: [{ preset }], loaded: true, loadError: null, isLoading: false });
  const info = vi.spyOn(toast, 'info').mockReturnValue('already-applied');
  onTestFinished(() => info.mockRestore());
  await act(async () => root.render(<Harness showPanel />));

  await press(window, 'Digit1', { key: '1', altKey: true });
  expect(useEditorStore.getState().adjustments.contrast).toBe(15);
  expect(info).not.toHaveBeenCalled();
  const historyLength = useEditorStore.getState().history.length;
  await press(window, 'Digit1', { key: '1', altKey: true });
  expect(info).toHaveBeenCalledOnce();
  expect(info).toHaveBeenCalledWith('“Already” is already applied.', { toastId: 'preset-already-applied' });
  await press(window, 'Digit1', { key: '1', altKey: true });
  expect(info).toHaveBeenCalledTimes(2);
  expect(info).toHaveBeenLastCalledWith('“Already” is already applied.', { toastId: 'preset-already-applied' });
  expect(useEditorStore.getState().history).toHaveLength(historyLength);

  await act(async () => row('Already').click());
  expect(useEditorStore.getState().adjustments.contrast).toBe(0);
  expect(info).toHaveBeenCalledTimes(2);
});

it('names the Style of the last key while the message of an earlier one is still on screen', async () => {
  const style = (name: string, adjustments: object) => ({
    preset: { id: name, name, presetType: 'style', favorite: true, adjustments } as const,
  });
  usePresetCatalog.setState({
    presets: [style('First', { contrast: 15 }), style('Second', { exposure: 1 })],
    loaded: true,
    loadError: null,
    isLoading: false,
  });
  onTestFinished(() => act(async () => toast.dismiss()));
  await act(async () =>
    root.render(
      <>
        <Harness showPanel={false} />
        <ToastContainer autoClose={false} />
      </>,
    ),
  );
  const shown = () => [...document.querySelectorAll('.Toastify__toast')].map((message) => message.textContent);

  await press(window, 'Digit1', { key: '1', altKey: true });
  await press(window, 'Digit2', { key: '2', altKey: true });
  expect(shown()).toEqual([]);
  await press(window, 'Digit1', { key: '1', altKey: true });
  expect(shown()).toEqual(['“First” is already applied.']);
  await press(window, 'Digit2', { key: '2', altKey: true });
  await vi.waitFor(() => expect(shown()).toEqual(['“Second” is already applied.']));
});

it('toggles the Favorites header from the keyboard and skips a closed folder', async () => {
  await act(async () => root.render(<Harness showPanel />));
  const favorites = row('editor.presets.favorites');
  const warmRow = row('Warm');
  await act(async () => warmRow.focus());
  await press(warmRow, 'ArrowUp');
  expect(document.activeElement).toBe(favorites);
  expect(favorites.getAttribute('aria-expanded')).toBe('true');
  await press(favorites, 'Enter');
  expect(favorites.getAttribute('aria-expanded')).toBe('false');
  await press(favorites, 'ArrowDown');
  expect(document.activeElement?.textContent).toContain('Looks');
});

it('does not apply a favorite from a contenteditable, the library, or an empty slot', async () => {
  await act(async () => root.render(<Harness showPanel />));
  const editable = container.appendChild(document.createElement('div'));
  editable.contentEditable = 'true';
  // jsdom does not implement isContentEditable; browsers do, and the shortcut guard reads it.
  Object.defineProperty(editable, 'isContentEditable', { value: true });
  await act(async () => editable.focus());
  const typed = await press(editable, 'Digit1', { key: '¡', altKey: true });
  expect(typed.defaultPrevented).toBe(false);

  await act(async () => {
    useUIStore.setState({ activeView: 'library' });
  });
  await press(window, 'Digit3', { key: '3', altKey: true });

  await act(async () => {
    usePresetCatalog.setState({
      presets: [{ preset: { ...warm, favorite: false } }],
      loaded: true,
      loadError: null,
    });
    useUIStore.setState({ activeView: 'editor' });
  });
  await press(window, 'Digit1', { key: '1', altKey: true });
  await press(window, 'Digit9', { key: '9', altKey: true });

  expect(useEditorStore.getState().adjustments.contrast).toBe(INITIAL_ADJUSTMENTS.contrast);
  expect(useRecentPresetsStore.getState().recentPresetIds).toEqual([]);
});

it('does not apply a favorite while the new-preset dialog is open', async () => {
  await act(async () => root.render(<Harness showPanel />));
  await act(async () => container.querySelector<HTMLButtonElement>('[data-tooltip="editor.presets.newXmp"]')!.click());
  const dialog = container.querySelector<HTMLElement>('[role="dialog"]');
  expect(dialog).not.toBeNull();
  const inDialog = await press(dialog!, 'Digit1', { key: '1', altKey: true });
  expect(inDialog.defaultPrevented).toBe(false);
  expect(useEditorStore.getState().adjustments.contrast).toBe(INITIAL_ADJUSTMENTS.contrast);
  expect(useRecentPresetsStore.getState().recentPresetIds).toEqual([]);
});

it('reverts a keyboard preview on blur and photo change without writing history', async () => {
  await act(async () => root.render(<Harness showPanel />));
  const warmRow = row('Warm');
  await act(async () => warmRow.focus());
  await act(async () => new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 20)));
  expect(useEditorStore.getState().previewOverride?.contrast).toBe(15);
  const historyLength = useEditorStore.getState().history.length;

  await act(async () => warmRow.blur());
  await act(async () => new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_LEAVE_DELAY_MS + 20)));
  expect(useEditorStore.getState().previewOverride).toBeNull();

  await act(async () => warmRow.focus());
  await act(async () => new Promise((resolve) => setTimeout(resolve, PRESET_HOVER_INTENT_DELAY_MS + 20)));
  expect(useEditorStore.getState().previewOverride?.contrast).toBe(15);
  await act(async () => {
    useEditorStore.setState({ selectedImage: { ...image, path: '/other.jpg' } });
  });
  expect(useEditorStore.getState().previewOverride).toBeNull();
  expect(useEditorStore.getState().adjustments.contrast).toBe(INITIAL_ADJUSTMENTS.contrast);
  expect(useEditorStore.getState().history).toHaveLength(historyLength);
});

it('leaves typing and cursor movement alone in the preset search and other text fields', async () => {
  await act(async () => root.render(<Harness showPanel />));
  for (const input of [
    container.querySelector<HTMLInputElement>('input[aria-label="editor.presets.search"]')!,
    container.appendChild(document.createElement('textarea')),
  ]) {
    await act(async () => input.focus());
    for (const code of ['ArrowDown', 'Enter', 'Digit1']) {
      const event = await press(input, code, code === 'Digit1' ? { key: '1', altKey: true } : {});
      expect(event.defaultPrevented).toBe(false);
      expect(document.activeElement).toBe(input);
    }
  }
  expect(useEditorStore.getState().adjustments.contrast).toBe(INITIAL_ADJUSTMENTS.contrast);
  expect(useEditorStore.getState().previewOverride).toBeNull();
  expect(useRecentPresetsStore.getState().recentPresetIds).toEqual([]);
});

it.each(['button', 'shortcut'])('saves and exports the same sparse Style from the XMP %s', async (entry) => {
  vi.mocked(saveDialog).mockResolvedValue('/exported-look.xmp');
  mockCommand('export_lightroom_preset', () => []);
  useEditorStore.setState({
    adjustments: {
      ...INITIAL_ADJUSTMENTS,
      contrast: 31,
      crop: { x: 10, y: 10, width: 50, height: 50, unit: '%' },
    },
  });
  await act(async () => root.render(<Harness showPanel />));
  if (entry === 'shortcut') {
    await press(window, 'KeyP', { key: 'p', ctrlKey: true, altKey: true });
    expect(useUIStore.getState().activePanels.leftTop).toBe(Panel.Presets);
  } else {
    await act(async () =>
      container.querySelector<HTMLButtonElement>('[data-tooltip="editor.presets.newXmp"]')!.click(),
    );
  }
  const form = container.querySelector<HTMLFormElement>('[role="dialog"] form')!;
  expect(form.querySelector('h2')?.textContent).toBe('editor.presets.newXmp');
  const name = form.querySelector<HTMLInputElement>('input[aria-label]')!;
  expect(name.maxLength).toBe(128);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(name, 'Exported look');
    name.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => form.querySelector<HTMLButtonElement>('button[type="submit"]')!.click());

  const saved = usePresetCatalog.getState().presets.at(-1)?.preset;
  expect(saved).toMatchObject({
    name: 'Exported look',
    presetType: 'style',
    adjustments: { contrast: 31 },
    includeCropTransform: false,
  });
  expect(saved?.adjustments).toEqual({ contrast: 31, activeTools: { basic: true } });
  expect(invoke).toHaveBeenCalledWith('export_lightroom_preset', { preset: saved, filePath: '/exported-look.xmp' });
});
