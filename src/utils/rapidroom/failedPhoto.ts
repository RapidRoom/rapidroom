import { create } from 'zustand';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';

interface FailedPhoto {
  path: string;
  message: string;
}

/**
 * The photo that the editor shows a message for, because it can't be opened (#1221). No photo is open then:
 * nothing can be saved to it. Ends with the next photo, and when the editor is left.
 */
export const useFailedPhoto = create<{ failed: FailedPhoto | null }>(() => ({ failed: null }));

export const failedPhotoPath = () => useFailedPhoto.getState().failed?.path ?? null;

/** The photo that the editor is at: the open one, or the one that it can't open. */
export const editorPhotoPath = () => useEditorStore.getState().selectedImage?.path ?? failedPhotoPath();

const forget = () => {
  if (failedPhotoPath()) useFailedPhoto.setState({ failed: null });
};
useEditorStore.subscribe(({ selectedImage }) => {
  if (selectedImage) forget();
});
useUIStore.subscribe(({ activeView }) => {
  if (activeView !== 'editor') forget();
});
