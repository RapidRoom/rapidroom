import { useEffect, useState } from 'react';

const QUERY = '(prefers-reduced-motion: reduce)';

export function useCalmAnimation(paused = false) {
  const [reducedMotion, setReducedMotion] = useState(() => !!window.matchMedia?.(QUERY).matches);
  const [pageVisible, setPageVisible] = useState(() => document.visibilityState !== 'hidden');

  useEffect(() => {
    const media = window.matchMedia?.(QUERY);
    const onMotion = () => setReducedMotion(!!media?.matches);
    const onVisibility = () => setPageVisible(document.visibilityState !== 'hidden');
    onMotion();
    media?.addEventListener?.('change', onMotion);
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      media?.removeEventListener?.('change', onMotion);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, []);

  return { active: !paused && !reducedMotion && pageVisible, reducedMotion };
}
