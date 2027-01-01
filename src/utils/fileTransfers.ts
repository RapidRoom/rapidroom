import { createElement } from 'react';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { useProcessStore } from '../store/useProcessStore';
import { secondCopyLine, showOneOfTwo, type SecondCopyReport } from './rapidroom/secondCopyReport';
import { staysOnCardLine } from './rapidroom/staysOnCard';

export interface TransferSummary {
  completed: number;
  renamed: number;
  identicalSkipped: number;
  failed: number;
  errors: string[];
  created: string[];
  secondCopy?: SecondCopyReport;
  /** A card import that gave up before the end of the batch. */
  stopped?: {
    reason: 'cardRemoved' | 'destinationFull' | 'destinationMissing';
    imported: number;
    total: number;
    missing: string[];
  };
}

/** With second copies this is told twice: at once, and at the end if it was closed by then. */
export function showStoppedImport(
  { reason, imported, total, missing }: NonNullable<TransferSummary['stopped']>,
  stays = staysOnCardLine(useProcessStore.getState().importState.stays),
): void {
  const counts = { imported, total };
  const headline =
    reason === 'cardRemoved'
      ? i18n.t('modals.cardImport.cardRemoved', counts)
      : reason === 'destinationFull'
        ? i18n.t('modals.cardImport.destinationFull', counts)
        : i18n.t('modals.cardImport.destinationMissing', counts);
  toast.error(
    createElement(
      'div',
      null,
      createElement('div', null, headline),
      createElement('div', { className: 'mt-2' }, i18n.t('modals.cardImport.notImported')),
      createElement(
        'ul',
        { className: 'max-h-40 overflow-y-auto break-all' },
        missing.map((path) => createElement('li', { key: path }, path.split(/[\\/]/).pop())),
      ),
      stays && createElement('div', { className: 'mt-2' }, stays),
    ),
    { autoClose: false, toastId: `import-stopped:${reason}:${missing.length}:${missing[0]}` },
  );
}

export function showTransferSummary(summary: TransferSummary, operation: 'copy' | 'import'): void {
  const stays = operation === 'import' ? useProcessStore.getState().importState.stays : undefined;
  const staysLine = staysOnCardLine(stays);
  showOneOfTwo(summary.secondCopy);
  if (summary.stopped) return showStoppedImport(summary.stopped, staysLine);
  const counts = {
    completed: summary.completed,
    renamed: summary.renamed,
    skipped: summary.identicalSkipped,
    failed: summary.failed,
  };
  const message = operation === 'copy' ? i18n.t('fileTransfers.copy', counts) : i18n.t('fileTransfers.import', counts);
  const secondLine = secondCopyLine(summary.secondCopy);
  const lines = [message, ...(summary.failed ? summary.errors.slice(0, 3) : []), secondLine, staysLine]
    .filter(Boolean)
    .join('\n');
  const text = staysLine || secondLine ? createElement('div', { className: 'whitespace-pre-line' }, lines) : lines;
  if (summary.failed) toast.error(text, { autoClose: false });
  // Whoever formats the card next has to see that a folder on it was not read.
  else if (stays?.unreadable.length) toast.warning(text, { autoClose: false });
  else toast.success(text);
}
