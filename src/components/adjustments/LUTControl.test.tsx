// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import LUTControl from './LUTControl';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('shows the swatches with the look of the photo and the way its strong colours fit', async () => {
  resetTauriMock();
  const requests: Array<Record<string, unknown>> = [];
  mockCommand('list_luts', () => [{ path: '/film.cube', name: 'Film', isBuiltIn: false }]);
  mockCommand('generate_lut_previews', (args) => void requests.push(args!.jsAdjustments as Record<string, unknown>));
  const look = { cameraMatch: false, cameraProfile: { name: 'Camera Standard', digest: 'a' }, cameraProfileAmount: 60 };
  useEditorStore.setState({
    selectedImage: { path: '/a.raw', isReady: true } as SelectedImage,
    adjustments: { ...INITIAL_ADJUSTMENTS, ...look, colorFitVersion: 1 },
  });
  const box = document.createElement('div');
  const none = () => {};
  await act(async () =>
    createRoot(box).render(
      createElement(LUTControl, {
        lutPath: null,
        lutName: null,
        lutIntensity: 100,
        onLutSelect: none,
        onIntensityChange: none,
        onClear: none,
      } as unknown as Parameters<typeof LUTControl>[0]),
    ),
  );
  await act(async () => box.querySelector('button')!.click());
  expect(requests.at(-1)).toMatchObject({ ...look, colorFitVersion: 1 });
  await act(async () =>
    useEditorStore.setState(({ adjustments }) => ({ adjustments: { ...adjustments, colorFitVersion: 0 } })),
  );
  expect(requests.at(-1)).toMatchObject({ colorFitVersion: 0 });
  expect(requests).toHaveLength(2);
});
