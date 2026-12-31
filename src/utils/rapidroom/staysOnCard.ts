import i18n from 'i18next';
import type { StaysOnCard } from '../importPresets';

const MOST_NAMES = 6;

const list = (names: string[]) => {
  const shown = names.length > MOST_NAMES ? [...names.slice(0, MOST_NAMES), '…'] : names;
  return new Intl.ListFormat(i18n.language, { type: 'unit' }).format(shown);
};

/** One line about everything an import leaves on the card, or nothing when it takes it all. */
export function staysOnCardLine(stays?: StaysOnCard): string {
  if (!stays) return '';
  const items = [];
  if (stays.unreadable.length)
    items.push(i18n.t('modals.cardImport.staysUnreadable', { folders: list(stays.unreadable) }));
  if (stays.others.length) items.push(list(stays.others.map(({ name, count }) => `${name} (${count})`)));
  if (stays.proxies) items.push(i18n.t('modals.cardImport.staysProxies', { proxies: stays.proxies }));
  return items.length ? i18n.t('modals.cardImport.stays', { items: list(items) }) : '';
}
