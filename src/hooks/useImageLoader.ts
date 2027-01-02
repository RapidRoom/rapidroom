import { useEffect } from 'react';
import { loadSavedHistory } from '../utils/savedHistory';
import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { adjustmentsFromMetadata, fetchImageDefaults } from '../utils/developDefaults';
import { clearSessionCaches, loadImage } from '../utils/backendPayload';
import { toast } from 'react-toastify';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import { videoKind } from '../store/videoIntegration';
import { Invokes } from '../types/invokes';
import { type SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, type Adjustments } from '../utils/adjustments';
import { flushEditorDraftForImage, isEditorDraftSaved, readSavedPhoto } from '../utils/editorAutosave';
import { debouncedSave, markEditorDraftLoaded } from './useEditorActions';
import { requestedImagePath, wasRequestedInEditor } from './useRapidRoomNavigation';
import { errorText } from '../utils/errors';
import { wasTakenAway } from '../utils/filterExitUndo';
import { useFailedPhoto } from '../utils/rapidroom/failedPhoto';
import { namedReason } from '../utils/rapidroom/unsavedPhotos';

export function notifyEmbeddedPreview(loadImageResult: { is_embedded_preview?: boolean }) {
  if (loadImageResult?.is_embedded_preview) {
    toast.warning(i18n.t('editor.toasts.embeddedPreview'), { toastId: 'embedded-preview' });
  }
}

/**
 * A photo that can't be opened (#1221). From the editor, the editor stays and shows the message in its
 * place, so that the next key goes on. From the Library, that comes back, and its shortcuts work.
 */
function closeFailedPhoto(path: string, error: unknown, isMoved: boolean) {
  // An edit made while the picture was still being read is saved now: nothing holds it afterwards.
  if (!isMoved) flushEditorDraftForImage(useEditorStore.getState().selectedImage);
  useEditorStore.getState().setEditor({ selectedImage: null });
  // A rename opens it again under its new name.
  if (isMoved) return;
  const { activeView, setUI } = useUIStore.getState();
  const isEditorShown = activeView === 'editor';
  const message = i18n.t('editor.cannotOpen', { error: namedReason({ path, reason: errorText(error) }) });
  const isNextOpening = (requestedImagePath() ?? path) !== path;
  if (isEditorShown && videoKind() !== 'project' && (isNextOpening || wasRequestedInEditor())) {
    useFailedPhoto.setState({ failed: { path, message } });
    return;
  }
  // A double click in the Library opens it twice.
  toast.error(message, { toastId: `cannot-open:${path}` });
  if (isEditorShown && videoKind() !== 'project') setUI({ activeView: 'library' });
}

interface LoadedMetadata {
  adjustments: (Adjustments & { is_null?: boolean }) | null;
}

interface LoadedImageData {
  load_generation: number;
  has_camera_match: boolean;
  camera_id: string | null;
  as_shot_white_balance: { temperature: number; tint: number };
  white_balance_assumed?: boolean;
  exif: SelectedImage['exif'];
  height: number;
  is_raw: boolean;
  metadata: SelectedImage['metadata'];
  is_embedded_preview?: boolean;
  width: number;
}

