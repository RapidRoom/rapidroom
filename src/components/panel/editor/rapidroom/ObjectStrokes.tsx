import { Line } from 'react-konva';
import { ToolType } from '../../../../types/masks';
import { useEditorStore } from '../../../../store/useEditorStore';
import { isStrokeOf, useObjectStrokes, type ObjectStroke } from '../../../../utils/rapidroom/objectStrokes';

const COLORS: Partial<Record<ToolType, string>> = {
  [ToolType.Brush]: 'rgba(14, 165, 233, 0.45)',
  [ToolType.Eraser]: 'rgba(244, 63, 94, 0.45)',
};

interface ObjectStrokesProps {
  subMaskId: string | null;
  /** The stroke under the pointer, in canvas pixels. */
  live: ObjectStroke | null;
  scale: number;
  cropX: number;
  cropY: number;
}

/** The strokes the model has not answered yet; a stroke goes when the mask has it. */
export default function ObjectStrokes({ subMaskId, live, scale, cropX, cropY }: ObjectStrokesProps) {
  const pending = useObjectStrokes((state) => state.pending);
  const path = useEditorStore((state) => state.selectedImage?.path);
  const strokes: Array<ObjectStroke> = pending
    .filter((stroke) => subMaskId && isStrokeOf(stroke, path, subMaskId))
    .map((stroke) => ({
      ...stroke,
      brushSize: stroke.brushSize * scale,
      points: stroke.points.map((p) => ({ x: (p.x - cropX) * scale, y: (p.y - cropY) * scale })),
    }));
  if (live) strokes.push(live);
  return strokes.map((stroke, index) => {
    // A line of one point draws nothing; its round ends draw the dot.
    const points = stroke.points.length === 1 ? [stroke.points[0], stroke.points[0]] : stroke.points;
    return (
      <Line
        key={index}
        points={points.flatMap((p) => [p.x, p.y])}
        stroke={COLORS[stroke.tool]}
        strokeWidth={Math.max(1, stroke.brushSize)}
        lineCap="round"
        lineJoin="round"
        listening={false}
        perfectDrawEnabled={false}
      />
    );
  });
}
