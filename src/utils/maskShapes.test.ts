import { describe, expect, it } from 'vitest';
import {
  cubicAt,
  nearestOnPen,
  penAsPolygon,
  penSegments,
  polygonAsPen,
  splitPolygon,
  translatePen,
} from './maskShapes';

const square = [
  { x: 0, y: 0 },
  { x: 100, y: 0 },
  { x: 100, y: 100 },
  { x: 0, y: 100 },
];

describe('polygon editing through the pen overlay', () => {
  it('round-trips corners as handle-free anchors numbered in order', () => {
    const anchors = polygonAsPen(square);
    expect(anchors.map((point) => point.id)).toEqual(['0', '1', '2', '3']);
    expect(anchors.every((point) => point.inX === 0 && point.inY === 0 && point.outX === 0 && point.outY === 0)).toBe(
      true,
    );
    expect(penAsPolygon(anchors)).toEqual(square);
    expect(penAsPolygon(translatePen(anchors, 5, -5))).toEqual(square.map(({ x, y }) => ({ x: x + 5, y: y - 5 })));
  });

  it('adds a corner where the outline was clicked, including on the closing edge', () => {
    const anchors = polygonAsPen(square);
    const onRight = nearestOnPen(anchors, true, { x: 103, y: 40 })!;
    expect(onRight.index).toBe(1);
    const added = splitPolygon(anchors, onRight.index, onRight.t);
    expect(added).toHaveLength(5);
    expect(added[2].x).toBeCloseTo(100);
    expect(added[2].y).toBeCloseTo(40, 3);
    // The overlay's insert marker and the new corner are the same point.
    const marker = cubicAt(penSegments(anchors, true)[onRight.index], onRight.t);
    expect(added[2]).toMatchObject(marker);
    // Selection follows ids, which stay in corner order after the insert.
    expect(added.map((point) => point.id)).toEqual(['0', '1', '2', '3', '4']);
    expect(penAsPolygon(added).filter((_, index) => index !== 2)).toEqual(square);

    const onClosing = nearestOnPen(anchors, true, { x: -2, y: 70 })!;
    expect(onClosing.index).toBe(3);
    const closing = penAsPolygon(splitPolygon(anchors, onClosing.index, onClosing.t));
    expect(closing).toHaveLength(5);
    expect(closing[4].x).toBeCloseTo(0);
    expect(closing[4].y).toBeCloseTo(70, 3);
  });

  it('keeps every edge straight after an insert', () => {
    const added = splitPolygon(polygonAsPen(square), 0, 0.5);
    expect(added.every((point) => point.inX === 0 && point.outX === 0 && point.inY === 0 && point.outY === 0)).toBe(
      true,
    );
  });
});
