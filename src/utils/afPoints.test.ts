import { describe, expect, it } from 'vitest';
import { afFrameBox, mapAfAreas, type AfArea } from './afPoints';

const area = (x: number, y: number, width: number, height: number, state: AfArea['state'] = 'inFocus'): AfArea => ({
  x,
  y,
  width,
  height,
  state,
});

const close = (value: number, expected: number) => expect(value).toBeCloseTo(expected, 9);

describe('mapAfAreas', () => {
  const photo = { width: 6000, height: 4000 };

  it('keeps an unedited photo as it is, with the box centred on the area', () => {
    const [rect] = mapAfAreas([area(0.1, 0.2, 0.3, 0.4)], photo);
    close(rect.centerX, 0.25);
    close(rect.centerY, 0.4);
    close(rect.width, 0.3);
    close(rect.height, 0.4);
    expect(rect.rotation).toBe(0);
    expect(rect.state).toBe('inFocus');
  });

  it('turns the area with each coarse rotation step', () => {
    // A box in the top-left corner of a landscape photo.
    const topLeft = area(0, 0, 0.2, 0.1);
    const expected = [
      // steps: centre of the box in the rotated photo, and its swapped size.
      { steps: 1, cx: 0.95, cy: 0.1, w: 0.1, h: 0.2 },
      { steps: 2, cx: 0.9, cy: 0.95, w: 0.2, h: 0.1 },
      { steps: 3, cx: 0.05, cy: 0.9, w: 0.1, h: 0.2 },
    ];
    for (const { steps, cx, cy, w, h } of expected) {
      const [rect] = mapAfAreas([topLeft], { ...photo, orientationSteps: steps });
      close(rect.centerX, cx);
      close(rect.centerY, cy);
      close(rect.width, w);
      close(rect.height, h);
    }
  });

  it('mirrors for flips after the rotation', () => {
    const [flippedH] = mapAfAreas([area(0, 0, 0.2, 0.1)], { ...photo, flipHorizontal: true });
    close(flippedH.centerX, 0.9);
    close(flippedH.centerY, 0.05);
    const [both] = mapAfAreas([area(0, 0, 0.2, 0.1)], {
      ...photo,
      orientationSteps: 1,
      flipHorizontal: true,
      flipVertical: true,
    });
    // One step puts the box at the top-right; both flips move it to the bottom-left.
    close(both.centerX, 0.05);
    close(both.centerY, 0.9);
  });

  it('measures against the crop, in pixels or percent', () => {
    const pixelCrop = { unit: 'px' as const, x: 1500, y: 1000, width: 3000, height: 2000 };
    const [rect] = mapAfAreas([area(0.4, 0.4, 0.2, 0.2)], { ...photo, crop: pixelCrop });
    // Centre of the photo is the centre of this crop; the 1200x800 box is 0.4 x 0.4 of it.
    close(rect.centerX, 0.5);
    close(rect.centerY, 0.5);
    close(rect.width, 0.4);
    close(rect.height, 0.4);
    const [percent] = mapAfAreas([area(0.4, 0.4, 0.2, 0.2)], {
      ...photo,
      crop: { unit: '%', x: 25, y: 25, width: 50, height: 50 },
    });
    expect(percent).toEqual(rect);
  });

  it('drops areas that fall outside the crop and keeps ones that overlap its edge', () => {
    const crop = { unit: 'px' as const, x: 0, y: 0, width: 3000, height: 4000 };
    const outside = area(0.7, 0.4, 0.1, 0.1);
    const edge = area(0.45, 0.4, 0.1, 0.1);
    expect(mapAfAreas([outside, edge], { ...photo, crop })).toHaveLength(1);
  });

  it('rotates about the photo centre for a straighten angle and tilts the box', () => {
    // Clockwise 90 degrees about the centre of a square photo moves the top-centre to the right-centre.
    const [rect] = mapAfAreas([area(0.45, 0, 0.1, 0.1)], { width: 1000, height: 1000, rotation: 90 });
    close(rect.centerX, 0.95);
    close(rect.centerY, 0.5);
    expect(rect.rotation).toBe(90);
  });

  it('draws nothing without a usable photo size', () => {
    expect(mapAfAreas([area(0.1, 0.1, 0.1, 0.1)], { width: 0, height: 0 })).toEqual([]);
  });
});

describe('afFrameBox', () => {
  it('places the shown photo under the editor zoom and pan', () => {
    const box = afFrameBox(
      { positionX: -200, positionY: 40, scale: 2 },
      { offsetX: 50, offsetY: 10, width: 800, height: 600 },
    );
    expect(box).toEqual({ left: -100, top: 60, width: 1600, height: 1200 });
  });
});
