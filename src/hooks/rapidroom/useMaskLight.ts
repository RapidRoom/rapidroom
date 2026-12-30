import { useCallback, useEffect, useMemo } from 'react';
import { useShallow } from 'zustand/react/shallow';
import { canvasToolState, useEditorStore } from '../../store/useEditorStore';
import { photoWhiteBalance } from '../../utils/rapidroom/maskLight';

/**
 * What a mask's white balance needs from the photo, or null where a light in Kelvin has no
 * meaning: outside masks, with no mask chosen, and on photos without Kelvin (JPEG, TIFF).
 */
export function useMaskLight(isForMask: boolean) {
  const { asShot, maskId, isPicking, setEditor, ...global } = useEditorStore(
    useShallow((state) => ({
      asShot: isForMask && state.selectedImage?.isRaw ? state.selectedImage.asShotWhiteBalance : undefined,
      maskId: isForMask ? state.activeMaskContainerId : null,
      isPicking: state.isWbPickerActive && state.wbPickerMaskId !== null,
      setEditor: state.setEditor,
      temperature: state.adjustments.temperature,
      tint: state.adjustments.tint,
      whiteBalance: state.adjustments.whiteBalance,
      activeTools: state.adjustments.activeTools,
      sectionVisibility: state.adjustments.sectionVisibility,
    })),
  );
  const { temperature, tint, whiteBalance, activeTools, sectionVisibility } = global;
  const photo = useMemo(
    () => asShot && photoWhiteBalance(asShot, { temperature, tint, whiteBalance, activeTools, sectionVisibility }),
    [asShot, temperature, tint, whiteBalance, activeTools, sectionVisibility],
  );

  const togglePicker = useCallback(
    () => setEditor(canvasToolState(isPicking ? {} : { isWbPickerActive: true, wbPickerMaskId: maskId })),
    [setEditor, isPicking, maskId],
  );

  // The picker belongs to the mask it was started for.
  useEffect(
    () => () => {
      const state = useEditorStore.getState();
      if (maskId && state.isWbPickerActive && state.wbPickerMaskId === maskId) state.setEditor(canvasToolState());
    },
    [maskId],
  );

  return photo && maskId ? { photo, isPicking, togglePicker } : null;
}
