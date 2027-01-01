import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';

// Style files are empty in component tests, and the canvas is too big to mount there.
const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');

it('puts the chosen strength on the cover of the crop library, in the box of the crop frame', () => {
  const [, name] = read('./CropMask.tsx').match(/setProperty\('(--[\w-]+)'/);
  expect(read('./CropMask.tsx')).toContain("import './cropMask.css'");
  expect(read('./cropMask.css').replace(/\s+/g, ' ')).toContain(
    `.ReactCrop__crop-mask > rect { fill-opacity: var(${name}, 0.5); }`,
  );
  expect(read('../panel/editor/ImageCanvas.tsx')).toMatch(/<CropMaskCover \/>\s*<CropRotateArea/);
});
