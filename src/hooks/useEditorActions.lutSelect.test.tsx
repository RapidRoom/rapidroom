// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';
import { mockCommand } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS } from '../utils/adjustments';
import { useEditorStore } from '../store/useEditorStore';
import { useEditorActions } from './useEditorActions';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
afterEach(() => useEditorStore.setState(initialEditorState, true));

const open = (path: string) =>
  useEditorStore.setState({
    selectedImage: { path, isReady: true, exif: {} } as NonNullable<typeof initialEditorState.selectedImage>,
  });

describe('handleLutSelect', () => {
  it('does not put the LUT on a different photo that was opened while it loaded', async () => {
    let finish!: (value: { size: number }) => void;
    mockCommand('load_and_parse_lut', () => new Promise((resolve) => (finish = resolve)));
    let actions!: ReturnType<typeof useEditorActions>;
    const Harness = () => {
      actions = useEditorActions();
      return null;
    };
    const root = createRoot(document.createElement('div'));
    await act(async () => root.render(createElement(Harness)));

    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    open('/a.raw');
    let selecting!: Promise<void>;
    await act(async () => {
      selecting = actions.handleLutSelect('/luts/film.cube');
    });
    open('/b.raw');
    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    await act(async () => {
      finish({ size: 33 });
      await selecting;
    });

    expect(useEditorStore.getState().adjustments.lutPath ?? null).toBeNull();
    await act(async () => root.unmount());
  });

  it('applies the LUT when the photo is still the one that was open', async () => {
    mockCommand('load_and_parse_lut', () => ({ size: 33 }));
    let actions!: ReturnType<typeof useEditorActions>;
    const Harness = () => {
      actions = useEditorActions();
      return null;
    };
    const root = createRoot(document.createElement('div'));
    await act(async () => root.render(createElement(Harness)));
    useEditorStore.getState().resetHistory({ ...INITIAL_ADJUSTMENTS });
    open('/a.raw');
    await act(async () => actions.handleLutSelect('/luts/film.cube'));
    expect(useEditorStore.getState().adjustments.lutPath).toBe('/luts/film.cube');
    await act(async () => root.unmount());
  });
});
