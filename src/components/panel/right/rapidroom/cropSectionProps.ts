import type { HTMLAttributes } from 'react';

type CropSectionDomProps = HTMLAttributes<HTMLElement> & { 'data-crop-section': CropPanelPart };

export type CropPanelSection = 'all' | 'transform' | 'lens';
export type CropPanelPart = 'header' | 'transform' | 'lens';

/** True when this part is not part of the panel the Lightroom workspace asked for. */
export function cropSectionConcealed(mode: CropPanelSection, part: CropPanelPart): boolean {
  if (part === 'header') return mode !== 'all';
  if (part === 'transform') return mode === 'lens';
  return mode === 'transform';
}

/**
 * Marks a Crop panel region and, when the workspace is showing a different
 * region, hides it. `hidden` and `inert` keep it out of keyboard focus and
 * the accessibility tree. The node stays mounted; `cropSections.css` repeats
 * the hide so the upstream JSX does not wrap the region in a conditional.
 */
export function cropSectionProps(mode: CropPanelSection, part: CropPanelPart): CropSectionDomProps {
  if (!cropSectionConcealed(mode, part)) return { 'data-crop-section': part };
  return { 'data-crop-section': part, hidden: true, inert: true };
}
