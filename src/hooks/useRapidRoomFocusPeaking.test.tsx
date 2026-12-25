// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import '../i18n';
import FocusPeakingChip from '../components/rapidroom/FocusPeakingChip';
import { mockCommand } from '../test/tauriMock';
import { useEditorStore } from '../store/useEditorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import type { SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { KEYBIND_DEFINITIONS, comboMapFor } from '../utils/keyboardUtils';
import {
  FOCUS_MAP_WARP_DEBOUNCE_MS,
  isFocusPeakingRendererEnabled,
  toggleFocusPeaking,
  useRapidRoomFocusPeaking,
} from './useRapidRoomFocusPeaking';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const makeImage = (path: string): SelectedImage => ({
  path,
  width: 6000,
  height: 4000,
  isRaw: true,
  exif: {},
  isReady: true,
  thumbnailUrl: '',
});

describe('focus peaking shortcut and focus-map scheduling', () => {
  const initialEditor = useEditorStore.getState();
  const initialSettings = useSettingsStore.getState();
  const initialUI = useUIStore.getState();
  let root: Root | undefined;
  let container: HTMLDivElement | undefined;
  let calls: Array<{ path: string; jsAdjustments: Record<string, unknown> }>;

  beforeEach(() => {
    vi.useFakeTimers();
    calls = [];
    mockCommand(Invokes.ComputeFocusMap, (args) => {
      calls.push(args as { path: string; jsAdjustments: Record<string, unknown> });
      return null;
    });
    useEditorStore.setState({ ...initialEditor, adjustments: INITIAL_ADJUSTMENTS }, true);
    useSettingsStore.setState(
      {
        ...initialSettings,
        appSettings: {
          ...initialSettings.appSettings,
          useWgpuRenderer: true,
          focusPeakingSensitivity: 0.65,
        } as typeof initialSettings.appSettings,
      },
      true,
    );
    useUIStore.setState({ ...initialUI, focusPeaking: false }, true);
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    if (root) {
      act(() => {
        root?.unmount();
      });
      root = undefined;
    }
    container?.remove();
    container = undefined;
    vi.useRealTimers();
    useEditorStore.setState(initialEditor, true);
    useSettingsStore.setState(initialSettings, true);
    useUIStore.setState(initialUI, true);
  });

  it('binds toggle_focus_peaking to Z without clashing with existing photo shortcuts', () => {
    const def = KEYBIND_DEFINITIONS.find((entry) => entry.action === 'toggle_focus_peaking');
    expect(def?.defaultCombo).toEqual(['KeyZ']);
    expect(def?.section).toBe('view');

    const map = comboMapFor('photo', undefined, 'linux');
    expect(map.get('KeyZ')).toBe('toggle_focus_peaking');
    expect(map.get('ctrl+KeyZ')).toBe('undo');
  });

  it('builds the focus map immediately on activation, ignores framing edits, and debounces warp edits', () => {
    const image = makeImage('/photos/portrait.nef');
    let latest: ReturnType<typeof useRapidRoomFocusPeaking> | undefined;

    function Harness({
      adjustments,
      isProgramCanvas,
    }: {
      adjustments: Record<string, unknown>;
      isProgramCanvas: boolean;
    }) {
      latest = useRapidRoomFocusPeaking(image, adjustments, isProgramCanvas);
      return null;
    }

    act(() => {
      root!.render(
        createElement(Harness, {
          adjustments: { ...INITIAL_ADJUSTMENTS } as unknown as Record<string, unknown>,
          isProgramCanvas: false,
        }),
      );
    });

    expect(latest).toEqual({ focusPeaking: false, focusPeakingSensitivity: 0.65 });
    expect(calls).toHaveLength(0);

    act(() => {
      useUIStore.setState({ focusPeaking: true });
    });
    expect(latest?.focusPeaking).toBe(true);

    act(() => {
      vi.advanceTimersByTime(0);
    });
    expect(calls).toHaveLength(1);
    expect(calls[0].path).toBe('/photos/portrait.nef');

    // Framing edits (crop, rotation, flip) are followed directly by the GPU display without rebuilding.
    act(() => {
      root!.render(
        createElement(Harness, {
          adjustments: {
            ...INITIAL_ADJUSTMENTS,
            rotation: 5,
            flipHorizontal: true,
            orientationSteps: 1,
          } as unknown as Record<string, unknown>,
          isProgramCanvas: false,
        }),
      );
    });
    act(() => {
      vi.advanceTimersByTime(FOCUS_MAP_WARP_DEBOUNCE_MS + 50);
    });
    expect(calls).toHaveLength(1);

    // Lens/perspective warp edits trigger a debounced rebuild.
    act(() => {
      root!.render(
        createElement(Harness, {
          adjustments: {
            ...INITIAL_ADJUSTMENTS,
            transformVertical: 12,
          } as unknown as Record<string, unknown>,
          isProgramCanvas: false,
        }),
      );
    });
    act(() => {
      vi.advanceTimersByTime(FOCUS_MAP_WARP_DEBOUNCE_MS - 1);
    });
    expect(calls).toHaveLength(1);
    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(calls).toHaveLength(2);

    // Program canvas (video mode) disables focus peaking and skips compute_focus_map.
    act(() => {
      root!.render(
        createElement(Harness, {
          adjustments: {
            ...INITIAL_ADJUSTMENTS,
            transformVertical: 20,
          } as unknown as Record<string, unknown>,
          isProgramCanvas: true,
        }),
      );
    });
    expect(latest?.focusPeaking).toBe(false);
    act(() => {
      vi.advanceTimersByTime(FOCUS_MAP_WARP_DEBOUNCE_MS + 50);
    });
    expect(calls).toHaveLength(2);
  });

  // The display hides a map that was built for other corrections, so a missing key switches peaking off.
  it.each([
    { lensMaker: 'Sigma', lensModel: '35mm F1.4 DG DN' },
    { lensCorrectionMode: 'auto' },
    { cameraLensCorrectionVersion: 1 },
    { transformAspect: 10 },
    { autoLateralCa: true },
    { lensVignetteAmount: 50 },
    { lensVignetteEnabled: false },
    { guidedPerspective: { enabled: true, lines: [] } },
  ])('rebuilds the focus map after %o', (change) => {
    useUIStore.setState({ focusPeaking: true });
    const image = makeImage('/photos/portrait.nef');
    function Harness({ adjustments }: { adjustments: Record<string, unknown> }) {
      useRapidRoomFocusPeaking(image, adjustments, false);
      return null;
    }
    const show = (adjustments: Record<string, unknown>) =>
      act(() => {
        root!.render(createElement(Harness, { adjustments }));
      });
    show({ ...INITIAL_ADJUSTMENTS, cameraLensCorrectionVersion: 2 });
    act(() => {
      vi.advanceTimersByTime(FOCUS_MAP_WARP_DEBOUNCE_MS);
    });
    expect(calls).toHaveLength(1);
    show({ ...INITIAL_ADJUSTMENTS, cameraLensCorrectionVersion: 2, ...change });
    act(() => {
      vi.advanceTimersByTime(FOCUS_MAP_WARP_DEBOUNCE_MS);
    });
    expect(calls).toHaveLength(2);
  });

  it('skips compute_focus_map when the WGPU renderer is explicitly disabled', () => {
    useSettingsStore.setState({
      appSettings: {
        ...useSettingsStore.getState().appSettings,
        useWgpuRenderer: false,
      } as typeof initialSettings.appSettings,
    });
    useUIStore.setState({ focusPeaking: true });
    const image = makeImage('/photos/portrait.nef');

    function Harness() {
      useRapidRoomFocusPeaking(image, INITIAL_ADJUSTMENTS as unknown as Record<string, unknown>, false);
      return null;
    }

    act(() => {
      root!.render(createElement(Harness));
    });
    act(() => {
      vi.advanceTimersByTime(FOCUS_MAP_WARP_DEBOUNCE_MS + 50);
    });
    expect(calls).toHaveLength(0);
  });

  it('defaults WGPU renderer off on Linux and Android, and on for macOS/Windows', () => {
    expect(isFocusPeakingRendererEnabled(undefined, 'linux')).toBe(false);
    expect(isFocusPeakingRendererEnabled(true, 'linux')).toBe(true);
    expect(isFocusPeakingRendererEnabled(undefined, 'darwin')).toBe(true);
    expect(isFocusPeakingRendererEnabled(false, 'darwin')).toBe(false);
    expect(isFocusPeakingRendererEnabled(undefined, 'windows')).toBe(true);
    expect(isFocusPeakingRendererEnabled(true, 'android')).toBe(false);
  });

  it('shows a toast instead of silently toggling when WGPU direct rendering is off', () => {
    const infoSpy = vi.spyOn(toast, 'info').mockImplementation(() => 0 as never);
    useSettingsStore.setState({
      osPlatform: 'linux',
      appSettings: {
        ...useSettingsStore.getState().appSettings,
        useWgpuRenderer: undefined,
      } as typeof initialSettings.appSettings,
    });

    expect(toggleFocusPeaking()).toBe(false);
    expect(useUIStore.getState().focusPeaking).toBe(false);
    expect(infoSpy).toHaveBeenCalledWith(expect.stringContaining('WGPU Direct Rendering'));

    infoSpy.mockClear();
    useSettingsStore.setState({
      osPlatform: 'linux',
      appSettings: {
        ...useSettingsStore.getState().appSettings,
        useWgpuRenderer: true,
      } as typeof initialSettings.appSettings,
    });

    expect(toggleFocusPeaking()).toBe(true);
    expect(useUIStore.getState().focusPeaking).toBe(true);
    expect(infoSpy).not.toHaveBeenCalled();

    expect(toggleFocusPeaking()).toBe(false);
    expect(useUIStore.getState().focusPeaking).toBe(false);
    infoSpy.mockRestore();
  });

  it('renders FocusPeakingChip only while active', () => {
    act(() => {
      root!.render(createElement(FocusPeakingChip, { active: false }));
    });
    expect(container!.textContent).toBe('');

    act(() => {
      root!.render(createElement(FocusPeakingChip, { active: true }));
    });
    expect(container!.textContent).toContain('Focus peaking');
  });
});
