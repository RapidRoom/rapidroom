import i18n from 'i18next';

const LISTED_NAMES = 3;

export const nameList = (names: string[]) => {
  const list = new Intl.ListFormat(i18n.language, { style: 'short', type: 'conjunction' });
  const shown = names.slice(0, LISTED_NAMES);
  if (names.length <= LISTED_NAMES) return list.format(shown);
  // More follow, so that no "&" belongs before the last one: only what this language puts between the first two.
  const [, { value: separator }] = list.formatToParts(shown);
  return `${shown.join(separator)} …`;
};
