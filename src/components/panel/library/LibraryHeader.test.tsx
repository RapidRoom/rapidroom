// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../../../utils/aiSearch', () => ({ searchByDescription: vi.fn() }));
vi.mock('../../../hooks/useShortcuts', () => ({ useShortcut: () => ({}) }));

import { searchByDescription } from '../../../utils/aiSearch';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { SearchInput } from './LibraryHeader';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialLibrary = useLibraryStore.getState();
const initialSettings = useSettingsStore.getState();
let root: Root | undefined;
let container: HTMLDivElement | undefined;

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  container?.remove();
  container = undefined;
  useLibraryStore.setState(initialLibrary, true);
  useSettingsStore.setState(initialSettings, true);
});

it('does not erase text entered while an AI search is running', async () => {
  let finish!: (value: boolean) => void;
  const pending = new Promise<boolean>((resolve) => {
    finish = resolve;
  });
  vi.mocked(searchByDescription).mockReturnValueOnce(pending);
  useLibraryStore.setState({ searchCriteria: { tags: [], text: 'dog', mode: 'OR' } });
  useSettingsStore.setState({ appSettings: { enableAiTagging: true } as never });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root?.render(<SearchInput indexingProgress={{ current: 0, total: 0 }} isIndexing={false} />));
  const input = container.querySelector<HTMLInputElement>('input[type="text"]')!;
  const search = container.querySelector<HTMLButtonElement>('button[aria-label="library.aiSearch.button"]')!;
  await act(async () => search.click());
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  await act(async () => {
    setter.call(input, 'cat');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => finish(true));
  expect(useLibraryStore.getState().searchCriteria.text).toBe('cat');
});
