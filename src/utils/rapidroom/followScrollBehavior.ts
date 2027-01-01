import { platform } from '@tauri-apps/plugin-os';
import { useSettingsStore } from '../../store/useSettingsStore';

function currentPlatform(): string {
  const stored = useSettingsStore.getState().osPlatform;
  if (stored) return stored;
  try {
    return platform();
  } catch {
    return '';
  }
}

// Smooth scrolling on WebKitGTK triggers a lock cycle between the main and scrolling-tree
// threads that freezes the page during rapid keyboard navigation (issue #40).
export function followScrollBehavior(): ScrollBehavior {
  return currentPlatform() === 'linux' ? 'instant' : scrollBehavior();
}

/** Smooth, unless the desktop asks for reduced motion. */
export function scrollBehavior(): ScrollBehavior {
  return window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'instant' : 'smooth';
}
