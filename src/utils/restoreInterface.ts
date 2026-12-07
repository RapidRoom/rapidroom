import { debouncedSetHistory, flushEditorDraft } from '../hooks/useEditorActions';
import { useUIStore } from '../store/useUIStore';

export type InterfaceScope = 'app' | 'editor' | 'library' | 'timeline';

// Recovery keeps the current photo's edits and history: it only flushes the pending autosave, which
// writes nothing unless the user has an unsaved edit, and leaves the editor store alone.
export function restoreInterface(scope: InterfaceScope): void {
  try {
    flushEditorDraft();
    debouncedSetHistory.flush();
  } catch (err) {
    console.error('Failed to flush pending edits while restoring the interface:', err);
  }
  if (scope === 'app' || scope === 'editor') {
    useUIStore.getState().setUI({ activeView: 'library' });
  }
}
