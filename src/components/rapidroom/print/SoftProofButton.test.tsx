// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../../store/useEditorStore';
import { globalImageCache } from '../../../utils/ImageLRUCache';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { setSoftProof } from './SoftProofButton';

const initial = useEditorStore.getState();
const proof = { profilePath: '/paper.icc', intent: 'relative' as const, blackPointCompensation: true };

afterEach(() => {
  globalImageCache.clear();
  useEditorStore.setState(initial, true);
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('switching the soft proof', () => {
  it.each([false, true])(
    'drops frames of the other mode and releases only URLs the photo cache does not own (protected=%s)',
    (protectedFrame) => {
      vi.useFakeTimers();
      const revoke = vi.fn();
      vi.stubGlobal('URL', Object.assign(class {}, { revokeObjectURL: revoke }));
      const image = {
        path: '/photo.arw',
        width: 640,
        height: 480,
        exif: null,
        isRaw: true,
        isReady: true,
        thumbnailUrl: '',
      };
      if (protectedFrame)
        globalImageCache.set(image.path, {
          adjustments: INITIAL_ADJUSTMENTS,
          histogram: null,
          waveform: null,
          finalPreviewUrl: 'blob:frame',
          uncroppedPreviewUrl: 'blob:crop',
          selectedImage: image,
          originalSize: { width: 640, height: 480 },
        });
      useEditorStore.setState({
        softProof: proof,
        softProofError: 'stale error',
        finalPreviewUrl: 'blob:frame',
        uncroppedAdjustedPreviewUrl: 'blob:crop',
        interactivePatch: { url: 'blob:patch', normX: 0, normY: 0, normW: 1, normH: 1 },
      });

      setSoftProof(null);

      const state = useEditorStore.getState();
      expect(state.softProof).toBeNull();
      expect(state.softProofError).toBeNull();
      expect(state.finalPreviewUrl).toBeNull();
      expect(state.uncroppedAdjustedPreviewUrl).toBeNull();
      expect(state.interactivePatch).toBeNull();
      vi.advanceTimersByTime(1000);
      const released = revoke.mock.calls.map((call) => call[0]);
      expect(released).toContain('blob:patch');
      expect(released.includes('blob:frame')).toBe(!protectedFrame);
      expect(released.includes('blob:crop')).toBe(!protectedFrame);
    },
  );

  it('ignores a no-op switch', () => {
    useEditorStore.setState({ softProof: proof, finalPreviewUrl: 'blob:keep' });
    setSoftProof(proof);
    expect(useEditorStore.getState().finalPreviewUrl).toBe('blob:keep');
  });
});
