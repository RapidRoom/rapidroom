import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react';
import { SPOTS_LONG_EDGE, paintSpots, spotSteps } from '../../utils/rapidroom/spotsView';

interface SpotsPart {
  url: string;
  /** Part of the photo the picture shows, 0-1. */
  normX: number;
  normY: number;
  normW: number;
  normH: number;
}

interface SpotsBitmap extends SpotsPart {
  steps: Uint16Array;
  width: number;
  height: number;
}

async function readSteps(part: SpotsPart): Promise<SpotsBitmap> {
  const picture = new Image();
  picture.src = part.url;
  await picture.decode();
  const fullEdge = Math.max(picture.naturalWidth / part.normW, picture.naturalHeight / part.normH);
  const scale = Math.min(1, SPOTS_LONG_EDGE / fullEdge);
  const width = Math.max(1, Math.round(picture.naturalWidth * scale));
  const height = Math.max(1, Math.round(picture.naturalHeight * scale));
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d', { willReadFrequently: true });
  if (!context) throw new Error('No 2D canvas');
  context.imageSmoothingQuality = 'high';
  context.drawImage(picture, 0, 0, width, height);
  const { data } = context.getImageData(0, 0, width, height);
  return { ...part, width, height, steps: spotSteps(data, width, height, fullEdge * scale) };
}

// Reads one picture at a time. While pictures come faster than they can be read, only the newest
// waits, and the last finished one stays on screen.
function useSpotsBitmap(part: SpotsPart | null): SpotsBitmap | null {
  const [bitmap, setBitmap] = useState<SpotsBitmap | null>(null);
  const wanted = useRef<SpotsPart | null>(null);
  const isReading = useRef(false);
  const key = part && `${part.url} ${part.normX} ${part.normY} ${part.normW} ${part.normH}`;

  useEffect(() => {
    wanted.current = part;
    if (!part) setBitmap(null);
    if (!part || isReading.current) return;
    isReading.current = true;
    void (async () => {
      let read: SpotsPart | null = null;
      while (wanted.current && wanted.current !== read) {
        read = wanted.current;
        // A picture that is already replaced can no longer be read; the next one follows.
        const next = await readSteps(read).catch(() => null);
        if (next && wanted.current) setBitmap(next);
      }
      isReading.current = false;
    })();
  }, [key]);
  useEffect(
    () => () => {
      wanted.current = null;
    },
    [],
  );
  return bitmap;
}

function SpotsCanvas({ bitmap, threshold }: { bitmap: SpotsBitmap; threshold: number }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  useLayoutEffect(() => {
    const context = canvasRef.current?.getContext('2d');
    if (!context) return;
    const image = context.createImageData(bitmap.width, bitmap.height);
    paintSpots(bitmap.steps, threshold, new Uint32Array(image.data.buffer));
    context.putImageData(image, 0, 0);
  }, [bitmap, threshold]);
  return (
    <canvas
      ref={canvasRef}
      width={bitmap.width}
      height={bitmap.height}
      className="absolute [image-rendering:auto]"
      style={{
        left: `${bitmap.normX * 100}%`,
        top: `${bitmap.normY * 100}%`,
        width: `${bitmap.normW * 100}%`,
        height: `${bitmap.normH * 100}%`,
      }}
    />
  );
}

interface SpotsViewLayerProps {
  baseUrl: string | null;
  patch: SpotsPart | null;
  style: CSSProperties;
  threshold: number;
}

export default function SpotsViewLayer({ baseUrl, patch, style, threshold }: SpotsViewLayerProps) {
  const base = useSpotsBitmap(baseUrl ? { url: baseUrl, normX: 0, normY: 0, normW: 1, normH: 1 } : null);
  const part = useSpotsBitmap(patch);
  return (
    // The shadow covers the last screen pixel of the photo, which rounding can leave free.
    <div className="pointer-events-none" data-spots-view="" style={{ ...style, boxShadow: '0 0 0 1px black' }}>
      {base && <SpotsCanvas bitmap={base} threshold={threshold} />}
      {part && patch && <SpotsCanvas bitmap={part} threshold={threshold} />}
    </div>
  );
}
