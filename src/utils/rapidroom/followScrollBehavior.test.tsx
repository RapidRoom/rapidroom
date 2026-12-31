// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import CullingView from '../../components/panel/library/CullingView';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { ImageFile } from '../../types/library';
import { ThumbnailAspectRatio } from '../../types/settings';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../../hooks/useCullingPreviewPrefetch', () => ({ useCullingPreviewPrefetch: () => ({}) }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialSettings = useSettingsStore.getState();

const images: ImageFile[] = Array.from({ length: 12 }, (_, i) => ({
  path: `/photos/DSC${String(i).padStart(4, '0')}.ARW`,
  is_raw: true,
  modified: 0,
  is_edited: false,
  rating: 0,
  flag: null,
  tags: [],
  exif: null,
  is_virtual_copy: false,
  is_video: false,
  is_cloud_placeholder: false,
  group_id: null,
}));

let root: Root;
let host: HTMLDivElement;
let scrollCalls: ScrollToOptions[];
let originalScrollTo: typeof HTMLElement.prototype.scrollTo;

beforeEach(() => {
  scrollCalls = [];
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(400);
  originalScrollTo = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollTo = function (this: HTMLElement, optionsOrX?: ScrollToOptions | number, y?: number) {
    const opts: ScrollToOptions = typeof optionsOrX === 'number' ? { left: optionsOrX, top: y } : (optionsOrX ?? {});
    scrollCalls.push(opts);
    if (typeof opts.top === 'number') {
      this.scrollTop = opts.top;
    }
  } as typeof HTMLElement.prototype.scrollTo;

  useSettingsStore.setState(initialSettings, true);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  HTMLElement.prototype.scrollTo = originalScrollTo;
  useSettingsStore.setState(initialSettings, true);
  vi.restoreAllMocks();
});

async function renderCulling(activePath: string) {
  await act(async () =>
    root.render(
      <CullingView
        imageList={images}
        multiSelectedPaths={[]}
        activePath={activePath}
        imageRatings={{}}
        thumbnailAspectRatio={ThumbnailAspectRatio.Contain}
        onImageClick={vi.fn()}
        onContextMenu={vi.fn()}
        onImageDoubleClick={vi.fn()}
        onRequestThumbnails={vi.fn()}
      />,
    ),
  );
}

describe('CullingView navigation follow-scroll behavior', () => {
  it('uses instant scrolling on Linux for both forward and backward navigation', async () => {
    useSettingsStore.setState({ osPlatform: 'linux' });
    await renderCulling(images[0].path);
    scrollCalls.length = 0;

    await renderCulling(images[10].path);
    await renderCulling(images[1].path);

    expect(scrollCalls.map((call) => call.behavior)).toEqual(['instant', 'instant']);
  });

  it.each([
    ['macos', 'macos'],
    ['windows', 'windows'],
    ['unknown', ''],
  ])('keeps smooth scrolling on %s during navigation', async (_label, osPlatform) => {
    useSettingsStore.setState({ osPlatform });
    await renderCulling(images[0].path);
    scrollCalls.length = 0;

    await renderCulling(images[10].path);
    await renderCulling(images[1].path);

    expect(scrollCalls.map((call) => call.behavior)).toEqual(['smooth', 'smooth']);
  });

  it('jumps without animation when the desktop asks for reduced motion', async () => {
    useSettingsStore.setState({ osPlatform: 'macos' });
    vi.stubGlobal('matchMedia', (query: string) => ({ matches: query === '(prefers-reduced-motion: reduce)' }));
    await renderCulling(images[0].path);
    scrollCalls.length = 0;

    await renderCulling(images[10].path);

    expect(scrollCalls.map((call) => call.behavior)).toEqual(['instant']);
    vi.unstubAllGlobals();
  });
});
