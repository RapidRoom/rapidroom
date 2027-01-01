// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ReactCrop from 'react-image-crop';
import { CropMaskCover, CropMaskSlider } from './CropMask';
import { cropMaskMenu } from '../../utils/rapidroom/cropMaskMenu';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { AppSettings } from '../../types/settings';
import { invoke } from '../../test/tauriMock';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = useSettingsStore.getState();
let root: Root;
let node: HTMLDivElement;

const open = (settings: Partial<AppSettings>) => {
  useSettingsStore.setState({ appSettings: settings as AppSettings });
  return act(async () =>
    root.render(
      <>
        <div id="crop">
          <CropMaskCover />
        </div>
        <CropMaskSlider />
      </>,
    ),
  );
};
const cover = () => node.querySelector<HTMLElement>('#crop')!.style.getPropertyValue('--crop-mask-opacity');
const range = () => node.querySelector<HTMLInputElement>('input[type="range"]')!;
const press = (key: string) =>
  act(async () => void range().dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })));
const saves = () => invoke.mock.calls.filter(([command]) => command === 'save_settings');

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => vi.runAllTimers());
  await act(async () => root.unmount());
  node.remove();
  vi.useRealTimers();
  useSettingsStore.setState(initial, true);
});

it('starts at half black, as before, and takes a saved value', async () => {
  await open({});
  expect(cover()).toBe('0.5');
  await open({ cropMaskOpacity: 0 });
  expect(cover()).toBe('0');
  await open({ cropMaskOpacity: 100 });
  expect(cover()).toBe('1');
});

it('moves the cover at once and saves once, with the settings of that moment', async () => {
  await open({ language: 'en' });
  await press('ArrowRight');
  await press('ArrowRight');
  await press('ArrowRight');
  const shown = Number(cover());
  expect(shown).toBeGreaterThan(0.5);
  expect(saves()).toHaveLength(0);
  useSettingsStore.setState({ appSettings: { language: 'de' } as AppSettings });
  await act(async () => vi.runAllTimers());
  expect(saves()).toHaveLength(1);
  expect(saves()[0][1]).toEqual({ settings: { language: 'de', cropMaskOpacity: Math.round(shown * 100) } });
  expect(Number(cover())).toBe(shown);
});

it('offers the steps of Lightroom in the menu of the photo', async () => {
  await open({ cropMaskOpacity: 25 });
  const menu = () => cropMaskMenu(((key: string) => key) as never)[0].submenu!;
  expect(menu().map((option) => option.label)).toEqual(['100%', '75%', '50%', '25%', 'settings.view.off']);
  expect(menu().map((option) => !!option.icon)).toEqual([false, false, false, true, false]);
  await act(async () => menu()[4].onClick());
  expect(cover()).toBe('0');
  expect(menu()[4].icon).toBeDefined();
});

it('names the element the crop library draws its cover with', async () => {
  const selector = /^(\S+ > rect) \{/m.exec(readFileSync('src/components/rapidroom/cropMask.css', 'utf8'))![1];
  await act(async () =>
    root.render(
      <ReactCrop crop={{ unit: '%', x: 10, y: 10, width: 50, height: 50 }} onChange={() => {}}>
        <div />
      </ReactCrop>,
    ),
  );
  expect(node.querySelectorAll(selector)).toHaveLength(1);
  expect(node.querySelector(selector)!.getAttribute('fill')).toBe('black');
});
