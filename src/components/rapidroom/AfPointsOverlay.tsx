import { useLayoutEffect, useRef, type CSSProperties } from 'react';
import {
  afFrameBox,
  type AfAreaState,
  type AfFrameRect,
  type RenderFrame,
  type ViewTransform,
} from '../../utils/afPoints';

const BOX_STYLE: Record<AfAreaState, CSSProperties> = {
  // Where the camera focused: solid green.
  inFocus: { border: '2px solid #3ddc84' },
  // The AF area it was set to, with no focus result: dashed amber.
  selected: { border: '2px dashed #ffd24a' },
  outOfFocus: { border: '2px solid #ff5a4f' },
};

const DRAW_ORDER: Record<AfAreaState, number> = { selected: 0, outOfFocus: 1, inFocus: 2 };

/** AF boxes laid out in percent of the shown photo; fill a positioned parent that is that frame. */
export function AfPointBoxes({ rects }: { rects: AfFrameRect[] }) {
  const ordered = [...rects].sort((a, b) => DRAW_ORDER[a.state] - DRAW_ORDER[b.state]);
  return (
    <>
      {ordered.map((rect, index) => (
        <div
          key={index}
          data-af-state={rect.state}
          className="absolute box-border"
          style={{
            left: `${(rect.centerX - rect.width / 2) * 100}%`,
            top: `${(rect.centerY - rect.height / 2) * 100}%`,
            width: `${rect.width * 100}%`,
            height: `${rect.height * 100}%`,
            transform: rect.rotation ? `rotate(${rect.rotation}deg)` : undefined,
            boxShadow: '0 0 0 1px rgba(0,0,0,0.55), inset 0 0 0 1px rgba(0,0,0,0.55)',
            ...BOX_STYLE[rect.state],
          }}
        />
      ))}
    </>
  );
}

interface EditorAfOverlayProps {
  rects: AfFrameRect[];
  renderFrame: RenderFrame;
  subscribeViewTransform(listener: (state: ViewTransform) => void): () => void;
  hidden: boolean;
}

/** Follows the editor's zoom and pan: the frame is placed in screen pixels, boxes in percent of it. */
export function EditorAfOverlay({ rects, renderFrame, subscribeViewTransform, hidden }: EditorAfOverlayProps) {
  const frameRef = useRef<HTMLDivElement>(null);
  const { offsetX, offsetY, width, height } = renderFrame;
  const isVisible = !hidden && rects.length > 0 && width > 0 && height > 0;

  useLayoutEffect(() => {
    if (!isVisible) return;
    return subscribeViewTransform((view) => {
      const element = frameRef.current;
      if (!element) return;
      const box = afFrameBox(view, { offsetX, offsetY, width, height });
      element.style.left = `${box.left}px`;
      element.style.top = `${box.top}px`;
      element.style.width = `${box.width}px`;
      element.style.height = `${box.height}px`;
    });
  }, [isVisible, offsetX, offsetY, width, height, subscribeViewTransform]);

  if (!isVisible) return null;
  return (
    <div className="absolute inset-0 overflow-hidden pointer-events-none" data-testid="af-points-overlay">
      <div ref={frameRef} className="absolute">
        <AfPointBoxes rects={rects} />
      </div>
    </div>
  );
}
