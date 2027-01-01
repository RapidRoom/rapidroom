import { invoke } from '@tauri-apps/api/core';
import { useEditorStore } from '../store/useEditorStore';
import { Invokes } from '../types/invokes';
import type { SubMask } from '../types/masks';
import { Adjustments } from './adjustments';

const CACHED_PREFIX = '__cached__:';
const EFFECT_MAP_KEYS = ['lensBlurDepthMap', 'fogDepthMap', 'motionBlurDepthMap', 'relightNormalMap'] as const;
const MASK_DATA_KEYS = ['mask_data_base64', 'maskDataBase64'];
const MAX_TRACKED_EFFECT_MAPS = 16;

const effectMapIds = new Map<string, number>();
let nextEffectMapId = 1;

const getEffectMapId = (value: string): number => {
  let id = effectMapIds.get(value);
  if (id === undefined) {
    id = nextEffectMapId++;
    effectMapIds.set(value, id);
    if (effectMapIds.size > MAX_TRACKED_EFFECT_MAPS) {
      const oldest = effectMapIds.keys().next().value;
      if (oldest !== undefined) effectMapIds.delete(oldest);
    }
  }
  return id;
};

let sentEpoch = 0;
let cacheResets = 0;
let payloads = 0;
/** The newest payload that carried the data of a patch or a mask. An older one can be answered after it. */
const newestCarrier = new Map<string, number>();

export const forgetSentPatches = () => {
  sentEpoch += 1;
  newestCarrier.clear();
  useEditorStore.getState().patchesSentToBackend.clear();
};

const resettingPatchCache = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
  forgetSentPatches();
  cacheResets += 1;
  try {
    return await invoke<T>(command, args);
  } finally {
    cacheResets -= 1;
    forgetSentPatches();
  }
};

export const loadImage = <T>(path: string) => resettingPatchCache<T>(Invokes.LoadImage, { path });

export const clearSessionCaches = () => resettingPatchCache<void>('clear_session_caches');

export interface AdjustmentsPayload {
  payload: any;
  markSent(): void;
}

const copySubMasks = (subMasks: unknown) => {
  if (!Array.isArray(subMasks)) return subMasks;
  return subMasks.map(({ parameters, ...subMask }) => ({
    ...structuredClone(subMask),
    parameters: parameters && typeof parameters === 'object' ? { ...parameters } : parameters,
  }));
};

