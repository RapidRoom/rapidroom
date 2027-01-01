// What became of the second copies of a card import (issue #1230).
import { createElement } from 'react';
import i18n from 'i18next';
import { toast } from 'react-toastify';

export interface SecondCopyReport {
  folder: string;
  checked: number;
  total: number;
  reason?: 'full' | 'missing' | 'notWritable';
  missing: string[];
  errors: string[];
  originalsKept: number;
}

/** The line for the summary of the import, when every photo is on both drives. */
export const secondCopyLine = (report?: SecondCopyReport) =>
  report?.checked && !report.missing.length
    ? i18n.t('modals.cardImport.secondCopy.done', { checked: report.checked, folder: report.folder })
    : '';

/** Photos that are on one drive only: stays until someone has seen it. */
export function showOneOfTwo(report?: SecondCopyReport): void {
  if (!report?.missing.length) return;
  const { folder, missing, total, reason, errors, originalsKept } = report;
  const line = (text: string) => createElement('div', { className: 'mt-2' }, text);
  toast.warning(
    createElement(
      'div',
      { className: 'break-words' },
      i18n.t('modals.cardImport.secondCopy.result', { missing: missing.length, total }),
      line(
        reason
          ? `${i18n.t(`modals.cardImport.secondCopy.stopped.${reason}`)} ${folder}`
          : errors.slice(0, 3).join('\n'),
      ),
      createElement(
        'ul',
        { className: 'mt-2 max-h-40 overflow-y-auto break-all' },
        missing.map((path) => createElement('li', { key: path }, path.split(/[\\/]/).pop())),
      ),
      originalsKept > 0 && line(i18n.t('modals.cardImport.secondCopy.originalsKept')),
      line(i18n.t('modals.cardImport.secondCopy.again')),
    ),
    { autoClose: false },
  );
}
