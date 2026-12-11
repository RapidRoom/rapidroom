/**
 * Buttons that choose their own background (a danger button, a transparent icon button)
 * or their own shape keep it under Classic. Only the plain accent and surface buttons
 * become flat grey.
 */
/** An icon-only button that sets its own size and `p-0` (the 48×48 Library header buttons): it keeps its padding. */
export function isClassicIconButton(className: string): boolean {
  return /(^|\s)p-0(\s|$)/.test(className);
}

export function usesClassicButtonLook(className: string): boolean {
  if (/(^|\s)rounded-/.test(className)) return false;
  return !/(^|\s)(?:[a-z-]+:)*bg-(?!surface(\s|$))/.test(className);
}
