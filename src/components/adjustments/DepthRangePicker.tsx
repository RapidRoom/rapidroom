import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  useState,
  useEffect,
  useRef,
} from 'react';
import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';
import { arrowKeyDirection } from '../../utils/rapidroom/sliderSteps';

export function DepthRangePicker({
  minDepth,
  maxDepth,
  minFade,
  maxFade,
  defaultMinDepth = 20,
  defaultMaxDepth = 100,
  defaultMinFade = 15,
  defaultMaxFade = 15,
  onChange,
  onDragStateChange,
  scale,
}: {
  minDepth: number;
  maxDepth: number;
  minFade: number;
  maxFade: number;
  defaultMinDepth?: number;
  defaultMaxDepth?: number;
  defaultMinFade?: number;
  defaultMaxFade?: number;
  onChange: (values: { minDepth: number; maxDepth: number; minFade: number; maxFade: number }) => void;
  onDragStateChange?: (isDragging: boolean) => void;
  /** What the bar measures, when not depth. */
  scale?: { title: string; low: string; high: string; background: string };
}) {
  const { t } = useTranslation();
  const trackRef = useRef<HTMLDivElement>(null);
  const [activeHandle, setActiveHandle] = useState<string | null>(null);
  const [dragValues, setDragValues] = useState<{
    minDepth: number;
    maxDepth: number;
    minFade: number;
    maxFade: number;
  } | null>(null);
  const rafRef = useRef<number>(0);
  const [isLabelHovered, setIsLabelHovered] = useState(false);

  const vals = dragValues ?? { minDepth, maxDepth, minFade, maxFade };
  const fadeLeftEdge = Math.max(0, vals.minDepth - vals.minFade);
  const fadeRightEdge = Math.min(100, vals.maxDepth + vals.maxFade);

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
    };
  }, []);

  const getVal = (e: { clientX: number }): number => {
    if (!trackRef.current) return 0;
    const rect = trackRef.current.getBoundingClientRect();
    return Math.max(0, Math.min(100, Math.round(((e.clientX - rect.left) / rect.width) * 100)));
  };

  const compute = (
    handle: string,
    val: number,
    init: { minDepth: number; maxDepth: number; minFade: number; maxFade: number; startVal: number },
  ): { minDepth: number; maxDepth: number; minFade: number; maxFade: number } => {
    switch (handle) {
      case 'minDepth': {
        const v = Math.max(0, Math.min(val, init.maxDepth));
        return { minDepth: v, maxDepth: init.maxDepth, minFade: Math.min(init.minFade, v), maxFade: init.maxFade };
      }
      case 'maxDepth': {
        const v = Math.max(init.minDepth, Math.min(100, val));
        return {
          minDepth: init.minDepth,
          maxDepth: v,
          minFade: init.minFade,
          maxFade: Math.min(init.maxFade, 100 - v),
        };
      }
      case 'fadeLeft': {
        const edge = Math.max(0, Math.min(val, init.minDepth));
        return {
          minDepth: init.minDepth,
          maxDepth: init.maxDepth,
          minFade: init.minDepth - edge,
          maxFade: init.maxFade,
        };
      }
      case 'fadeRight': {
        const edge = Math.max(init.maxDepth, Math.min(100, val));
        return {
          minDepth: init.minDepth,
          maxDepth: init.maxDepth,
          minFade: init.minFade,
          maxFade: edge - init.maxDepth,
        };
      }
      case 'range': {
        const delta = val - init.startVal;
        const width = init.maxDepth - init.minDepth;
        let nMin = Math.round(init.minDepth + delta);
        let nMax = Math.round(init.maxDepth + delta);
        if (nMin < 0) {
          nMin = 0;
          nMax = width;
        }
        if (nMax > 100) {
          nMax = 100;
          nMin = 100 - width;
        }
        return {
          minDepth: nMin,
          maxDepth: nMax,
          minFade: Math.min(init.minFade, nMin),
          maxFade: Math.min(init.maxFade, 100 - nMax),
        };
      }
      default:
        return { minDepth: init.minDepth, maxDepth: init.maxDepth, minFade: init.minFade, maxFade: init.maxFade };
    }
  };

  const beginDrag = (handle: string) => (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.pointerType === 'mouse' && e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    setActiveHandle(handle);
    onDragStateChange?.(true);

    const init = { ...vals, startVal: getVal(e) };
    let latest = { ...vals };
    let pending = false;
    const pointerId = e.pointerId;
    const previousTouchAction = document.documentElement.style.touchAction;
    const previousUserSelect = document.documentElement.style.userSelect;

    const target = e.currentTarget;

    target.setPointerCapture?.(pointerId);
    document.documentElement.style.touchAction = 'none';
    document.documentElement.style.userSelect = 'none';

    const onMove = (me: PointerEvent) => {
      if (me.pointerId !== pointerId) return;
      if (me.cancelable) me.preventDefault();
      latest = compute(handle, getVal(me), init);
      setDragValues(latest);

      if (!pending) {
        pending = true;
        rafRef.current = requestAnimationFrame(() => {
          onChange(latest);
          pending = false;
        });
      }
    };

    const onUp = (upEvent: PointerEvent) => {
      if (upEvent.pointerId !== pointerId) return;
      setActiveHandle(null);
      if (target.hasPointerCapture?.(pointerId)) target.releasePointerCapture(pointerId);
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
      onChange(latest);
      onDragStateChange?.(false);
      document.documentElement.style.touchAction = previousTouchAction;
      document.documentElement.style.userSelect = previousUserSelect;

      requestAnimationFrame(() => setDragValues(null));

      document.removeEventListener('pointermove', onMove);
      document.removeEventListener('pointerup', onUp);
      document.removeEventListener('pointercancel', onUp);
    };

    document.addEventListener('pointermove', onMove, { passive: false });
    document.addEventListener('pointerup', onUp);
    document.addEventListener('pointercancel', onUp);
  };

  const stops: Record<string, { name: string; now: number; min: number; max: number }> = {
    fadeLeft: { name: t('editor.masks.range.fadeInFrom'), now: fadeLeftEdge, min: 0, max: vals.minDepth },
    minDepth: { name: t('editor.masks.range.fullFrom'), now: vals.minDepth, min: 0, max: vals.maxDepth },
    maxDepth: { name: t('editor.masks.range.fullTo'), now: vals.maxDepth, min: vals.minDepth, max: 100 },
    fadeRight: { name: t('editor.masks.range.fadeOutTo'), now: fadeRightEdge, min: vals.maxDepth, max: 100 },
  };

  const moveByKey = (handle: string) => (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const { now, min, max } = stops[handle];
    const direction = arrowKeyDirection(e.key);
    const target =
      e.key === 'Home' ? min : e.key === 'End' ? max : direction && now + direction * (e.shiftKey ? 10 : 1);
    if (e.ctrlKey || e.altKey || e.metaKey || (!direction && e.key !== 'Home' && e.key !== 'End')) return;
    // The arrow keys would also turn to the next photo.
    e.preventDefault();
    e.stopPropagation();
    const value = Math.max(min, Math.min(max, target));
    if (value !== now) onChange(compute(handle, value, { ...vals, startVal: now }));
  };

  const handleProps = (handle: string) => ({
    role: 'slider',
    tabIndex: 0,
    'aria-label': `${scale?.title ?? t('editor.masks.depthRange.title')}: ${stops[handle].name}`,
    'aria-valuenow': Math.round(stops[handle].now),
    'aria-valuemin': Math.round(stops[handle].min),
    'aria-valuemax': Math.round(stops[handle].max),
    onPointerDown: beginDrag(handle),
    onKeyDown: moveByKey(handle),
  });

  const handleColor = (handle: string, isMain: boolean) =>
    activeHandle === handle
      ? 'var(--color-accent, #818cf8)'
      : isMain
        ? 'rgba(255,255,255,0.85)'
        : 'rgba(255,255,255,0.45)';

  const handleReset = () => {
    onChange({
      minDepth: defaultMinDepth,
      maxDepth: defaultMaxDepth,
      minFade: defaultMinFade,
      maxFade: defaultMaxFade,
    });
  };

  const isDragging = activeHandle !== null;

  return (
    <div className="space-y-2">
      <div
        className="grid w-fit cursor-pointer"
        onClick={handleReset}
        onMouseEnter={() => setIsLabelHovered(true)}
        onMouseLeave={() => setIsLabelHovered(false)}
      >
        <Text
          variant={TextVariants.label}
          aria-hidden={isLabelHovered}
          className={`col-start-1 row-start-1 select-none transition-opacity duration-200 ease-in-out ${
            isLabelHovered ? 'opacity-0' : 'opacity-100'
          }`}
        >
          {scale?.title ?? t('editor.masks.depthRange.title')}
        </Text>
        <Text
          variant={TextVariants.label}
          aria-hidden={!isLabelHovered}
          className={`col-start-1 row-start-1 text-accent! select-none transition-opacity duration-200 ease-in-out pointer-events-none ${
            isLabelHovered ? 'opacity-100' : 'opacity-0'
          }`}
        >
          {t('editor.masks.depthRange.reset')}
        </Text>
      </div>
      <div ref={trackRef} className="relative rounded-md overflow-hidden mt-2 select-none" style={{ height: 44 }}>
        {isDragging && (
          <div
            className="fixed inset-0 z-9999"
            style={{ cursor: activeHandle === 'range' ? 'grabbing' : 'ew-resize' }}
          />
        )}

        <div
          className="absolute inset-0"
          style={{
            background:
              scale?.background ??
              'linear-gradient(to right, #ddd 0%, #bbb 20%, #999 35%, #666 55%, #333 80%, #111 100%)',
          }}
        />
        <div
          className="absolute inset-y-0 left-0 bg-black/60 pointer-events-none"
          style={{ width: `${fadeLeftEdge}%` }}
        />
        <div
          className="absolute inset-y-0 right-0 bg-black/60 pointer-events-none"
          style={{ width: `${100 - fadeRightEdge}%` }}
        />

        {vals.minFade > 0.5 && (
          <div
            className="absolute inset-y-0 pointer-events-none"
            style={{
              left: `${fadeLeftEdge}%`,
              width: `${vals.minFade}%`,
              background: 'linear-gradient(to right, rgba(0,0,0,0.6), transparent)',
            }}
          />
        )}
        {vals.maxFade > 0.5 && (
          <div
            className="absolute inset-y-0 pointer-events-none"
            style={{
              left: `${vals.maxDepth}%`,
              width: `${vals.maxFade}%`,
              background: 'linear-gradient(to right, transparent, rgba(0,0,0,0.6))',
            }}
          />
        )}

        {[0, 1].map((i) => (
          <div
            key={i}
            className="absolute h-px pointer-events-none"
            style={{
              left: `${vals.minDepth}%`,
              width: `${Math.max(0, vals.maxDepth - vals.minDepth)}%`,
              background: 'rgba(255,255,255,0.3)',
              ...(i === 0 ? { top: 0 } : { bottom: 0 }),
            }}
          />
        ))}

        {[
          { pos: fadeLeftEdge, key: 'fadeLeft', main: false },
          { pos: vals.minDepth, key: 'minDepth', main: true },
          { pos: vals.maxDepth, key: 'maxDepth', main: true },
          { pos: fadeRightEdge, key: 'fadeRight', main: false },
        ].map(({ pos, key, main }) => (
          <div
            key={`line-${key}`}
            className="absolute inset-y-0 pointer-events-none"
            style={{
              left: `${pos}%`,
              transform: 'translateX(-50%)',
              width: main ? 2 : 1,
              background: handleColor(key, main),
              transition: activeHandle ? 'none' : 'background 0.15s',
            }}
          />
        ))}

        <div
          className="absolute inset-y-0"
          style={{
            left: `${vals.minDepth}%`,
            width: `${Math.max(0, vals.maxDepth - vals.minDepth)}%`,
            cursor: activeHandle === 'range' ? 'grabbing' : 'grab',
            zIndex: 5,
          }}
          onPointerDown={beginDrag('range')}
        />

        {[
          { pos: fadeLeftEdge, key: 'fadeLeft', main: false },
          { pos: vals.minDepth, key: 'minDepth', main: true },
          { pos: vals.maxDepth, key: 'maxDepth', main: true },
          { pos: fadeRightEdge, key: 'fadeRight', main: false },
        ].map(({ pos, key, main }) => (
          <div
            key={key}
            className={clsx(
              'absolute flex justify-center cursor-ew-resize rounded-sm focus:outline-hidden focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-accent',
              main ? 'items-end bottom-0' : 'items-start top-0',
            )}
            style={{ left: `${pos}%`, transform: 'translateX(-50%)', height: '50%', width: 28, zIndex: main ? 20 : 15 }}
            {...handleProps(key)}
          >
            {main ? (
              <svg width="10" height="6" viewBox="0 0 10 6" style={{ marginBottom: 3 }}>
                <polygon points="5,0 10,6 0,6" fill={handleColor(key, true)} />
              </svg>
            ) : (
              <svg width="8" height="5" viewBox="0 0 8 5" style={{ marginTop: 3 }}>
                <polygon points="4,5 8,0 0,0" fill={handleColor(key, false)} />
              </svg>
            )}
          </div>
        ))}
      </div>
      <Text as="div" variant={TextVariants.small} className="flex justify-between select-none px-1">
        <span>{scale?.low ?? t('editor.masks.depthRange.near')}</span>
        <span>{scale?.high ?? t('editor.masks.depthRange.far')}</span>
      </Text>
    </div>
  );
}
