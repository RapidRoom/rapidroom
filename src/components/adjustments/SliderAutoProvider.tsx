import { ReactNode, useCallback } from 'react';
import { SliderAutoContext, type SliderAuto } from '../../context/SliderAutoContext';
import { useEditorActions } from '../../hooks/useEditorActions';
import { isAutoSlider } from '../../utils/rapidroom/autoSlider';

export default function SliderAutoProvider({ children }: { children: ReactNode }) {
  const { handleAutoAdjustments } = useEditorActions();
  const auto = useCallback<SliderAuto>(
    (key) => (isAutoSlider(key) ? () => void handleAutoAdjustments(undefined, null, key) : undefined),
    [handleAutoAdjustments],
  );
  return <SliderAutoContext.Provider value={auto}>{children}</SliderAutoContext.Provider>;
}
