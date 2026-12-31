import i18n from 'i18next';
import type { CardPhoto, StaysOnCard } from '../importPresets';

const MOST_NAMES = 6;

const list = (names: string[]) => {
  const shown = names.length > MOST_NAMES ? [...names.slice(0, MOST_NAMES), '…'] : names;
  return new Intl.ListFormat(i18n.language, { type: 'unit' }).format(shown);
};

/** `stays` with the photos and clips that were offered but not ticked, or whose file type was hidden. */
export function withLeftOut(stays: StaysOnCard, left: CardPhoto[]): StaysOnCard {
  const counts = new Map(stays.others.map(({ name, count }) => [name, count]));
  for (const { path } of left) {
    const name = `.${path.split('.').pop()?.toUpperCase()}`;
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  const others = [...counts].map(([name, count]) => ({ name, count })).sort((a, b) => b.count - a.count);
  return { ...stays, others };
}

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
