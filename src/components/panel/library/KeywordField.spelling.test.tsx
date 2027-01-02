// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import KeywordField from './KeywordField';
import { useOrganizeStore } from '../../../store/useOrganizeStore';
import { resolveKeyword, type FlatKeyword } from '../../../utils/keywords';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock('react-i18next', () => ({
  initReactI18next: { type: '3rdParty', init: () => {} },
  useTranslation: () => ({ t: (key: string) => key }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
const onSubmit = vi.fn();

beforeEach(() => {
  onSubmit.mockReset();
  root = createRoot(document.body.appendChild(document.createElement('div')));
});

afterEach(() => {
  act(() => root.unmount());
  document.body.replaceChildren();
});

const submit = async (typed: string, count: number, name = 'party') => {
  useOrganizeStore.setState({
    flatKeywords: [{ path: ['Events', name], synonyms: [], count }] as unknown as Array<FlatKeyword>,
  });
  act(() => root.render(<KeywordField onSubmit={onSubmit} />));
  const input = document.querySelector('input')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, typed);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  return onSubmit.mock.calls[0][0];
};

it('submits the capitals as typed for a keyword that no photo has', async () => {
  expect(await submit('Party', 0)).toEqual(['Events', 'Party']);
});

it('keeps the spelling of a keyword that photos have', async () => {
  expect(await submit('Party', 3)).toEqual(['Events', 'party']);
});

it('keeps the capitals of an imported keyword that is typed in small letters', async () => {
  expect(await submit('paris', 0, 'Paris')).toEqual(['Events', 'Paris']);
});

it('takes the spelling of the list for each part of a whole path', () => {
  const keywords = [
    { path: ['Events'], synonyms: [], count: 2 },
    { path: ['Events', 'Party'], synonyms: [], count: 0 },
  ] as unknown as Array<FlatKeyword>;
  expect(resolveKeyword(keywords, ['EVENTS', 'party'])).toEqual(['Events', 'Party']);
  expect(resolveKeyword(keywords, ['events', 'PARTY'])).toEqual(['Events', 'PARTY']);
});
