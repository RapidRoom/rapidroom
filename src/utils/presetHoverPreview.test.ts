import { afterEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '../test/tauriMock';
import { useEditorStore } from '../store/useEditorStore';
import { INITIAL_ADJUSTMENTS } from './adjustments';
import {
  PRESET_HOVER_INTENT_DELAY_MS,
  PRESET_HOVER_LEAVE_DELAY_MS,
  clearPresetHoverPreview,
  createDelayedHoverPreview,
  showPresetHoverPreview,
} from './presetHoverPreview';

const initialEditorState = useEditorStore.getState();

afterEach(() => {
  clearPresetHoverPreview();
  useEditorStore.setState(initialEditorState, true);
});

describe('preset hover preview', () => {
  it('previews through previewOverride and restores the edit on clear', () => {
    const adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 0.5 };
    const history = useEditorStore.getState().history;
    useEditorStore.setState({ adjustments });

    expect(showPresetHoverPreview({ contrast: 30 })).toBe(true);
    expect(useEditorStore.getState().previewOverride).toMatchObject({ exposure: 0.5, contrast: 30 });
    expect(useEditorStore.getState().adjustments).toBe(adjustments);

    clearPresetHoverPreview();
    expect(useEditorStore.getState().previewOverride).toBeNull();
    expect(useEditorStore.getState().adjustments).toBe(adjustments);
    expect(useEditorStore.getState().history).toBe(history);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('replaces the preview when hovering from one preset to the next', () => {
    showPresetHoverPreview({ contrast: 30 });
    showPresetHoverPreview({ contrast: -20 });
    expect(useEditorStore.getState().previewOverride).toMatchObject({ contrast: -20 });

    clearPresetHoverPreview();
    expect(useEditorStore.getState().previewOverride).toBeNull();
  });

  it('leaves a preview it does not own alone', () => {
    const lutPreview = { ...INITIAL_ADJUSTMENTS, lutPath: '/luts/film.cube' };
    useEditorStore.setState({ previewOverride: lutPreview });

    expect(showPresetHoverPreview({ contrast: 30 })).toBe(false);
    clearPresetHoverPreview();
    expect(useEditorStore.getState().previewOverride).toBe(lutPreview);
  });

  it('does not clear a preview that replaced it, such as the compare view', () => {
    showPresetHoverPreview({ contrast: 30 });
    const original = { ...INITIAL_ADJUSTMENTS };
    useEditorStore.setState({ showOriginal: true, previewOverride: original });

    clearPresetHoverPreview();
    expect(useEditorStore.getState().previewOverride).toBe(original);
  });

  it('does not preview while the original is shown or a slider is dragged', () => {
    useEditorStore.setState({ showOriginal: true });
    expect(showPresetHoverPreview({ contrast: 30 })).toBe(false);

    useEditorStore.setState({ showOriginal: false, isSliderDragging: true });
    expect(showPresetHoverPreview({ contrast: 30 })).toBe(false);
    expect(useEditorStore.getState().previewOverride).toBeNull();
  });

  it('is a no-op after the image changed and navigation reset the preview', () => {
    showPresetHoverPreview({ contrast: 30 });
    useEditorStore.setState({ previewOverride: null });

    clearPresetHoverPreview();
    expect(useEditorStore.getState().previewOverride).toBeNull();
    expect(showPresetHoverPreview({ contrast: 10 })).toBe(true);
  });
});

describe('preset hover-intent delay', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('waits PRESET_HOVER_INTENT_DELAY_MS before starting preview and cancels on leave', () => {
    vi.useFakeTimers();
    const show = vi.fn();
    const delayed = createDelayedHoverPreview<string>({ show });

    delayed.show('warm');
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS - 1);
    expect(show).not.toHaveBeenCalled();

    delayed.leave();
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 2);
    expect(show).toHaveBeenCalledTimes(1);
    expect(show).toHaveBeenLastCalledWith(null);
    show.mockClear();

    delayed.show('cool');
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS);
    expect(show).toHaveBeenCalledTimes(1);
    expect(show).toHaveBeenCalledWith('cool');
  });

  it('only previews the row rested on when sweeping across multiple presets', () => {
    vi.useFakeTimers();
    const show = vi.fn();
    const delayed = createDelayedHoverPreview<string>({ show });

    delayed.show('first');
    vi.advanceTimersByTime(50);
    delayed.leave();
    delayed.show('second');
    vi.advanceTimersByTime(50);
    delayed.leave();
    delayed.show('third');
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS - 1);
    expect(show).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1);
    expect(show).toHaveBeenCalledTimes(1);
    expect(show).toHaveBeenCalledWith('third');
  });

  it('cancels a pending enter when cleared immediately with show(null) or cancel()', () => {
    vi.useFakeTimers();
    const show = vi.fn();
    const delayed = createDelayedHoverPreview<string>({ show });

    delayed.show('first');
    vi.advanceTimersByTime(60);
    delayed.show(null);
    expect(show).toHaveBeenCalledTimes(1);
    expect(show).toHaveBeenCalledWith(null);

    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 2);
    expect(show).toHaveBeenCalledTimes(1);

    delayed.show('second');
    delayed.cancel();
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 2);
    expect(show).toHaveBeenCalledTimes(1);
  });

  it('keeps the previous preview until the next row replaces it, with no clear in between', () => {
    vi.useFakeTimers();
    const show = vi.fn();
    const delayed = createDelayedHoverPreview<string>({ show });

    delayed.show('first');
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS);
    delayed.leave();
    delayed.show('second');
    vi.advanceTimersByTime(PRESET_HOVER_INTENT_DELAY_MS * 3);
    expect(show.mock.calls).toEqual([['first'], ['second']]);

    delayed.leave();
    vi.advanceTimersByTime(PRESET_HOVER_LEAVE_DELAY_MS - 1);
    expect(show).toHaveBeenCalledTimes(2);
    vi.advanceTimersByTime(1);
    expect(show).toHaveBeenLastCalledWith(null);
  });
});