export const prepareAdjustmentsPayload = (adjustments: Adjustments): AdjustmentsPayload => {
  const epoch = sentEpoch;
  const { lensBlurDepthMap, fogDepthMap, motionBlurDepthMap, relightNormalMap, aiPatches, masks, ...rest } =
    adjustments;
  const payload: any = structuredClone(rest);
  payload.aiPatches = Array.isArray(aiPatches)
    ? aiPatches.map(({ patchData, subMasks, ...patch }: any) => ({
        ...structuredClone(patch),
        patchData,
        subMasks: copySubMasks(subMasks),
      }))
    : aiPatches;
  payload.masks = Array.isArray(masks)
    ? masks.map(({ subMasks, ...container }) => ({
        ...structuredClone(container),
        subMasks: copySubMasks(subMasks),
      }))
    : masks;

  const { patchesSentToBackend } = useEditorStore.getState();
  const newlySent = new Map<string, unknown>();
  const payloadId = ++payloads;

  const effectMaps: Record<string, unknown> = { lensBlurDepthMap, fogDepthMap, motionBlurDepthMap, relightNormalMap };
  const sentEffectMapIds: Record<string, number> = {};
  for (const key of EFFECT_MAP_KEYS) {
    const value = effectMaps[key];
    if (typeof value === 'string' && value.length > 0) {
      const id = getEffectMapId(value);
      const marker = `effectMap:${id}`;
      if (patchesSentToBackend.has(marker)) {
        payload[key] = `${CACHED_PREFIX}${id}`;
      } else {
        payload[key] = value;
        sentEffectMapIds[key] = id;
        newlySent.set(marker, value);
      }
    } else if (value !== undefined) {
      payload[key] = value;
    }
  }
  if (Object.keys(sentEffectMapIds).length > 0) {
    payload.effectMapIds = sentEffectMapIds;
  }

  const processSubMasks = (subMasks: any[]) => {
    if (!Array.isArray(subMasks)) return;
    subMasks.forEach((sm: any) => {
      if (sm.id && sm.parameters) {
        let maskData = null;

        for (const key of MASK_DATA_KEYS) {
          if (sm.parameters[key] !== undefined && sm.parameters[key] !== null) {
            maskData = sm.parameters[key];
            // Undo and Redo bring back another mask under the same id.
            if (patchesSentToBackend.get(sm.id) === maskData) {
              sm.parameters[key] = null;
            }
          }
        }
        if (maskData && patchesSentToBackend.get(sm.id) !== maskData) {
          patchesSentToBackend.delete(sm.id);
          newlySent.set(sm.id, maskData);
        }
      }
    });
  };

  if (payload.aiPatches && Array.isArray(payload.aiPatches)) {
    payload.aiPatches.forEach((p: any) => {
      if (p.id && p.patchData) {
        if (patchesSentToBackend.get(p.id) === p.patchData) {
          p.patchData = `${CACHED_PREFIX}${p.id}`;
        } else {
          patchesSentToBackend.delete(p.id);
          newlySent.set(p.id, p.patchData);
        }
      }
      if (p.subMasks) processSubMasks(p.subMasks);
    });
  }

  if (payload.masks && Array.isArray(payload.masks)) {
    payload.masks.forEach((container: any) => {
      if (container.subMasks) processSubMasks(container.subMasks);
    });
  }

  newlySent.forEach((_, id) => newestCarrier.set(id, payloadId));

  return {
    payload,
    markSent: () => {
      if (epoch !== sentEpoch || cacheResets > 0) return;
      const sent = useEditorStore.getState().patchesSentToBackend;
      newlySent.forEach((data, id) => {
        if (newestCarrier.get(id) === payloadId) sent.set(id, data);
      });
    },
  };
};

const withoutEmptyData = <T extends { subMasks?: SubMask[] }>(items: T[]) =>
  items?.map((item) => ({
    ...item,
    subMasks: item.subMasks?.map((subMask) => ({
      ...subMask,
      parameters:
        subMask.parameters &&
        Object.fromEntries(
          Object.entries(subMask.parameters).filter(([key, value]) => value !== null || !MASK_DATA_KEYS.includes(key)),
        ),
    })),
  }));

/** The backend fills empty mask data with the newest that it knows for the id. In another recipe that is a wrong mask. */
export const withoutEmptyMaskData = (adjustments: Adjustments): Adjustments => ({
  ...adjustments,
  aiPatches: withoutEmptyData(adjustments.aiPatches),
  masks: withoutEmptyData(adjustments.masks),
});

const COMPARISON_ID = '@comparison';

const underOwnIds = <T extends { id?: string; subMasks?: SubMask[] }>(items: T[] | undefined) =>
  items?.map((item) => ({
    ...item,
    id: item.id && item.id + COMPARISON_ID,
    subMasks: item.subMasks?.map((subMask) => ({ ...subMask, id: subMask.id + COMPARISON_ID })),
  }));

/**
 * For the comparison side. An earlier step can hold other data than the edit under the same mask or patch id, and the
 * backend may render the two in either order. So it is sent whole, under ids of its own.
 */
export const comparisonPayload = (adjustments: Adjustments) => ({
  ...adjustments,
  aiPatches: underOwnIds(adjustments.aiPatches),
  masks: underOwnIds(adjustments.masks),
});

export const samplePreviewArea = async (
  adjustments: Adjustments,
  x: number,
  y: number,
  radius: number,
  hsl: boolean,
) => {
  const { payload, markSent } = prepareAdjustmentsPayload(adjustments);
  const probe = await invoke<ArrayBuffer>(Invokes.SamplePreviewArea, { jsAdjustments: payload, x, y, radius, hsl });
  markSent();
  return new Uint8Array(probe);
};

export const sampleMaskReference = (adjustments: Adjustments, x: number, y: number) =>
  invoke<[number, number, number] | null>(Invokes.SampleMaskReference, {
    jsAdjustments: { ...adjustments, masks: [] },
    x,
    y,
  }).catch(() => null);
