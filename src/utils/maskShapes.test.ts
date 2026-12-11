import { describe, expect, it } from 'vitest';
import {
  type Point,
  cubicAt,
  deletePenPoint,
  nearestOnPen,
  newPenPoint,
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

describe('deleting a point keeps its neighbour selected', () => {
  const open = [0, 1, 2, 3].map((x) => newPenPoint({ x, y: 0 }));
  const idsOf = (points: Array<{ id: string }>) => points.map((point) => point.id);

  it('on an open pen path selects the previous point, or the new first when the first goes', () => {
    expect(deletePenPoint(open, false, 0).selectedId).toBe(open[1].id);
    expect(deletePenPoint(open, false, 2).selectedId).toBe(open[1].id);
    expect(deletePenPoint(open, false, 3)).toMatchObject({ selectedId: open[2].id, lastId: open[2].id });
    expect(idsOf(deletePenPoint(open, false, 2).points)).toEqual([open[0].id, open[1].id, open[3].id]);
  });

  it('on a closed pen path wraps from the first point to the last', () => {
    expect(deletePenPoint(open, true, 0).selectedId).toBe(open[3].id);
    expect(deletePenPoint(open, true, 1).selectedId).toBe(open[0].id);
    expect(deletePenPoint(open, true, 3).selectedId).toBe(open[2].id);
  });

  it('renumbers polygon corners so the selected id exists in the next render', () => {
    const anchors = polygonAsPen(square);
    const first = deletePenPoint(anchors, true, 0, true);
    expect(idsOf(first.points)).toEqual(['0', '1', '2']);
    expect(first.selectedId).toBe('2');
    expect(penAsPolygon(first.points)).toEqual(square.slice(1));
    const middle = deletePenPoint(anchors, true, 2, true);
    expect(middle.selectedId).toBe('1');
    expect(penAsPolygon(middle.points)).toEqual([square[0], square[1], square[3]]);
    const last = deletePenPoint(anchors, true, 3, true);
    expect(last.selectedId).toBe('2');
    expect(last.lastId).toBe('2');
  });

  it('repeated Delete walks back along the outline until the minimum', () => {
    let points = polygonAsPen([...square, { x: 50, y: 150 }]);
    const removed: Array<Point> = [];
    let selected = '4';
    while (points.length > 3) {
      const index = points.findIndex((point) => point.id === selected);
      removed.push({ x: points[index].x, y: points[index].y });
      ({ points, selectedId: selected } = deletePenPoint(points, true, index, true));
      expect(points.some((point) => point.id === selected)).toBe(true);
    }
    expect(removed).toEqual([
      { x: 50, y: 150 },
      { x: 0, y: 100 },
    ]);
    expect(penAsPolygon(points)).toEqual(square.slice(0, 3));
  });

  it('leaves the original points untouched, so undo restores them and the selection stays valid', () => {
    const before = polygonAsPen(square);
    const snapshot = structuredClone(before);
    const { selectedId } = deletePenPoint(before, true, 0, true);
    expect(before).toEqual(snapshot);
    expect(before.some((point) => point.id === selectedId)).toBe(true);
  });
});
