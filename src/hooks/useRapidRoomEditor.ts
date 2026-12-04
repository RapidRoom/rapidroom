import { useLayoutEffect, type ComponentProps, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';
import type EditorToolbar from '../components/panel/editor/EditorToolbar';
import { useEditorStore } from '../store/useEditorStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useUIStore } from '../store/useUIStore';
import type { SelectedImage } from '../types/editor';
import { resolveEditorCanvasBackground } from '../utils/editorCanvasBackground';
import { comparisonReferencePath, isReferenceViewActive } from '../utils/referenceView';
import { getDpr, percentFromTransform, transformFromPercent } from '../utils/zoom';
import type { ImageDimensions, RenderSize } from './useImageRenderSize';

// Partial so the spread may override upstream's compareMode prop.
type RapidRoomToolbarProps = Partial<
  Pick<
    ComponentProps<typeof EditorToolbar>,
    | 'compareMode'
    | 'isReferenceViewActive'
    | 'onToggleReferenceView'
    | 'adjustmentsHistory'
    | 'adjustmentsHistoryIndex'
    | 'goToAdjustmentsHistoryIndex'
  >
>;

// RapidRoom's editor state: lights out, canvas background, reference view and the toolbar's compare/history extras.
export function useRapidRoomEditor() {
  useTranslation();
  const appSettings = useSettingsStore((s) => s.appSettings);
  const isLightsOut = useUIStore((s) => s.lightsOutMode !== 'off');
  const adjustmentsHistory = useEditorStore((s) => s.history);
  const adjustmentsHistoryIndex = useEditorStore((s) => s.historyIndex);
  const goToHistoryIndex = useEditorStore((s) => s.goToHistoryIndex);
  const showOriginal = useEditorStore((s) => s.showOriginal);
  const compareView = useEditorStore((s) => s.compareView);
  const referenceView = useEditorStore((s) => s.referenceView);
  const dispatchReferenceView = useEditorStore((s) => s.dispatchReferenceView);
  const isReferenceViewOn = isReferenceViewActive(referenceView);
  const comparisonSourcePath = comparisonReferencePath(referenceView);
  const editorCanvasBackground = resolveEditorCanvasBackground(
    appSettings?.editorCanvasBackground,
    appSettings?.editorNeutralGreyBg,
  );

  const toolbarProps: RapidRoomToolbarProps = {
    compareMode: showOriginal ? 'toggle' : compareView !== 'off' ? compareView : (appSettings?.compareMode ?? 'toggle'),
    isReferenceViewActive: isReferenceViewOn,
    onToggleReferenceView: () => dispatchReferenceView({ type: 'open-chooser' }),
    adjustmentsHistory,
    adjustmentsHistoryIndex,
    goToAdjustmentsHistoryIndex: goToHistoryIndex,
  };

  return { isLightsOut, isReferenceViewOn, comparisonSourcePath, editorCanvasBackground, toolbarProps };
}

// The zoom level the toolbar should show: a pending request for this photo, else the current or animating scale.
export function rapidRoomZoomIntent(scale: number, renderScale: number): number | null {
  const state = useEditorStore.getState();
  if (state.zoomRequest && state.zoomRequest.imagePath === state.selectedImage?.path) return state.zoomRequest.percent;
  return Math.abs(scale - 1) <= 0.01 ? null : percentFromTransform(renderScale, scale, getDpr());
}

// Cancels a running zoom animation and forgets its target scale.
export function cancelRapidRoomZoomAnimation(
  animationFrameId: { current: number | null },
  animationZoomTarget: { current: number | null },
) {
  if (animationFrameId.current) {
    cancelAnimationFrame(animationFrameId.current);
    animationFrameId.current = null;
    animationZoomTarget.current = null;
  }
}

interface ZoomRequestInputs {
  zoomRequest: { imagePath: string; percent: number | null; resetPosition?: boolean } | null;
  selectedImage: SelectedImage | null;
  croppedDimensions: ImageDimensions | null;
  imageRenderSize: RenderSize;
  dpr: number;
  setEditor: ReturnType<typeof useEditorStore.getState>['setEditor'];
  imageContainerRef: RefObject<HTMLDivElement | null>;
  clampToBounds: (x: number, y: number, scale: number) => { x: number; y: number; scale: number };
  applyTransform: (x: number, y: number, scale: number) => void;
  zoomToCenter: (newScale: number, duration: number) => void;
}

// Applies a zoom request (percent or Fit) once the fitted geometry for the current photo and crop has settled.
export function useRapidRoomZoomRequest({
  zoomRequest,
  selectedImage,
  croppedDimensions,
  imageRenderSize,
  dpr,
  setEditor,
  imageContainerRef,
  clampToBounds,
  applyTransform,
  zoomToCenter,
}: ZoomRequestInputs) {
  useLayoutEffect(() => {
    if (!zoomRequest) return;
    if (zoomRequest.imagePath !== selectedImage?.path) {
      setEditor({ zoomRequest: null });
      return;
    }
    if (!selectedImage.isReady || !croppedDimensions || imageRenderSize.width <= 0) return;
    // Wait for fitted geometry after a photo or crop change, including Fit requests.
    const expectedScale = Math.min(
      imageRenderSize.containerWidth / croppedDimensions.width,
      imageRenderSize.containerHeight / croppedDimensions.height,
    );
    if (Math.abs(imageRenderSize.scale - expectedScale) > 1e-9) return;
    const scale =
      zoomRequest.percent === null ? 1 : transformFromPercent(zoomRequest.percent, imageRenderSize.scale, dpr);
    setEditor({
      zoomRequest: null,
      zoom: scale,
      baseRenderSize: {
        ...imageRenderSize,
        renderScale: imageRenderSize.scale,
      },
    });
    if (zoomRequest.resetPosition) {
      const container = imageContainerRef.current;
      if (container) {
        const bounded = clampToBounds(
          (container.clientWidth * (1 - scale)) / 2,
          (container.clientHeight * (1 - scale)) / 2,
          scale,
        );
        applyTransform(bounded.x, bounded.y, bounded.scale);
      }
    } else {
      zoomToCenter(scale, 200);
    }
  }, [
    applyTransform,
    clampToBounds,
    zoomRequest,
    selectedImage,
    croppedDimensions,
    imageRenderSize,
    dpr,
    setEditor,
    zoomToCenter,
  ]);
}