export function useImageLoader(cachedEditStateRef: React.RefObject<Record<string, unknown> | null>) {
  const selectedImage = useEditorStore((s) => s.selectedImage);
  const adjustments = useEditorStore((s) => s.adjustments);
  const histogram = useEditorStore((s) => s.histogram);
  const waveform = useEditorStore((s) => s.waveform);
  const finalPreviewUrl = useEditorStore((s) => s.finalPreviewUrl);
  const uncroppedAdjustedPreviewUrl = useEditorStore((s) => s.uncroppedAdjustedPreviewUrl);
  const originalSize = useEditorStore((s) => s.originalSize);
  const wgpuPhase = useEditorStore((s) => s.wgpuPhase);

  const setEditor = useEditorStore((s) => s.setEditor);
  const setLibrary = useLibraryStore((s) => s.setLibrary);
  const appSettings = useSettingsStore((s) => s.appSettings);

  const softProof = useEditorStore((s) => s.softProof);
  const isWgpuActive =
    !softProof && appSettings?.useWgpuRenderer !== false && selectedImage?.isReady && wgpuPhase === 'live';

  const selectedPath = selectedImage?.path;
  useEffect(() => {
    useEditorStore.getState().setEditor({ imageDefaults: null });
    if (!selectedPath) return;
    let isCurrent = true;
    fetchImageDefaults(selectedPath)
      .then((imageDefaults) => {
        if (isCurrent && useEditorStore.getState().selectedImage?.path === selectedPath) {
          useEditorStore.getState().setEditor({ imageDefaults });
        }
      })
      .catch((err) => console.error('Failed to load default adjustments:', err));
    return () => {
      isCurrent = false;
    };
  }, [selectedPath]);

  useEffect(() => {
    if (selectedImage && !selectedImage.isReady && selectedImage.path) {
      let isEffectActive = true;

      const loadMetadataEarly = async () => {
        try {
          await clearSessionCaches().catch((e) => console.warn('Cache clear failed:', e));

          const metadata = await readSavedPhoto(selectedImage.path, async () =>
            isEffectActive
              ? invoke<LoadedMetadata>(Invokes.LoadMetadata, { path: selectedImage.path, reconcile: true })
              : null,
          );
          if (!isEffectActive || !metadata) return null;

          const initialAdjusts = adjustmentsFromMetadata(metadata.adjustments);

          markEditorDraftLoaded(selectedImage.path, initialAdjusts);
          setEditor({ adjustments: initialAdjusts });
          useEditorStore.getState().resetHistory(initialAdjusts, selectedImage.path);
          void loadSavedHistory(selectedImage.path, { catalogBase: initialAdjusts });
          return initialAdjusts;
        } catch (err) {
          // Never mark the photo ready while `adjustments` still holds the previous photo's recipe.
          const isMoved = await wasTakenAway(selectedImage.path);
          if (isEffectActive) {
            console.error('Failed to load metadata early:', err);
            closeFailedPhoto(selectedImage.path, err, isMoved);
            setLibrary({ isViewLoading: false });
          }
          return null;
        }
      };

      const loadFullImageData = async () => {
        try {
          const loadImageResult = await loadImage<LoadedImageData>(selectedImage.path);
          if (!isEffectActive) return;

          const { width, height } = loadImageResult;
          setEditor({ originalSize: { width, height } });

          setEditor((state) => {
            if (state.selectedImage && state.selectedImage.path === selectedImage.path) {
              return {
                selectedImage: {
                  ...state.selectedImage,
                  loadGeneration: loadImageResult.load_generation,
                  asShotWhiteBalance: loadImageResult.as_shot_white_balance,
                  isWhiteBalanceAssumed: loadImageResult.white_balance_assumed,
                  exif: loadImageResult.exif,
                  hasCameraMatch: loadImageResult.has_camera_match,
                  cameraId: loadImageResult.camera_id,
                  height: loadImageResult.height,
                  isRaw: loadImageResult.is_raw,
                  isReady: true,
                  metadata: loadImageResult.metadata,
                  width: loadImageResult.width,
                },
              };
            }
            return state;
          });
          // An edit made after the recipe loaded and before the decode finished, also a paste that was undone.
          const loaded = useEditorStore.getState();
          if (loaded.selectedImage?.path === selectedImage.path && !isEditorDraftSaved(selectedImage.path)) {
            debouncedSave(selectedImage.path, loaded.adjustments);
          }
          notifyEmbeddedPreview(loadImageResult);
        } catch (err) {
          const isMoved = await wasTakenAway(selectedImage.path);
          if (isEffectActive) {
            console.error('Failed to load image:', err);
            closeFailedPhoto(selectedImage.path, err, isMoved);
          }
        } finally {
          if (isEffectActive) {
            setLibrary({ isViewLoading: false });
          }
        }
      };

      const loadAll = async () => {
        const loadedRecipe = await loadMetadataEarly();
        if (loadedRecipe && isEffectActive) {
          await loadFullImageData();
        }
      };

      loadAll();

      return () => {
        isEffectActive = false;
      };
    }
  }, [selectedImage?.path, selectedImage?.isReady, appSettings?.editorPreviewResolution, setEditor, setLibrary]);

  useEffect(() => {
    // A proof frame is not the photo, so it never enters the photo cache.
    if (!softProof && selectedImage?.path && selectedImage.isReady && (finalPreviewUrl || isWgpuActive)) {
      cachedEditStateRef.current = {
        adjustments,
        histogram,
        waveform,
        finalPreviewUrl,
        uncroppedPreviewUrl: uncroppedAdjustedPreviewUrl,
        selectedImage,
        originalSize,
      };
    } else {
      cachedEditStateRef.current = null;
    }
  }, [
    selectedImage,
    adjustments,
    histogram,
    waveform,
    finalPreviewUrl,
    uncroppedAdjustedPreviewUrl,
    originalSize,
    isWgpuActive,
    softProof,
    cachedEditStateRef,
  ]);
}
