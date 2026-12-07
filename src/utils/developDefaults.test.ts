import { afterEach, describe, expect, it } from 'vitest';
import { useEditorStore } from '../store/useEditorStore';
import { captureOpenImage } from './developDefaults';

const initialEditorState = useEditorStore.getState();
afterEach(() => useEditorStore.setState(initialEditorState, true));

const open = (path: string | null) =>
  useEditorStore.setState({
    selectedImage: path
      ? ({ path, isReady: true, exif: {} } as NonNullable<typeof initialEditorState.selectedImage>)
      : null,
  });

describe('captureOpenImage', () => {
  it('stays true while the same photo is open and turns false once another one is', () => {
    open('/a.raw');
    const stillOpen = captureOpenImage();
    expect(stillOpen()).toBe(true);
    open('/b.raw');
    expect(stillOpen()).toBe(false);
    open('/a.raw');
    expect(stillOpen()).toBe(true);
    open(null);
    expect(stillOpen()).toBe(false);
  });
});
