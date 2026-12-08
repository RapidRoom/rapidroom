/**
 * Buttons that choose their own background (a danger button, a transparent icon button)
 * or their own shape keep it under Classic. Only the plain accent and surface buttons
 * become flat grey.
 */
export function usesClassicButtonLook(className: string): boolean {
  if (/(^|\s)rounded-/.test(className)) return false;
  return !/(^|\s)(?:[a-z-]+:)*bg-(?!surface(\s|$))/.test(className);
}
