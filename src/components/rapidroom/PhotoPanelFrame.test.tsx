// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import PhotoPanelFrame from './PhotoPanelFrame';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initial = useEditorStore.getState();
afterEach(() => {
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  useEditorStore.setState(initial, true);
});

it("takes no change until the photo's own values have loaded, and says so", () => {
  const info = vi.spyOn(toast, 'info').mockImplementation(() => 'info');
  const changed = vi.fn();
  const pressed = vi.fn();
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  act(() =>
    root.render(
      <PhotoPanelFrame>
        <input onPointerDown={changed} onClick={changed} onWheel={changed} onKeyDown={changed} />
        <button onKeyDown={pressed} />
      </PhotoPanelFrame>,
    ),
  );
  const use = () =>
    act(() => {
      const events = [new MouseEvent('pointerdown'), new MouseEvent('click'), new WheelEvent('wheel')];
      for (const event of [...events, new KeyboardEvent('keydown', { key: '5' })])
        host
          .querySelector('input')!
          .dispatchEvent(new (event.constructor as typeof Event)(event.type, { bubbles: true }));
      host.querySelector('button')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    });
  const show = (loaded: string) =>
    act(() => {
      useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, loaded);
      useEditorStore.setState({ selectedImage: { path: '/p/B.ARW', isReady: false } as SelectedImage });
    });

  show('/p/A.ARW');
  use();
  expect(changed).not.toHaveBeenCalled();
  expect(info).toHaveBeenCalled();
  expect(pressed).toHaveBeenCalledTimes(1);
  expect(host.firstElementChild?.getAttribute('aria-busy')).toBe('true');

  show('/p/B.ARW');
  use();
  expect(changed).toHaveBeenCalledTimes(4);
  expect(host.firstElementChild?.getAttribute('aria-busy')).toBe('false');
  act(() => root.unmount());
  host.remove();
});
