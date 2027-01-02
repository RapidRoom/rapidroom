import i18n from 'i18next';

const LISTED_NAMES = 3;

export const nameList = (names: string[]) => {
  const listed = new Intl.ListFormat(i18n.language, { style: 'short', type: 'conjunction' }).format(
    names.slice(0, LISTED_NAMES),
  );
  return names.length > LISTED_NAMES ? `${listed} …` : listed;
};
