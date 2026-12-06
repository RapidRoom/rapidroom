// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '../../i18n';
import { mockCommand } from '../../test/tauriMock';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import {
  KEYBIND_DEFINITIONS,
  comboMapFor,
  getDefaultCombo,
  setLightroomKeymapEnabled,
} from '../../utils/keyboardUtils';
import { clearAfAreaCache, toggleAfPoints, useAfAreas } from '../../hooks/useAfPoints';
import type { AfArea, AfFrameRect, ViewTransform } from '../../utils/afPoints';
import { presentationAction } from '../../utils/libraryPresentation';
import { EditorAfOverlay } from './AfPointsOverlay';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const rect = (state: AfFrameRect['state'], centerX: number, centerY: number): AfFrameRect => ({
  centerX,
  centerY,
  width: 0.1,
  height: 0.2,
  rotation: 0,
  state,
});

describe('AF points toggle and overlay', () => {
  const initialUI = useUIStore.getState();
  let root: Root;
  let container: HTMLDivElement;

  beforeEach(() => {
    clearAfAreaCache();
    useUIStore.setState({ ...initialUI, afPoints: false }, true);
    container = document.createElement('div');
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    useUIStore.setState(initialUI, true);
  });

  it('is off by default and bound to H without clashing with a photo shortcut', () => {
    expect(useUIStore.getState().afPoints).toBe(false);
    const def = KEYBIND_DEFINITIONS.find((entry) => entry.action === 'toggle_af_points');
    expect(def?.defaultCombo).toEqual(['KeyH']);
    expect(def?.section).toBe('view');
    const map = comboMapFor('photo', undefined, 'linux');
    expect(map.get('KeyH')).toBe('toggle_af_points');
    expect(map.get('KeyZ')).toBe('toggle_focus_peaking');
    expect(
      KEYBIND_DEFINITIONS.filter(
        (entry) => entry.defaultCombo.join('+') === 'KeyH' && entry.action !== 'toggle_af_points',
      ),
    ).toHaveLength(0);
  });

  it('keeps H unique in every keymap, platform and context, and out of the slideshow', () => {
    try {
      for (const lightroom of [false, true]) {
        setLightroomKeymapEnabled(lightroom);
        for (const platform of ['linux', 'macos']) {
          const claimed = KEYBIND_DEFINITIONS.filter((entry) => getDefaultCombo(entry, platform).join('+') === 'KeyH');
          expect(claimed.map((entry) => entry.action)).toEqual(['toggle_af_points']);
          for (const context of ['photo', 'video', 'media'] as const) {
            const owner = comboMapFor(context, undefined, platform).get('KeyH');
            expect([undefined, 'toggle_af_points']).toContain(owner);
          }
        }
      }
    } finally {
      setLightroomKeymapEnabled(false);
    }
    const slideshow = presentationAction(
      new KeyboardEvent('keydown', { code: 'KeyH', key: 'h' }),
      comboMapFor('photo', undefined, 'linux'),
      undefined,
      'linux',
    );
    expect(slideshow).toBeUndefined();
  });

  it('toggles the store flag', () => {
    expect(toggleAfPoints()).toBe(true);
    expect(useUIStore.getState().afPoints).toBe(true);
    expect(toggleAfPoints()).toBe(false);
  });

  it('draws selected and in-focus boxes differently and follows zoom and pan', () => {
    let listener: ((view: ViewTransform) => void) | undefined;
    const subscribe = (next: (view: ViewTransform) => void) => {
      listener = next;
      next({ positionX: 0, positionY: 0, scale: 1 });
      return () => {
        listener = undefined;
      };
    };
    act(() => {
      root.render(
        createElement(EditorAfOverlay, {
          rects: [rect('selected', 0.5, 0.5), rect('inFocus', 0.25, 0.75)],
          renderFrame: { offsetX: 10, offsetY: 20, width: 400, height: 300 },
          subscribeViewTransform: subscribe,
          hidden: false,
        }),
      );
    });
    const boxes = [...container.querySelectorAll<HTMLElement>('[data-af-state]')];
    expect(boxes.map((box) => box.dataset.afState)).toEqual(['selected', 'inFocus']);
    expect(boxes[0].style.border).toContain('dashed');
    expect(boxes[1].style.border).not.toContain('dashed');
    // Percent of the frame: left = (0.25 - 0.05) of it.
    expect(boxes[1].style.left).toBe('20%');
    expect(boxes[1].style.top).toBe('65%');

    const frame = boxes[0].parentElement as HTMLElement;
    expect([frame.style.left, frame.style.top, frame.style.width, frame.style.height]).toEqual([
      '10px',
      '20px',
      '400px',
      '300px',
    ]);
    act(() => listener?.({ positionX: -100, positionY: 50, scale: 2 }));
    expect([frame.style.left, frame.style.top, frame.style.width, frame.style.height]).toEqual([
      '-80px',
      '90px',
      '800px',
      '600px',
    ]);
  });

  it('draws nothing when hidden or when there are no areas', () => {
    const subscribe = vi.fn(() => () => {});
    for (const props of [
      { rects: [rect('inFocus', 0.5, 0.5)], hidden: true },
      { rects: [], hidden: false },
    ]) {
      act(() => {
        root.render(
          createElement(EditorAfOverlay, {
            ...props,
            renderFrame: { offsetX: 0, offsetY: 0, width: 400, height: 300 },
            subscribeViewTransform: subscribe,
          }),
        );
      });
      expect(container.querySelector('[data-testid="af-points-overlay"]')).toBeNull();
    }
  });

  it('reads the AF areas only while the overlay is on, once per photo', async () => {
    const areas: AfArea[] = [{ x: 0.1, y: 0.2, width: 0.3, height: 0.4, state: 'inFocus' }];
    const calls: string[] = [];
    mockCommand(Invokes.GetAfAreas, (args) => {
      calls.push((args as { path: string }).path);
      return areas;
    });
    const seen: Array<AfArea[] | null> = [];
    function Harness({ enabled }: { enabled: boolean }) {
      seen.push(useAfAreas('/photos/a.arw', enabled));
      return null;
    }
    await act(async () => {
      root.render(createElement(Harness, { enabled: false }));
    });
    expect(calls).toEqual([]);
    await act(async () => {
      root.render(createElement(Harness, { enabled: true }));
    });
    expect(calls).toEqual(['/photos/a.arw']);
    expect(seen.at(-1)).toEqual(areas);
    await act(async () => {
      root.render(createElement(Harness, { enabled: false }));
    });
    expect(seen.at(-1)).toBeNull();
    await act(async () => {
      root.render(createElement(Harness, { enabled: true }));
    });
    expect(calls).toHaveLength(1);
  });
});
