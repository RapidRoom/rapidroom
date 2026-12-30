// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../../store/useEditorStore';
import { globalImageCache } from '../../../utils/ImageLRUCache';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { mockCommand } from '../../../test/tauriMock';
import { Invokes } from '../../../types/invokes';
import SoftProofButton, { setSoftProof } from './SoftProofButton';

vi.mock('@tauri-apps/plugin-dialog', () => ({ open: async () => '/paper.icc' }));
vi.mock('../../../hooks/useOsPlatform', () => ({ useOsPlatform: () => 'linux' }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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

it('still offers the last chosen profile once the menu is opened anew', async () => {
  mockCommand(Invokes.ValidatePrintProfile, () => undefined);
  const host = document.createElement('div');
  document.body.append(host);
  const press = async (text: string) => {
    const buttons = [...host.querySelectorAll('button')];
    const button = buttons.find((b) => [b.textContent, b.getAttribute('aria-label')].some((s) => s?.includes(text)));
    await act(async () => button!.click());
  };
  const openMenu = async () => {
    const root = createRoot(host);
    await act(async () => root.render(<SoftProofButton onKeyDown={() => {}} />));
    await press('printProof.title');
    return root;
  };
  const toggle = () => host.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  const first = await openMenu();
  expect(toggle().disabled).toBe(true);
  await press('printProof.chooseProfile');
  await act(async () => first.unmount());
  const second = await openMenu();
  expect(toggle().disabled).toBe(false);
  await act(async () => second.unmount());
  host.remove();
});
