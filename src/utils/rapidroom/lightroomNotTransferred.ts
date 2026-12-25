import { toast } from 'react-toastify';
import i18n from 'i18next';

const LABELS = ['modals.lightroomDevelop.fields', 'contextMenus.xmpImportReport.notTransferredItems'];

// Settings without a translated name are single Camera Raw fields; the other import lists them per photo.
export const announceNotTransferred = (counts: Record<string, number> = {}) => {
  const items = Object.entries(counts)
    .sort((a, b) => b[1] - a[1])
    .flatMap(([key, count]) => {
      const label = LABELS.map((prefix) => `${prefix}.${key}`).find((name) => i18n.exists(name));
      return label ? [`${i18n.t(label as never)} (${count})`] : [];
    });
  if (items.length > 0) {
    toast.info(i18n.t('modals.lightroomDevelop.unsupported', { items: items.join(', ') }), { autoClose: 10000 });
  }
};
