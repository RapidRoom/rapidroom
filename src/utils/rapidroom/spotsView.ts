// "Visualize Spots": a black and white view of small brightness steps, so that sensor dust shows
// up in a sky. View only. The shader in display.wgsl does the same for the GPU display.

/** Side of the picture the view works at. A dust shadow is still several pixels wide there. */
export const SPOTS_LONG_EDGE = 2048;
export const DEFAULT_SPOTS_THRESHOLD = 50;

const SMALL = 0.0005;
const WIDE = 0.006;
const STEPS = 4096;
const FINEST = 1 / 16384;

/** Smallest step from `spotSteps` that turns white. Higher settings show fainter spots. */
export const spotsLimit = (threshold: number) => 0.002 * 40 ** (1 - Math.min(Math.max(threshold, 0), 100) / 100);

export const spotShade = (step: number, limit: number) => {
  const t = Math.min(Math.max((step / limit - 0.75) / 0.5, 0), 1);
  return t * t * (3 - 2 * t);
};

function boxRows(from: Float32Array, to: Float32Array, width: number, height: number, radius: number) {
  for (let y = 0; y < height; y++) {
    const row = y * width;
    let sum = 0;
    let count = 0;
    for (let x = 0; x < Math.min(radius, width); x++, count++) sum += from[row + x];
    for (let x = 0; x < width; x++) {
      if (x + radius < width) {
        sum += from[row + x + radius];
        count++;
      }
      if (x > radius) {
        sum -= from[row + x - radius - 1];
        count--;
      }
      to[row + x] = sum / count;
    }
  }
}

function boxColumns(from: Float32Array, to: Float32Array, width: number, height: number, radius: number) {
  const sums = new Float64Array(width);
  let count = Math.min(radius, height);
  for (let y = 0; y < count; y++) for (let x = 0; x < width; x++) sums[x] += from[y * width + x];
  for (let y = 0; y < height; y++) {
    if (y + radius < height) {
      const row = (y + radius) * width;
      for (let x = 0; x < width; x++) sums[x] += from[row + x];
      count++;
    }
    if (y > radius) {
      const row = (y - radius - 1) * width;
      for (let x = 0; x < width; x++) sums[x] -= from[row + x];
      count--;
    }
    const row = y * width;
    for (let x = 0; x < width; x++) to[row + x] = sums[x] / count;
  }
}

/**
 * How much each pixel differs from its surroundings, in steps of `FINEST`. The same shadow is a
 * smaller step in a dark sky than in a bright one, so steps in the dark count more.
 * `longEdge` is the long edge the whole photo has at this scale: a zoomed-in part of the photo
 * shows the same spots as the whole.
 */
export function spotSteps(rgba: Uint8ClampedArray, width: number, height: number, longEdge: number): Uint16Array {
  const size = width * height;
  const luma = new Float32Array(size);
  for (let i = 0, p = 0; i < size; i++, p += 4) {
    luma[i] = (0.2126 * rgba[p] + 0.7152 * rgba[p + 1] + 0.0722 * rgba[p + 2]) / 255;
  }
  const rows = new Float32Array(size);
  const small = new Float32Array(size);
  const wide = new Float32Array(size);
  const smallRadius = Math.max(1, Math.round(longEdge * SMALL));
  // Two passes over half the width leave no square shapes around a spot.
  const wideRadius = Math.max(2, Math.round((longEdge * WIDE) / 2));
  boxRows(luma, rows, width, height, smallRadius);
  boxColumns(rows, small, width, height, smallRadius);
  boxRows(small, rows, width, height, wideRadius);
  boxColumns(rows, wide, width, height, wideRadius);
  boxRows(wide, rows, width, height, wideRadius);
  boxColumns(rows, wide, width, height, wideRadius);
  const steps = new Uint16Array(size);
  for (let i = 0; i < size; i++) {
    const step = Math.abs(small[i] - wide[i]) / (0.3 + 0.7 * wide[i]);
    steps[i] = Math.min(STEPS - 1, Math.round(step / FINEST));
  }
  return steps;
}

export function paintSpots(steps: Uint16Array, threshold: number, pixels: Uint32Array) {
  const limit = spotsLimit(threshold);
  const shades = Uint32Array.from({ length: STEPS }, (_, step) => {
    const grey = Math.round(255 * spotShade(step * FINEST, limit));
    return ((255 << 24) | (grey << 16) | (grey << 8) | grey) >>> 0;
  });
  for (let i = 0; i < steps.length; i++) pixels[i] = shades[steps[i]];
}
