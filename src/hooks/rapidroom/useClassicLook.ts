import { useEffect } from 'react';
import { useSettingsStore } from '../../store/useSettingsStore';
import { classicVariantOf, type ClassicVariant } from '../../utils/rapidroom/classicPreset';
import { classicCssVariables, classicPaletteVariables } from '../../utils/rapidroom/classicTokens';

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
    const { body } = document;
    const variables = classicCssVariables(variant);
    // The colour theme writes its variables on <html>; the Classic palette sits on <body>, below
    // them, so the theme cannot overwrite it and Classic does not depend on the colour theme.
    const palette = classicPaletteVariables(variant);
    root.setAttribute(ATTRIBUTE, variant);
    Object.entries(variables).forEach(([key, value]) => root.style.setProperty(key, value));
    Object.entries(palette).forEach(([key, value]) => body.style.setProperty(key, value));
    return () => {
      root.removeAttribute(ATTRIBUTE);
      Object.keys(variables).forEach((key) => root.style.removeProperty(key));
      Object.keys(palette).forEach((key) => body.style.removeProperty(key));
    };
  }, [variant]);
}
