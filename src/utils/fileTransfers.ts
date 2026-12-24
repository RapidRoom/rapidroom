import { createElement } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';

export interface TransferSummary {
  completed: number;
  renamed: number;
  identicalSkipped: number;
  failed: number;
  errors: string[];
  created: string[];
  /** A card import that gave up before the end of the batch. */
  stopped?: {
    reason: 'cardRemoved' | 'destinationFull' | 'destinationMissing';
    imported: number;
    total: number;
    missing: string[];
  };
}

function showStoppedImport({ reason, imported, total, missing }: NonNullable<TransferSummary['stopped']>): void {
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
    ),
    { autoClose: false },
  );
}

export function showTransferSummary(summary: TransferSummary, operation: 'copy' | 'import'): void {
  if (summary.stopped) return showStoppedImport(summary.stopped);
  const counts = {
    completed: summary.completed,
    renamed: summary.renamed,
    skipped: summary.identicalSkipped,
    failed: summary.failed,
  };
  const message = operation === 'copy' ? i18n.t('fileTransfers.copy', counts) : i18n.t('fileTransfers.import', counts);
  if (summary.failed) toast.error([message, ...summary.errors.slice(0, 3)].join('\n'), { autoClose: false });
  else toast.success(message);
}

export async function copyFilesWithSummary(sourcePaths: string[], destinationFolder: string): Promise<void> {
  const summary = await invoke<TransferSummary>(Invokes.CopyFiles, { sourcePaths, destinationFolder });
  showTransferSummary(summary, 'copy');
}
