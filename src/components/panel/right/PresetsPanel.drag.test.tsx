// @vitest-environment jsdom
import React, { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import type { DndContextProps } from '@dnd-kit/core';
import type { Preset } from '../../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { useEditorStore } from '../../../store/useEditorStore';
import { useUIStore } from '../../../store/useUIStore';
import { clearPresetHoverPreview } from '../../../utils/presetHoverPreview';
import { debouncedSetHistory } from '../../../hooks/useEditorActions';
import PresetsPanel from './PresetsPanel';

const fixtures = vi.hoisted(() => ({
  presets: [
    { preset: { id: 'warm', name: 'Warm', adjustments: { exposure: 2 } } as Preset },
    { preset: { id: 'cool', name: 'Cool', adjustments: { exposure: -2 } } as Preset },
  ],
  isLoading: false,
  dnd: { props: null as DndContextProps | null },
}));
vi.mock('@dnd-kit/core', async (importOriginal) => {
  const original = await importOriginal<typeof import('@dnd-kit/core')>();
  return {
    ...original,
    DndContext: (props: DndContextProps) => {
      fixtures.dnd.props = props;
      return <original.DndContext {...props} />;
    },
  };
});
vi.mock('../../../hooks/usePresets', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../../hooks/usePresets')>()),
  usePresets: () => fixtures,
}));
vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (k: string) => k }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement | undefined;
afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
  clearPresetHoverPreview();
  debouncedSetHistory.cancel();
});

const renderPanel = async () => {
  useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
  useEditorStore.setState({
    selectedImage: { path: '/review.raw', isReady: true, exif: {} } as NonNullable<
      ReturnType<typeof useEditorStore.getState>['selectedImage']
    >,
    previewOverride: null,
    isSliderDragging: false,
    showOriginal: false,
  });
  useUIStore.setState({ activeView: 'editor', presetCreationRequested: false });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root!.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
  return [...container.querySelectorAll('[role=button]')].find((e) => e.textContent === 'Cool')!;
};

it('tracks the dragged item, so hover previews stay off while dragging', async () => {
  const other = await renderPanel();
  await act(async () => fixtures.dnd.props!.onDragStart!({ active: { id: 'warm' } } as never));
  await act(async () => other.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  expect(useEditorStore.getState().previewOverride).toBeNull();
});

it('lets hover previews work again after a drag is cancelled', async () => {
  const other = await renderPanel();
  await act(async () => fixtures.dnd.props!.onDragStart!({ active: { id: 'warm' } } as never));
  await act(async () => fixtures.dnd.props!.onDragCancel!({ active: { id: 'warm' } } as never));
  await act(async () => other.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 400)));
  expect(useEditorStore.getState().previewOverride).not.toBeNull();
});
