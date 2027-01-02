// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useEditorStore } from '../../../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS } from '../../../../utils/adjustments';
import ControlsPanel from '../ControlsPanel';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const showContextMenu = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue([]) }));
vi.mock('../../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  initReactI18next: { type: '3rdParty', init: () => {} },
}));

it('copies the Details settings after they were reset (mask-only keys have no photo default)', async () => {
  const node = document.createElement('div');
  const root = createRoot(node);
  // What resetting the section leaves behind: every key of the section, unset ones as undefined.
  const adjustments = { ...INITIAL_ADJUSTMENTS, sharpness: 12, aiDenoiseMix: undefined };
  useEditorStore.setState({ selectedImage: { path: '/a.jpg', width: 10, height: 10 } as never, adjustments });
  await act(async () => root.render(<ControlsPanel />));
  const title = [...node.querySelectorAll('*')].findLast(
    (e) => e.textContent === 'editor.adjustments.sections.details',
  )!;
  await act(async () => title.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })));
  const copy = showContextMenu.mock.calls[0]![2].find((option: { label?: string }) => /copy/i.test(option.label ?? ''));
  await act(async () => copy.onClick());
  expect(useEditorStore.getState().copiedSectionAdjustments?.values.sharpness).toBe(12);
  await act(async () => root.unmount());
});

it('copies and pastes the eye of a section along with it (#1340)', async () => {
  const node = document.createElement('div');
  const root = createRoot(node);
  const adjustments = { ...INITIAL_ADJUSTMENTS, vignetteAmount: -30, activeTools: { vignette: false, basic: false } };
  useEditorStore.setState({
    selectedImage: { path: '/a.jpg', width: 10, height: 10, isReady: true } as never,
    adjustments,
  });
  await act(async () => root.render(<ControlsPanel />));
  const choose = async (wanted: RegExp) => {
    const title = [...node.querySelectorAll('*')].findLast(
      (e) => e.textContent === 'editor.adjustments.sections.effects',
    )!;
    await act(async () => title.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })));
    const options = showContextMenu.mock.lastCall![2] as { label?: string; onClick: () => void }[];
    await act(async () => options.find(({ label }) => wanted.test(label ?? ''))!.onClick());
  };
  await choose(/copy/i);
  const other = { ...INITIAL_ADJUSTMENTS, contrast: 5, activeTools: { grain: false, presence: false } };
  await act(async () => useEditorStore.setState({ adjustments: other }));
  await choose(/paste/i);
  const pasted = useEditorStore.getState().adjustments;
  expect(pasted).toMatchObject({ contrast: 5, vignetteAmount: -30 });
  expect(pasted.activeTools).toMatchObject({ vignette: false, grain: true });
  expect(pasted.activeTools).not.toHaveProperty('basic');
  await act(async () => root.unmount());
});
