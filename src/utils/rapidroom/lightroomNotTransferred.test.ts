import i18n from 'i18next';
import { beforeAll, expect, it, vi } from 'vitest';
import { announceNotTransferred } from './lightroomNotTransferred';
import de from '../../i18n/locales/rapidroom/de.json';

const { toast } = vi.hoisted(() => ({ toast: { info: vi.fn() } }));
vi.mock('react-toastify', () => ({ toast }));

beforeAll(() =>
  i18n.init({ lng: 'de', interpolation: { escapeValue: false }, resources: { de: { translation: de } } }),
);

it('names stacks, published collections and capture times that did not arrive', () => {
  announceNotTransferred({ stacks: 1, publishedCollections: 3, captureTime: 2, unknownSetting: 9 });
  expect(toast.info.mock.calls[0][0]).toBe(
    'Nicht übernommen: veröffentlichte Sammlungen (3), ' +
      'korrigierte Aufnahmezeiten von virtuellen Kopien oder ohne vollständiges Datum (2), Stapel (1)',
  );
});
