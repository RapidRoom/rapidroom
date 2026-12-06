// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { useWarpMatrices } from './useWarpMatrices';
import type { SelectedImage } from '../types/editor';
import type { Adjustments } from '../utils/adjustments';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const line = { start: { x: 0, y: 0 }, end: { x: 1, y: 1 } };
const adjustmentsWith = (n: number) =>
  ({
    guidedPerspective: { enabled: true, lines: Array.from({ length: n }, () => ({ ...line })) },
  }) as unknown as Adjustments;
const photo = (width: number) => ({ width, height: 1000 }) as SelectedImage;
const translate = (x: number) => ({ valid: true, forwardH: [1, 0, x, 0, 1, 0, 0, 0, 1] });

afterEach(() => vi.mocked(invoke).mockReset());

it('ignores a slower older result that resolves after a newer one', async () => {
  const pending: Array<(value: unknown) => void> = [];
  vi.mocked(invoke).mockImplementation(() => new Promise((resolve) => pending.push(resolve)));
  let latest!: ReturnType<typeof useWarpMatrices>;
  function Harness({ lines }: { lines: number }) {
    latest = useWarpMatrices(photo(2000), adjustmentsWith(lines));
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(<Harness lines={2} />));
  await act(async () => root.render(<Harness lines={3} />));
  expect(pending).toHaveLength(2);

  await act(async () => pending[1](translate(7)));
  await act(async () => pending[0](translate(99)));

  expect(latest.forwardH[2]).toBeCloseTo(7);
  await act(async () => root.unmount());
});
