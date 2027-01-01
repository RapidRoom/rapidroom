// What happened to the card after "Eject the card after the import".
import { t } from 'i18next';
import { toast } from 'react-toastify';

export interface EjectReport {
  card: string;
  outcome: 'ejected' | 'unmounted' | 'driveInUse' | 'kept' | 'busy' | 'failed';
  kept?: 'notAllImported' | 'onOneDrive' | 'wroteToIt' | 'otherImport' | 'changed' | 'inUse';
  error?: string;
}

export function showEjectReport({ card, outcome, kept, error }: EjectReport) {
  if (outcome === 'ejected' || outcome === 'unmounted')
    toast.success(t('modals.cardImport.eject.done', { card }), { autoClose: 8000 });
  else if (outcome === 'driveInUse')
    toast.warning(t('modals.cardImport.eject.driveInUse', { card }), { autoClose: false });
  else if (outcome === 'busy') toast.warning(t('modals.cardImport.eject.busy', { card }), { autoClose: false });
  else if (outcome === 'kept')
    toast.info(t(`modals.cardImport.eject.kept.${kept ?? 'changed'}`, { card }), { autoClose: false });
  else toast.error(t('modals.cardImport.eject.failed', { card, error: error ?? '' }), { autoClose: false });
}
