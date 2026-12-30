import i18n from 'i18next';
import { toast } from 'react-toastify';

// #948: every change of a setting saves them all, so a failure is reported once, until a save works again.
let reported = false;

export const reportSettingsSaveError = (error: unknown) => {
  if (reported) return;
  reported = true;
  toast.error(i18n.t('library.settingsSaveFailed', { error: String(error) }), { autoClose: false });
};

export const noteSettingsSaved = () => {
  reported = false;
};
