import { useCallback, useEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import { useTranslation } from 'react-i18next';
import type Konva from 'konva';
import type { KonvaEventObject } from 'konva/lib/Node';
import { debouncedSetHistory, useEditorStore } from '../../store/useEditorStore';
import { Invokes } from '../../types/invokes';
import { Adjustments, getActiveTools, isToolActive } from '../../utils/adjustments';
import { sampleRadius } from '../useHslMixerPicker';
import type { RenderSize } from '../useImageRenderSize';

interface Options {
  getCanvasPointer(stage: Konva.Stage): { x: number; y: number } | null;
  imageRenderSize: RenderSize;
  zoomScale: number;
  setAdjustments(fn: (prev: Adjustments) => Adjustments): void;
}

const end = () => useEditorStore.getState().setEditor({ isDefringePickerActive: false });

export function useDefringePicker({ getCanvasPointer, imageRenderSize, zoomScale, setAdjustments }: Options) {
  const { t } = useTranslation();
  const isActive = useEditorStore((state) => state.isDefringePickerActive);
  const photo = useEditorStore((state) => state.selectedImage?.path);
  const isBlocked = useEditorStore(
    (state) =>
      state.isWbPickerActive ||
      state.isPointColorPickerActive ||
      state.isRelightPickerActive ||
      state.mixerPickerProperty !== null ||
      state.keyPickerMaskId !== null ||
      state.activeCenterMarker !== null ||
      state.isStraightenActive ||
      !!state.adjustments.monochromeEnabled ||
      !isToolActive(getActiveTools(state.adjustments), 'chromaticAberration'),
  );
  const pending = useRef<number | null>(null);
  const generation = useRef(0);

  // A sample belongs to the session, photo and edit it was taken in; leaving any
  // of them frees the next click without waiting for it.
  useEffect(() => {
    const forget = () => {
      generation.current++;
      pending.current = null;
    };
    const unsubscribe = useEditorStore.subscribe((next, previous) => {
      if (
        next.isDefringePickerActive !== previous.isDefringePickerActive ||
        next.selectedImage?.path !== previous.selectedImage?.path ||
        next.adjustments !== previous.adjustments
      ) {
        forget();
      }
    });
    return () => {
      unsubscribe();
      forget();
    };
  }, []);

  useEffect(() => {
    if (isActive) invoke(Invokes.PrepareDefringePicker).catch(console.error);
  }, [isActive]);

  useEffect(() => {
    if (isActive && isBlocked) end();
  }, [isActive, isBlocked]);

  useEffect(() => () => void end(), [photo]);

  const start = useCallback(
    async (event: KonvaEventObject<MouseEvent | TouchEvent>) => {
      const { isDefringePickerActive, selectedImage, adjustments } = useEditorStore.getState();
      const stage = event.target.getStage();
      const position = stage && getCanvasPointer(stage);
      if (!isDefringePickerActive || pending.current !== null || !selectedImage?.isReady || !position) return;
      const x = position.x / imageRenderSize.width;
      const y = position.y / imageRenderSize.height;
      if (!(x >= 0 && x <= 1 && y >= 0 && y <= 1)) return;
      const { path } = selectedImage;
      const request = ++generation.current;
      pending.current = request;
      const isStale = () => generation.current !== request;
      try {
        const patch = await invoke<Partial<Adjustments> | null>(Invokes.PickDefringeColor, {
          path,
          adjustments,
          x,
          y,
          radius: Math.min(0.1, sampleRadius(Math.max(0.01, zoomScale), imageRenderSize.width)),
        });
        if (isStale()) return;
        if (!patch) {
          toast.info(t('adjustments.details.defringeNotFringe'));
          return;
        }
        if (Object.entries(patch).some(([key, value]) => adjustments[key as keyof Adjustments] !== value)) {
          debouncedSetHistory.flush();
          setAdjustments((prev) => ({ ...prev, ...patch }));
          debouncedSetHistory.flush();
        }
        end();
      } catch (err) {
        console.error('Failed to pick a fringe color:', err);
        if (!isStale()) toast.error(t('adjustments.details.defringePickFailed'));
      } finally {
        if (pending.current === request) pending.current = null;
      }
    },
    [getCanvasPointer, imageRenderSize.width, imageRenderSize.height, zoomScale, setAdjustments, t],
  );

  return { isActive, start };
}
