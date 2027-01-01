// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { mockCommand } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import type { SelectedImage } from '../../types/editor';
import type { WarpGrid } from '../../utils/warpGrid';
import { useWarpGrid } from './useWarpGrid';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterEach(() => vi.restoreAllMocks());

const gridOf = (value: number) => {
  const buffer = new ArrayBuffer(4 + 2 * 2 * 2 * 8);
  new DataView(buffer).setUint32(0, 2, true);
  new Float32Array(buffer, 4).fill(value);
  return buffer;
};

describe('the warp grid', () => {
  it('is the one of a photo that is shown from the cache before the backend has it', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    let loaded: number | null = 1;
    mockCommand(Invokes.WarpGrid, () => {
      if (loaded === null) throw new Error('No original image loaded');
      return gridOf(loaded);
    });
    let grid: WarpGrid | null = null;
    function Harness({ image }: { image: Partial<SelectedImage> }) {
      grid = useWarpGrid(image as SelectedImage, '{}');
      return null;
    }
    const root = createRoot(document.createElement('div'));
    const show = (image: Partial<SelectedImage>) => act(async () => root.render(<Harness image={image} />));
    const value = () => grid?.warp[0];

    await show({ path: '/a.raw', isReady: true, loadGeneration: 1 });
    expect(value()).toBe(1);
    loaded = null;
    await show({ path: '/b.raw', isReady: true, loadGeneration: undefined });
    expect(value()).toBeUndefined();
    loaded = 2;
    await show({ path: '/b.raw', isReady: true, loadGeneration: 2 });
    expect(value()).toBe(2);
    await act(async () => root.unmount());
  });
});
