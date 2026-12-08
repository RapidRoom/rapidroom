import { useEffect } from 'react';
import { useSettingsStore } from '../../store/useSettingsStore';
import { classicVariantOf, type ClassicVariant } from '../../utils/rapidroom/classicPreset';
import { classicCssVariables } from '../../utils/rapidroom/classicTokens';

/** The active Classic variant, or null under the default look. */
export function useClassicVariant(): ClassicVariant | null {
  return useSettingsStore((state) => classicVariantOf(state.appSettings?.workspacePreset));
}

const ATTRIBUTE = 'data-classic';

/** Applies the Classic tokens to the document root while a Classic preset is selected. */
export function useApplyClassicLook(): void {
  const variant = useClassicVariant();
  useEffect(() => {
    if (!variant) return;
    const root = document.documentElement;
    const variables = classicCssVariables(variant);
    root.setAttribute(ATTRIBUTE, variant);
    Object.entries(variables).forEach(([key, value]) => root.style.setProperty(key, value));
    return () => {
      root.removeAttribute(ATTRIBUTE);
      Object.keys(variables).forEach((key) => root.style.removeProperty(key));
    };
  }, [variant]);
}
