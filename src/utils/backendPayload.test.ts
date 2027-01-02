import { afterEach, describe, expect, it, vi } from 'vitest';
import { INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import { useEditorStore } from '../store/useEditorStore';
import { withFaceParts } from './maskUtils';
import { forgetSentPatches, prepareAdjustmentsPayload } from './backendPayload';

afterEach(() => {
  vi.restoreAllMocks();
  forgetSentPatches();
});

describe('render payload bitmap handling', () => {
  it('asks for no mask once every part of a face mask is off', () => {
    const withMask = (parameters: unknown) =>
      ({
        ...INITIAL_ADJUSTMENTS,
        masks: [{ id: 'container', subMasks: [{ id: 'face', type: 'ai-face', parameters }] }],
      }) as unknown as Adjustments;
    const skin = { parts: ['faceSkin'], maskDataBase64: 'skin', grow: 5 };
    prepareAdjustmentsPayload(withMask(skin)).markSent();
    const sent = (parameters: unknown) =>
      prepareAdjustmentsPayload(withMask(parameters)).payload.masks[0].subMasks[0].parameters;

    // `null` is "the one you have" to the backend.
    expect(sent(skin)).toEqual({ parts: ['faceSkin'], maskDataBase64: null, grow: 5 });
    expect(sent(withFaceParts(skin, ['hair']))).toEqual({ parts: ['hair'], maskDataBase64: null, grow: 5 });
    expect(sent(withFaceParts(skin, []))).toEqual({ parts: [], grow: 5 });
    expect(skin.maskDataBase64).toBe('skin');
  });

  it('sends each bitmap once without cloning or mutating the source bitmaps', () => {
    const bitmap = 'large-bitmap-payload';
    const patchBitmap = 'large-patch-bitmap';
    const adjustments = {
      ...INITIAL_ADJUSTMENTS,
      masks: [
        {
          id: 'container',
          subMasks: [{ id: 'mask', parameters: { mask_data_base64: bitmap, points: [{ x: 1 }] } }],
        },
      ],
      aiPatches: [
        {
          id: 'patch',
          patchData: patchBitmap,
          subMasks: [{ id: 'patch-mask', parameters: { maskDataBase64: bitmap } }],
        },
      ],
    } as unknown as Adjustments;
    const clone = vi.spyOn(globalThis, 'structuredClone');

    const first = prepareAdjustmentsPayload(adjustments);
    expect(first.payload.masks[0].subMasks[0].parameters.mask_data_base64).toBe(bitmap);
    expect(first.payload.aiPatches[0].patchData).toBe(patchBitmap);
    expect(first.payload.aiPatches[0].subMasks[0].parameters.maskDataBase64).toBe(bitmap);
    first.markSent();

    const second = prepareAdjustmentsPayload(adjustments);
    expect(second.payload.masks[0].subMasks[0].parameters.mask_data_base64).toBeNull();
    expect(second.payload.aiPatches[0].patchData).toBe('__cached__:patch');
    expect(second.payload.aiPatches[0].subMasks[0].parameters.maskDataBase64).toBeNull();
    expect(adjustments.masks?.[0].subMasks?.[0].parameters.mask_data_base64).toBe(bitmap);
    expect(adjustments.aiPatches?.[0].patchData).toBe(patchBitmap);
    expect(
      clone.mock.calls.some(
        ([value]) => JSON.stringify(value).includes(bitmap) || JSON.stringify(value).includes(patchBitmap),
      ),
    ).toBe(false);
  });

  it('sends the mask of an older step again after Undo, and the newer one after Redo', () => {
    const step = (mask: string) =>
      ({
        ...INITIAL_ADJUSTMENTS,
        masks: [{ id: 'container', subMasks: [{ id: 'mask', parameters: { maskDataBase64: mask, maskScale: 1 } }] }],
      }) as unknown as Adjustments;
    const [selected, corrected] = [step('selected'), step('corrected')];
    const render = (adjustments: Adjustments) => {
      const { payload, markSent } = prepareAdjustmentsPayload(adjustments);
      markSent();
      return payload.masks[0].subMasks[0].parameters.maskDataBase64;
    };

    expect(render(selected)).toBe('selected');
    // A stroke's result forgets the mask, so the backend gets the corrected one.
    useEditorStore.getState().patchesSentToBackend.delete('mask');
    expect(render(corrected)).toBe('corrected');
    expect(render(corrected)).toBeNull();
    expect(render(selected)).toBe('selected');
    expect(render(corrected)).toBe('corrected');
  });

  it('knows the mask of the newest request when an older one is answered after it', () => {
    const step = (mask: string) =>
      ({
        ...INITIAL_ADJUSTMENTS,
        masks: [{ id: 'container', subMasks: [{ id: 'mask', parameters: { maskDataBase64: mask } }] }],
      }) as unknown as Adjustments;
    const maskOf = ({ payload }: ReturnType<typeof prepareAdjustmentsPayload>) =>
      payload.masks[0].subMasks[0].parameters.maskDataBase64;
    prepareAdjustmentsPayload(step('corrected')).markSent();
    const overlayAfterUndo = prepareAdjustmentsPayload(step('selected'));
    const renderAfterRedo = prepareAdjustmentsPayload(step('corrected'));
    renderAfterRedo.markSent();
    overlayAfterUndo.markSent();
    expect(maskOf(prepareAdjustmentsPayload(step('selected')))).toBe('selected');
  });
});
