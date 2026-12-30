import { describe, expect, it } from 'vitest';
import { paintSpots, spotSteps } from './spotsView';

const LONG_EDGE = 1600;

/** A sky that gets darker to one side, with a soft shadow `depth` darker than the sky around it. */
function sky(width: number, height: number, longEdge: number, spot: { x: number; y: number }, depth: number) {
  const rgba = new Uint8ClampedArray(width * height * 4);
  const sigma = longEdge * 0.0015;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const distance = ((x - spot.x) ** 2 + (y - spot.y) ** 2) / (2 * sigma * sigma);
      const level = 170 - (40 * x) / width - 255 * depth * Math.exp(-distance);
      rgba.set([level, level, level, 255], (y * width + x) * 4);
    }
  }
  return rgba;
}

function shown(steps: Uint16Array, threshold: number) {
  const pixels = new Uint32Array(steps.length);
  paintSpots(steps, threshold, pixels);
  return (index: number) => pixels[index] & 0xff;
}

describe('Visualize Spots', () => {
  const width = 400;
  const height = 300;
  const spot = { x: 200, y: 150 };
  const center = spot.y * width + spot.x;

  it('shows a faint shadow only at a high threshold, and never the slope of the sky', () => {
    const steps = spotSteps(sky(width, height, LONG_EDGE, spot, 0.03), width, height, LONG_EDGE);
    expect(shown(steps, 20)(center)).toBe(0);
    expect(shown(steps, 80)(center)).toBe(255);
    const pixels = new Uint32Array(steps.length);
    paintSpots(steps, 80, pixels);
    const far = [...pixels].filter(
      (value, i) => (value & 0xff) > 0 && Math.hypot((i % width) - spot.x, Math.floor(i / width) - spot.y) > 25,
    );
    expect(far).toHaveLength(0);
  });

  it('shows the same spot in the whole photo and in a zoomed-in part of it', () => {
    const whole = spotSteps(sky(width, height, LONG_EDGE, spot, 0.03), width, height, LONG_EDGE);
    const zoomed = spotSteps(
      sky(width, height, LONG_EDGE * 1.8, { x: 90, y: 110 }, 0.03),
      width,
      height,
      LONG_EDGE * 1.8,
    );
    const [a, b] = [whole[center], zoomed[110 * width + 90]];
    expect(Math.abs(a - b) / a).toBeLessThan(0.15);
  });
});
