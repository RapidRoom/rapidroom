import { Loader2 } from 'lucide-react';
import { useCalmAnimation } from '../../hooks/rapidroom/useCalmAnimation';

const stateOf = (active: boolean, reduced: boolean) => (reduced ? 'static' : active ? 'running' : 'paused');
const styleOf = (active: boolean, reduced: boolean) =>
  reduced ? undefined : { animationPlayState: active ? 'running' : 'paused' };

export function ProcessingProgressBar() {
  const { active, reducedMotion } = useCalmAnimation();
  const style = styleOf(active, reducedMotion);
  const bar = 'absolute inset-y-0 bg-linear-to-r from-transparent to-transparent';
  return (
    <div className="mt-8 w-64 relative" data-calm-progress={stateOf(active, reducedMotion)}>
      <div className="h-1 bg-surface rounded-full overflow-hidden relative w-full shadow-xs">
        {reducedMotion ? (
          <div className={`${bar} left-[20%] w-[60%] via-accent/85`} />
        ) : (
          <>
            <div className={`${bar} w-[80%] via-accent/85 rr-calm-anim rr-progress-sweep`} style={style} />
            <div className={`${bar} w-[40%] via-white/75 rr-calm-anim rr-progress-sweep`} style={style} />
          </>
        )}
      </div>
    </div>
  );
}

export function CalmSpinner({ className = '', size = 16 }: { className?: string; size?: number }) {
  const { active, reducedMotion } = useCalmAnimation();
  const cls = reducedMotion ? undefined : 'rr-calm-anim rr-calm-spin';
  return (
    <span
      className={`inline-flex items-center justify-center ${className}`}
      data-calm-spinner={stateOf(active, reducedMotion)}
    >
      <Loader2 size={size} className={cls} style={styleOf(active, reducedMotion)} />
    </span>
  );
}
