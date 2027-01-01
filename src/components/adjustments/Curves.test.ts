// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';
import CurveGraph from './Curves';
import {
  INITIAL_ADJUSTMENTS,
  buildParametricCurvePoints,
  normalizeLoadedAdjustments,
  type Adjustments,
} from '../../utils/adjustments';
import { presetCurveY } from '../../utils/presetAmount';

vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../rapidroom/CurvePresetControl', () => ({ default: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const edited = [
  { x: 0, y: 12 },
  { x: 128, y: 140 },
  { x: 255, y: 255 },
];

function legacyPointEdit(): Adjustments {
  return normalizeLoadedAdjustments({
    ...INITIAL_ADJUSTMENTS,
    curveMode: 'point',
    curves: { ...INITIAL_ADJUSTMENTS.curves, luma: edited },
    // Older point-mode UI changed curves only and left this default stale.
    pointCurves: INITIAL_ADJUSTMENTS.curves,
    nestedLookCurves: [],
  }) as Adjustments;
}

const props = (adjustments: Adjustments, setAdjustments: (updater: (prev: Adjustments) => Adjustments) => void) => ({
  adjustments,
  histogram: null,
  setAdjustments,
  theme: 'dark',
});

describe('legacy point-mode curve state', () => {
  it('shows the edited points instead of the stale default pointCurves', async () => {
    const node = document.createElement('div');
    document.body.append(node);
    const root = createRoot(node);
    try {
      await act(async () => root.render(createElement(CurveGraph, props(legacyPointEdit(), vi.fn()))));
      expect(node.querySelector('circle[cx="0"][cy="243"]')).toBeTruthy();
      expect(node.querySelector('circle[cx="128"][cy="115"]')).toBeTruthy();
    } finally {
      await act(async () => root.unmount());
      node.remove();
    }
  });

  it('switches a native photo to parametric mode without applying the stored point curve', async () => {
    let actual = legacyPointEdit();
    const node = document.createElement('div');
    document.body.append(node);
    const root = createRoot(node);
    try {
      await act(async () => {
        root.render(
          createElement(
            CurveGraph,
            props(actual, (update) => {
              actual = update(actual);
            }),
          ),
        );
      });
      const toggle = node.querySelector<HTMLButtonElement>('[data-tooltip="adjustments.curves.parametricCurve"]');
      expect(toggle).toBeTruthy();
      await act(async () => toggle!.click());
      expect(actual.pointCurves?.luma).toEqual(edited);
      expect(actual.curves.luma).toEqual(buildParametricCurvePoints(actual.parametricCurve!.luma));
      expect(actual.curves.luma).not.toEqual(edited);
    } finally {
      await act(async () => root.unmount());
      node.remove();
    }
  });
});

describe('the drawn point curve', () => {
  it.each([
    [
      [50, 4],
      [128, 128],
    ],
    [
      [60, 45],
      [128, 128],
      [200, 128],
    ],
    [
      [80, 5],
      [110, 180],
    ],
  ])('follows the curve the photo gets (%j ...)', async (...inner) => {
    const luma = [[0, 0], ...inner, [255, 255]].map(([x, y]) => ({ x, y }));
    const adjustments = { ...legacyPointEdit(), curves: { ...INITIAL_ADJUSTMENTS.curves, luma } } as Adjustments;
    const node = document.createElement('div');
    document.body.append(node);
    const root = createRoot(node);
    try {
      await act(async () => root.render(createElement(CurveGraph, props(adjustments, vi.fn()))));
      const d = node.querySelector('path[stroke="var(--color-accent)"][stroke-width="2.5"]')!.getAttribute('d')!;
      const numbers = d.match(/-?[\d.]+/g)!.map(Number);
      expect(numbers).toHaveLength(2 + 6 * (luma.length - 1));
      for (let i = 0; i < luma.length - 1; i++) {
        const [x0, y0, x1, y1, x2, y2, x3, y3] = numbers.slice(6 * i, 6 * i + 8);
        for (const t of [0.25, 0.5, 0.75]) {
          const at = (a: number, b: number, c: number, e: number) =>
            (1 - t) ** 3 * a + 3 * (1 - t) ** 2 * t * b + 3 * (1 - t) * t ** 2 * c + t ** 3 * e;
          expect(Math.abs(255 - at(y0, y1, y2, y3) - presetCurveY(luma, at(x0, x1, x2, x3)))).toBeLessThan(0.1);
        }
      }
    } finally {
      await act(async () => root.unmount());
      node.remove();
    }
  });
});
