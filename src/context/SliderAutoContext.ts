import { createContext, useContext } from 'react';

/** Sets one slider to the value Auto gives it. `null` where Auto does not apply, such as in a mask. */
export type SliderAuto = (key: string) => (() => void) | undefined;

export const SliderAutoContext = createContext<SliderAuto | null>(null);

export const useSliderAuto = (key: string | undefined) => {
  const auto = useContext(SliderAutoContext);
  return key === undefined ? undefined : auto?.(key);
};
