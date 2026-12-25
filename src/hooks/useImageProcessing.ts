import React, { useCallback, useEffect, useEffectEvent, useRef, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { consumeBatchAdjustment } from '../utils/autoSyncBatch';
import { listen } from '@tauri-apps/api/event';
import debounce from 'lodash.debounce';
import throttle from 'lodash.throttle';
import { useEditorStore } from '../store/useEditorStore';
import { usableActivePanel, useUIStore } from '../store/useUIStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useLibraryStore } from '../store/useLibraryStore';
import {
  editorFramePending,
  isProgramView,
  isVideoPlaying,
  routeProgramRender,
  saveVideoLook,
} from '../store/videoIntegration';
import { Adjustments, COPYABLE_ADJUSTMENT_KEYS, DetailsAdjustment } from '../utils/adjustments';
import { includeWhiteBalanceOffsets } from '../utils/adjustmentCapture';
import { Invokes } from '../types/invokes';
import { Panel } from '../types/ui';
import { debouncedSave, getOriginalAdjustments } from './useEditorActions';
import { originalComparisonAdjustments } from '../utils/originalAdjustments';
import { comparisonReferencePath } from '../utils/referenceView';
import { globalImageCache, releasePreviewUrl } from '../utils/ImageLRUCache';
import { copyLensPolicyVersion } from '../utils/lensPolicyVersion';

interface TransformWrapper {
  instance: {
    transformState: { positionX: number; positionY: number; scale: number } | null;
  };
}
import { prepareAdjustmentsPayload } from '../utils/backendPayload';
import { calculateTargetResolution, getVisibleImageRegion } from '../utils/previewResolution';
import { getDevicePixelRatio } from '../utils/displayScale';
import { useInfluencePreview } from './rapidroom/useInfluencePreview';
import { useClippingPreview } from './rapidroom/useClippingPreview';
import { scopeMaskFor } from '../utils/rapidroom/scopeMask';

const isWgpuRender = (buffer: ArrayBuffer) => new TextDecoder().decode(buffer.slice(0, 11)) === 'WGPU_RENDER';

const AI_BASE_KEYS = [
  DetailsAdjustment.AiDenoiseEnabled,
  DetailsAdjustment.AiDenoiseMethod,
  DetailsAdjustment.AiUpscaleEnabled,
  DetailsAdjustment.ShakeReductionEnabled,
  'activeTools',
] as const;

const isSameIgnoringCrop = (a: Adjustments, b: Adjustments) => {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)] as Array<keyof Adjustments>);
  for (const key of keys) {
    if (key !== 'crop' && a[key] !== b[key]) return false;
  }
  return true;
};

type PreviewSource = { path: string; loadGeneration: number };

function isReadySource(image: ReturnType<typeof useEditorStore.getState>['selectedImage'], source: PreviewSource) {
  return image?.isReady && image.path === source.path && image.loadGeneration === source.loadGeneration;
}

