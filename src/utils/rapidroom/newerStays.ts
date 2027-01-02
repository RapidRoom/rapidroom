import i18n from 'i18next';
import { toast } from 'react-toastify';
import { nameList } from './nameList';

/** For an undo or redo that left these photos alone, because what it would change was changed since. */
export const reportNewer = (paths: string[]) => {
  if (paths.length === 0) return;
  const names = paths.map((path) => path.split('?vc=')[0].split(/[\\/]/).pop()!);
  toast.info(i18n.t('library.navigator.undo.newerStays', { names: nameList([...new Set(names)]) }));
};
