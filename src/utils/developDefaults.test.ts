import { afterEach, describe, expect, it } from 'vitest';
import { useEditorStore } from '../store/useEditorStore';
import { adjustmentsFromMetadata, captureOpenImage } from './developDefaults';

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

// #395: the backend writes Remove CA on into fresh RAW recipes; older recipes have no key.
describe('Remove CA on open', () => {
  it('keeps the fresh RAW default on and leaves saved recipes as they were', () => {
    expect(adjustmentsFromMetadata({ baselineExposure: true, autoLateralCa: true }).autoLateralCa).toBe(true);
    expect(adjustmentsFromMetadata({ baselineExposure: true, exposure: 0.3 }).autoLateralCa).toBe(false);
    expect(adjustmentsFromMetadata({ autoLateralCa: false }).autoLateralCa).toBe(false);
    expect(adjustmentsFromMetadata(null).autoLateralCa).toBe(false);
  });
});