export function useImageProcessing(
  transformWrapperRef: React.RefObject<TransformWrapper | null>,
  prevAdjustmentsRef: React.RefObject<{ path: string; adjustments: Adjustments } | null>,
  renderRefs: {
    previewJobIdRef: React.RefObject<number>;
    latestRenderedJobIdRef: React.RefObject<number>;
    currentResRef: React.RefObject<number>;
  },
) {
  const { previewJobIdRef, latestRenderedJobIdRef, currentResRef } = renderRefs;

  const selectedImage = useEditorStore((state) => state.selectedImage);
  const adjustments = useEditorStore((state) => state.adjustments);
  const previewOverride = useEditorStore((state) => state.previewOverride);
  const isWaveformVisible = useEditorStore((state) => state.isWaveformVisible);
  const displayRevision = useEditorStore((state) => state.displayRevision);
  const activeWaveformChannel = useEditorStore((state) => state.activeWaveformChannel);
  const displaySize = useEditorStore((state) => state.displaySize);
  const baseRenderSize = useEditorStore((state) => state.baseRenderSize);
  const originalSize = useEditorStore((state) => state.originalSize);
  const isSliderDragging = useEditorStore((state) => state.isSliderDragging);
  const compareView = useEditorStore((state) => state.compareView);
  const influence = useEditorStore((state) => state.influence);
  const softProof = useEditorStore((state) => state.softProof);
  const clippingPreview = useEditorStore((state) => state.clippingPreview);
  const showOriginal = useEditorStore((state) => state.showOriginal);
  const referencePath = useEditorStore((state) => comparisonReferencePath(state.referenceView));
  const setEditor = useEditorStore((state) => state.setEditor);

  const activeView = useUIStore((state) => state.activeView);
  useInfluencePreview(activeView === 'editor');
  useClippingPreview(activeView === 'editor');
  const suppressShowClipping = !!clippingPreview && !!(previewOverride ?? adjustments).showClipping;
  const activePanel = useUIStore(usableActivePanel);
  const scopeMask = useEditorStore((state) => scopeMaskFor(state, activePanel));
  const isViewerOpen = useUIStore((state) => state.isViewerOpen);
  const appSettings = useSettingsStore((state) => state.appSettings);
  const multiSelectedPaths = useLibraryStore((state) => state.multiSelectedPaths);

  const uncroppedJobIdRef = useRef(0);
  const latestUncroppedJobIdRef = useRef(0);
  const pendingDecodedSourceRef = useRef<PreviewSource | null>(null);
  const lastUncroppedRequestRef = useRef<{
    path: string;
    loadGeneration: number;
    adjustments: Adjustments;
    res: number;
    revision: number;
    proof: unknown;
  } | null>(null);

  const originalRequestKeyRef = useRef<string | null>(null);
  const inFlightCountRef = useRef(0);
  const pendingApplyRef = useRef<{ adjustments: Adjustments; targetRes?: number } | null>(null);
  const dragIdleTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const idleRenderAt = useRef(0);
  const activeWaveformChannelRef = useRef(activeWaveformChannel);
  activeWaveformChannelRef.current = activeWaveformChannel;

  const calculateROI = useCallback(() => {
    if (!transformWrapperRef.current) return null;
    const state = transformWrapperRef.current.instance.transformState;
    if (!state) return null;

    if (!baseRenderSize || state.scale <= 1.01) return null;

    const region = getVisibleImageRegion(state, baseRenderSize);
    if (!region) return null;

    const paddingX = 2 / baseRenderSize.width;
    const paddingY = 2 / baseRenderSize.height;
    const x = Math.max(0, region[0] - paddingX);
    const y = Math.max(0, region[1] - paddingY);
    const width = Math.min(1 - x, region[2] + paddingX * 2);
    const height = Math.min(1 - y, region[3] + paddingY * 2);
    if (width > 0.999 && height > 0.999) return null;

    return [x, y, width, height] as [number, number, number, number];
  }, [baseRenderSize, transformWrapperRef]);

  const renderOriginal = useCallback(
    async (targetRes?: number) => {
      const { selectedImage: image, adjustments: currentAdjustments, compareView: view } = useEditorStore.getState();
      const ui = useUIStore.getState();
      if (
        (view === 'off' && !(useEditorStore.getState().showOriginal && referencePath)) ||
        !image?.isReady ||
        ui.activeView !== 'editor' ||
        ui.activePanel === Panel.Crop ||
        isProgramView()
      )
        return;

      const originalAdjustments = originalComparisonAdjustments(currentAdjustments);
      const { useWgpuRenderer, hdrDisplay, gainMapMode, displayColorMode, displayIccProfile, wideGamutPreview } =
        useSettingsStore.getState().appSettings ?? {};
      const key = JSON.stringify([
        image.path,
        image.loadGeneration,
        referencePath ? null : targetRes,
        referencePath,
        useWgpuRenderer,
        hdrDisplay,
        gainMapMode,
        displayColorMode,
        displayIccProfile,
        wideGamutPreview,
        useEditorStore.getState().displayRevision,
        originalAdjustments,
      ]);
      if (key === originalRequestKeyRef.current) return;
      originalRequestKeyRef.current = key;

      const { payload, markSent } = prepareAdjustmentsPayload(originalAdjustments);
      try {
        const buffer: ArrayBuffer = referencePath
          ? await invoke<Adjustments>(Invokes.ReadCompareAdjustments, { path: referencePath }).then(
              (referenceAdjustments) =>
                invoke<ArrayBuffer>(Invokes.GeneratePreviewForPath, {
                  path: referencePath,
                  jsAdjustments: referenceAdjustments,
                  readOnly: true,
                }),
            )
          : await invoke(Invokes.ApplyAdjustments, {
              jsAdjustments: payload,
              imagePath: image.path,
              loadGeneration: image.loadGeneration,
              original: true,
              isInteractive: false,
              targetResolution: targetRes || null,
              roi: null,
              requestAnalytics: false,
              computeWaveform: false,
              activeWaveformChannel: null,
            });
        if (!referencePath) markSent();

        const current = useEditorStore.getState().selectedImage;
        if (
          current?.path !== image.path ||
          current?.loadGeneration !== image.loadGeneration ||
          key !== originalRequestKeyRef.current ||
          !buffer ||
          buffer.byteLength === 0
        )
          return;

        const url = isWgpuRender(buffer) ? null : URL.createObjectURL(new Blob([buffer], { type: 'image/jpeg' }));
        setEditor((state) => {
          releasePreviewUrl(state.originalPreview?.url);
          return { originalPreview: { path: image.path, sourcePath: referencePath ?? image.path, url } };
        });
      } catch {
        const current = useEditorStore.getState().selectedImage;
        if (
          key === originalRequestKeyRef.current &&
          current?.path === image.path &&
          current?.loadGeneration === image.loadGeneration
        ) {
          originalRequestKeyRef.current = null;
          if (referencePath)
            setEditor({ originalPreview: { path: image.path, sourcePath: referencePath, url: null, error: true } });
        }
      }
    },
    [setEditor, referencePath],
  );

  const executeApplyAdjustments = useCallback(
    async (currentAdjustments: Adjustments, dragging: boolean = false, targetRes?: number) => {
      const currentPath = selectedImage?.path;
      const loadGeneration = selectedImage?.loadGeneration;
      if (!currentPath || loadGeneration === undefined) return;
      const isCurrentSource = () => {
        const selected = useEditorStore.getState().selectedImage;
        return selected?.path === currentPath && selected.loadGeneration === loadGeneration;
      };

      const suppressOverlay = !!useEditorStore.getState().clippingPreview && currentAdjustments.showClipping;
      const { payload, markSent } = prepareAdjustmentsPayload(
        suppressOverlay ? { ...currentAdjustments, showClipping: false } : currentAdjustments,
      );

      const jobId = ++previewJobIdRef.current;
      const roi = calculateROI();
      const shown = useEditorStore.getState().influence;
      const proof = useEditorStore.getState().softProof;
      const isCurrentProof = () => proof === useEditorStore.getState().softProof;
      const weighedBy = shown
        ? null
        : scopeMaskFor(useEditorStore.getState(), usableActivePanel(useUIStore.getState()));

      try {
        const request = invoke<ArrayBuffer>(Invokes.ApplyAdjustments, {
          imagePath: currentPath,
          loadGeneration,
          jsAdjustments: payload,
          original: false,
          isInteractive: dragging,
          targetResolution: targetRes || null,
          roi: roi || null,
          requestAnalytics: !shown,
          computeWaveform: !!isWaveformVisible && !shown,
          activeWaveformChannel: activeWaveformChannelRef.current || null,
          influence: shown ? { kind: shown.kind, index: shown.index } : null,
          softProof: proof,
          scopeMask: weighedBy,
        });
        if (!dragging && !shown) renderOriginal(targetRes);
        const buffer = await request;

        if (!isCurrentSource() || !isCurrentProof() || !buffer?.byteLength) return;
        markSent();
        if (proof && useEditorStore.getState().softProofError) setEditor({ softProofError: null });

        if (buffer && buffer.byteLength > 0 && jobId >= latestRenderedJobIdRef.current) {
          latestRenderedJobIdRef.current = jobId;

          if (isWgpuRender(buffer)) {
            setEditor((state) => {
              if (state.interactivePatch && state.interactivePatch.url) URL.revokeObjectURL(state.interactivePatch.url);
              return {
                interactivePatch: null,
                previewShowsInfluence: !!shown,
                ...(!shown && {
                  previewRenderVersion: state.previewRenderVersion + 1,
                  lastRenderedAdjustments: currentAdjustments,
                }),
              };
            });
            return;
          }

          if (dragging) {
            const view = new DataView(buffer);
            const patchX = view.getUint32(0, true);
            const patchY = view.getUint32(4, true);
            const patchW = view.getUint32(8, true);
            const patchH = view.getUint32(12, true);
            const fullW = view.getUint32(16, true);
            const fullH = view.getUint32(20, true);

            const imageBuffer = buffer.slice(24);
            const blob = new Blob([imageBuffer], { type: 'image/jpeg' });
            const url = URL.createObjectURL(blob);

            setEditor((state) => {
              const prevPatchUrl = state.interactivePatch?.url;
              if (prevPatchUrl) setTimeout(() => URL.revokeObjectURL(prevPatchUrl), 100);
              return {
                previewShowsInfluence: !!shown,
                interactivePatch: {
                  url,
                  normX: patchX / fullW,
                  normY: patchY / fullH,
                  normW: patchW / fullW,
                  normH: patchH / fullH,
                },
              };
            });
          } else {
            const blob = new Blob([buffer], { type: 'image/jpeg' });
            const url = URL.createObjectURL(blob);

            if (!isCurrentSource() || jobId < latestRenderedJobIdRef.current) {
              URL.revokeObjectURL(url);
              return;
            }

            setEditor((state) => {
              releasePreviewUrl(state.finalPreviewUrl);
              return {
                finalPreviewUrl: url,
                previewShowsInfluence: !!shown,
                ...(!shown && {
                  previewRenderVersion: state.previewRenderVersion + 1,
                  lastRenderedAdjustments: currentAdjustments,
                }),
              };
            });

            setEditor((state) => {
              const prevPatchUrl = state.interactivePatch?.url;
              if (prevPatchUrl) {
                setTimeout(() => URL.revokeObjectURL(prevPatchUrl), 500);
              }
              return { interactivePatch: null };
            });
          }
        }
      } catch (err) {
        if (!isCurrentSource()) return;
        if (proof && isCurrentProof() && err !== 'Superseded or worker failed')
          setEditor({ softProofError: String(err) });
        if (err !== 'Superseded or worker failed') {
          console.error('Failed to apply adjustments:', err);
        }
        if (!dragging) {
          setEditor((state) => {
            if (state.interactivePatch && state.interactivePatch.url) URL.revokeObjectURL(state.interactivePatch.url);
            return { interactivePatch: null };
          });
        }
      }
    },
    [
      selectedImage?.path,
      selectedImage?.loadGeneration,
      calculateROI,
      isWaveformVisible,
      setEditor,
      previewJobIdRef,
      latestRenderedJobIdRef,
      renderOriginal,
    ],
  );

  const flushPipeline = useCallback(() => {
    if (inFlightCountRef.current >= 3) return;
    if (!pendingApplyRef.current) return;

    const { adjustments, targetRes } = pendingApplyRef.current;
    pendingApplyRef.current = null;

    inFlightCountRef.current += 1;

    executeApplyAdjustments(adjustments, true, targetRes).finally(() => {
      inFlightCountRef.current -= 1;
      if (pendingApplyRef.current) {
        requestAnimationFrame(() => flushPipeline());
      }
    });
  }, [executeApplyAdjustments]);

  const applyAdjustments = useCallback(
    (currentAdjustments: Adjustments, dragging: boolean = false, targetRes?: number) => {
      if (!selectedImage?.isReady || routeProgramRender() || editorFramePending()) return;

      if (dragging) {
        pendingApplyRef.current = { adjustments: currentAdjustments, targetRes };
        flushPipeline();
      } else {
        pendingApplyRef.current = null;
        executeApplyAdjustments(currentAdjustments, false, targetRes);
      }
    },
    [selectedImage?.isReady, flushPipeline, executeApplyAdjustments],
  );

  const throttledUncroppedPreview = useMemo(
    () =>
      throttle(
        (source: PreviewSource, adj: Adjustments, targetResolution: number) => {
          const stillCurrent = () => isReadySource(useEditorStore.getState().selectedImage, source);
          if (!stillCurrent() || editorFramePending()) return;
          const jobId = ++uncroppedJobIdRef.current;
          const { payload, markSent } = prepareAdjustmentsPayload(adj);
          const proof = useEditorStore.getState().softProof;
          invoke<ArrayBuffer>(Invokes.GenerateUncroppedPreview, {
            imagePath: source.path,
            loadGeneration: source.loadGeneration,
            jsAdjustments: payload,
            targetResolution,
            softProof: proof,
          })
            .then(async (buffer) => {
              if (!stillCurrent() || !buffer?.byteLength) return;
              markSent();
              const url = URL.createObjectURL(new Blob([buffer], { type: 'image/jpeg' }));
              const image = new Image();
              image.src = url;
              await image.decode().catch(() => {});
              if (
                jobId < latestUncroppedJobIdRef.current ||
                proof !== useEditorStore.getState().softProof ||
                !stillCurrent()
              ) {
                URL.revokeObjectURL(url);
                return;
              }
              latestUncroppedJobIdRef.current = jobId;
              useEditorStore.getState().setEditor((state) => {
                releasePreviewUrl(state.uncroppedAdjustedPreviewUrl);
                return { uncroppedAdjustedPreviewUrl: url };
              });
            })
            .catch(console.error);
        },
        30,
        { leading: true, trailing: true },
      ),
    [],
  );

  useEffect(() => () => throttledUncroppedPreview.cancel(), [throttledUncroppedPreview]);

  const fittedDisplayMax = useMemo(() => {
    if (!selectedImage?.width || !selectedImage?.height) return 0;
    const isSwapped = (adjustments.orientationSteps || 0) % 2 === 1;
    const width = adjustments.crop ? adjustments.crop.width : isSwapped ? selectedImage.height : selectedImage.width;
    const height = adjustments.crop ? adjustments.crop.height : isSwapped ? selectedImage.width : selectedImage.height;
    const containerWidth = baseRenderSize.containerWidth || window.innerWidth;
    const containerHeight = baseRenderSize.containerHeight || window.innerHeight;
    if (!width || !height || !containerWidth || !containerHeight) return 0;
    return Math.max(width, height) * Math.min(containerWidth / width, containerHeight / height);
  }, [
    selectedImage?.width,
    selectedImage?.height,
    adjustments.crop,
    adjustments.orientationSteps,
    baseRenderSize.containerWidth,
    baseRenderSize.containerHeight,
  ]);

  const calculateTargetRes = useCallback(
    (
      displayMax = transformWrapperRef.current
        ? fittedDisplayMax * (transformWrapperRef.current.instance.transformState?.scale || 1)
        : Math.max(displaySize.width, displaySize.height) || fittedDisplayMax,
    ) => {
      const dpr = getDevicePixelRatio();
      const upscale = adjustments.aiUpscaleEnabled ? 2 : 1;
      const originalMax =
        originalSize.width > 0 && originalSize.height > 0
          ? Math.max(originalSize.width, originalSize.height) * upscale
          : 0;
      return calculateTargetResolution(
        appSettings,
        displayMax,
        appSettings?.useFullDpiRendering ? dpr : 1,
        originalMax,
      );
    },
    [
      appSettings,
      fittedDisplayMax,
      transformWrapperRef,
      originalSize,
      displaySize.width,
      displaySize.height,
      adjustments.aiUpscaleEnabled,
    ],
  );

  const uncroppedTargetRes = useMemo(() => {
    const { width: baseWidth, containerWidth, containerHeight } = baseRenderSize;
    const isSwapped = (adjustments.orientationSteps || 0) % 2 === 1;
    const width = (isSwapped ? selectedImage?.height : selectedImage?.width) || 0;
    const height = (isSwapped ? selectedImage?.width : selectedImage?.height) || 0;
    if (!width || !height || !baseWidth || !containerWidth || !containerHeight) return calculateTargetRes(0);
    const zoom = displaySize.width / baseWidth;
    const fitScale = Math.min(containerWidth / width, containerHeight / height);
    return calculateTargetRes(Math.max(width, height) * fitScale * zoom);
  }, [
    baseRenderSize,
    adjustments.orientationSteps,
    selectedImage?.width,
    selectedImage?.height,
    displaySize.width,
    calculateTargetRes,
  ]);

  useEffect(() => {
    const path = selectedImage?.path;
    const loadGeneration = selectedImage?.loadGeneration;
    if (
      activeView !== 'editor' ||
      activePanel !== Panel.Crop ||
      !selectedImage?.isReady ||
      !path ||
      loadGeneration === undefined
    ) {
      lastUncroppedRequestRef.current = null;
      return;
    }
    if (editorFramePending()) return;
    const previous = lastUncroppedRequestRef.current;
    const last = previous?.path === path && previous.loadGeneration === loadGeneration ? previous : null;
    const res = Math.max(uncroppedTargetRes, last?.res ?? 0);
    if (
      last &&
      last.res === res &&
      last.revision === displayRevision &&
      last.proof === softProof &&
      isSameIgnoringCrop(last.adjustments, adjustments)
    )
      return;
    lastUncroppedRequestRef.current = {
      path,
      loadGeneration,
      adjustments,
      res,
      revision: displayRevision,
      proof: softProof,
    };
    throttledUncroppedPreview({ path, loadGeneration }, adjustments, res);
  }, [
    activeView,
    adjustments,
    activePanel,
    selectedImage?.path,
    selectedImage?.isReady,
    selectedImage?.loadGeneration,
    uncroppedTargetRes,
    throttledUncroppedPreview,
    displayRevision,
    softProof,
  ]);

  const refreshDecodedSource = useEffectEvent(() => {
    const source = pendingDecodedSourceRef.current;
    if (!source) return;

    const editor = useEditorStore.getState();
    const liveImage = editor.selectedImage;
    if (
      liveImage?.path !== source.path ||
      (liveImage.loadGeneration !== undefined && liveImage.loadGeneration !== source.loadGeneration)
    ) {
      pendingDecodedSourceRef.current = null;
      return;
    }
    if (!isReadySource(liveImage, source) || !isReadySource(selectedImage, source)) return;

    pendingDecodedSourceRef.current = null;
    const targetRes = calculateTargetRes();
    currentResRef.current = targetRes;
    const renderAdjustments = editor.previewOverride ?? editor.adjustments;
    applyAdjustments(renderAdjustments, false, targetRes);
    const ui = useUIStore.getState();
    if (ui.activeView === 'editor' && ui.activePanel === Panel.Crop) {
      throttledUncroppedPreview(source, renderAdjustments, uncroppedTargetRes);
    }
  });

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    listen<PreviewSource>('decoded-source-ready', ({ payload }) => {
      if (!active || !payload) return;
      const liveImage = useEditorStore.getState().selectedImage;
      if (
        liveImage?.path !== payload.path ||
        (liveImage.loadGeneration !== undefined && liveImage.loadGeneration !== payload.loadGeneration)
      )
        return;
      const pending = pendingDecodedSourceRef.current;
      if (pending?.path === payload.path && pending.loadGeneration > payload.loadGeneration) return;
      pendingDecodedSourceRef.current = payload;
      refreshDecodedSource();
    }).then((stop) => {
      if (active) unlisten = stop;
      else stop();
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    refreshDecodedSource();
  }, [selectedImage]);

  const requestHiFiZoom = useMemo(
    () =>
      debounce((targetRes: number) => {
        if (Number.isFinite(currentResRef.current) && targetRes !== currentResRef.current && !isVideoPlaying()) {
          currentResRef.current = targetRes;
          const { adjustments, previewOverride } = useEditorStore.getState();
          const renderAdjustments = previewOverride ?? adjustments;
          applyAdjustments(renderAdjustments, false, targetRes);
        }
      }, 50),
    [applyAdjustments, currentResRef],
  );

  useEffect(() => {
    const editor = useEditorStore.getState();
    if (isViewerOpen && editor.selectedImage?.isReady) {
      applyAdjustments(editor.previewOverride ?? editor.adjustments, false, currentResRef.current);
    }
  }, [isViewerOpen, applyAdjustments, currentResRef]);

  useEffect(() => {
    if (activeView === 'editor' && selectedImage?.isReady && displaySize.width > 0 && !isSliderDragging) {
      let baseRes = calculateTargetRes();
      if (originalSize.width > 0 && originalSize.height > 0) {
        const maxRes = Math.max(originalSize.width, originalSize.height);
        if (baseRes > maxRes) baseRes = maxRes;
      }
      const finalRes = Math.round(baseRes);

      if (Number.isFinite(currentResRef.current) && finalRes !== currentResRef.current) {
        requestHiFiZoom(finalRes);
      }
    }
    return () => {
      requestHiFiZoom.cancel();
    };
  }, [
    activeView,
    displaySize.width,
    displaySize.height,
    calculateTargetRes,
    selectedImage?.isReady,
    isSliderDragging,
    requestHiFiZoom,
    originalSize,
  ]);

  const isComparing = compareView !== 'off' || (showOriginal && !!referencePath);

  useEffect(() => {
    if (isComparing && currentResRef.current > 0) renderOriginal(currentResRef.current);
  }, [
    isComparing,
    activeView,
    activePanel,
    selectedImage?.path,
    selectedImage?.isReady,
    selectedImage?.loadGeneration,
    renderOriginal,
    currentResRef,
  ]);

  useEffect(() => {
    if (!isComparing) return;
    return () => {
      originalRequestKeyRef.current = null;
      setEditor((state) => {
        releasePreviewUrl(state.originalPreview?.url);
        return { originalPreview: null };
      });
      invoke(Invokes.ReleaseOriginalPreview).catch(console.error);
    };
  }, [isComparing, setEditor]);

  useEffect(() => {
    if (!selectedImage?.isReady) {
      prevAdjustmentsRef.current = null;
      return;
    }
    if (prevAdjustmentsRef.current?.path !== selectedImage.path) {
      prevAdjustmentsRef.current = { path: selectedImage.path, adjustments };
    }

    if (dragIdleTimer.current) clearTimeout(dragIdleTimer.current);

    const targetRes = calculateTargetRes();
    const renderAdjustments = previewOverride ?? adjustments;

    if (activeView !== 'editor') {
      if (isSliderDragging) return;
    }

    const isPlaying = isVideoPlaying();
    const last = prevAdjustmentsRef.current;
    const onlyClipSettingsChanged =
      !!last &&
      last.path === selectedImage.path &&
      last.adjustments !== adjustments &&
      last.adjustments.video !== adjustments.video &&
      (Object.keys(adjustments) as Array<keyof Adjustments>).every(
        (key) => key === 'video' || last.adjustments[key] === adjustments[key],
      );

    if (isSliderDragging) {
      if (appSettings?.enableLivePreviews !== false && !isPlaying) {
        applyAdjustments(renderAdjustments, true, targetRes);
      }
    } else {
      const render = () => {
        idleRenderAt.current = performance.now();
        currentResRef.current = targetRes;
        if (!isPlaying && !onlyClipSettingsChanged) applyAdjustments(renderAdjustments, false, targetRes);
      };
      const immediate = performance.now() - idleRenderAt.current >= 50;
      if (immediate) render();
      dragIdleTimer.current = setTimeout(() => {
        if (!immediate) render();

        const prev = prevAdjustmentsRef.current;
        if (!prev) return;

        const hasAdjustmentsChanged = prev.adjustments !== adjustments;

        if (hasAdjustmentsChanged && saveVideoLook(selectedImage.path, adjustments)) {
          prevAdjustmentsRef.current = { path: selectedImage.path, adjustments };
          return;
        }

        if (hasAdjustmentsChanged) {
          debouncedSave(selectedImage.path, adjustments);
          if (AI_BASE_KEYS.some((key) => prev.adjustments[key] !== adjustments[key])) debouncedSave.flush();
          const isBatchResult = consumeBatchAdjustment(selectedImage.path, adjustments);

          const otherPaths = multiSelectedPaths.filter((p) => p !== selectedImage.path);
          if (!isBatchResult && appSettings?.copyPasteSettings?.autoSync && otherPaths.length > 0) {
            const delta: Partial<Adjustments> = {};
            const includedKeys = appSettings?.copyPasteSettings?.includedAdjustments || COPYABLE_ADJUSTMENT_KEYS;
            for (const key of Object.keys(adjustments) as Array<keyof Adjustments>) {
              if (includedKeys.includes(key as string)) {
                if (JSON.stringify(adjustments[key]) !== JSON.stringify(prev.adjustments[key])) {
                  delta[key] = adjustments[key];
                }
              }
            }
            if (
              includedKeys.includes('lensCorrectionMode') &&
              adjustments.cameraLensCorrectionVersion !== prev.adjustments.cameraLensCorrectionVersion
            ) {
              delta.lensCorrectionMode = adjustments.lensCorrectionMode;
            }
            includeWhiteBalanceOffsets(adjustments, delta, includedKeys);
            if (Object.keys(delta).length > 0) {
              otherPaths.forEach((p) => globalImageCache.delete(p));
              invoke<{ failed?: Array<{ path: string; error: string }> } | undefined>(Invokes.ApplyAdjustmentsToPaths, {
                paths: otherPaths,
                adjustments: copyLensPolicyVersion(adjustments, delta),
              })
                .then((result) => {
                  if (result?.failed?.length) {
                    console.error('Failed to apply adjustments to multi-selection:', result.failed);
                  }
                })
                .catch((err) => {
                  console.error('Failed to apply adjustments to multi-selection:', err);
                });
            }
          }

          prevAdjustmentsRef.current = { path: selectedImage.path, adjustments };
        }
      }, 50);
    }

    return () => {
      if (dragIdleTimer.current) clearTimeout(dragIdleTimer.current);
    };
  }, [
    activeView,
    adjustments,
    previewOverride,
    selectedImage?.path,
    selectedImage?.isReady,
    selectedImage?.loadGeneration,
    isSliderDragging,
    multiSelectedPaths,
    appSettings?.enableLivePreviews,
    appSettings?.enableBaselineExposure,
    appSettings?.baselineExposure,
    appSettings?.compensateHighlightPreservation,
    appSettings?.hdrDisplay,
    appSettings?.gainMapMode,
    appSettings?.displayColorMode,
    appSettings?.displayIccProfile,
    appSettings?.wideGamutPreview,
    appSettings?.copyPasteSettings?.includedAdjustments,
    appSettings?.copyPasteSettings?.autoSync,
    isWaveformVisible,
    displayRevision,
    influence,
    softProof,
    suppressShowClipping,
    scopeMask,
  ]);

  return {
    applyAdjustments,
    executeApplyAdjustments,
  };
}
