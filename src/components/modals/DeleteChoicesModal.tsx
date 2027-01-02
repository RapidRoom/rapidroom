import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import Button from '../ui/Button';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';
import { useModalGate } from '../../store/useUIStore';
import { modalRoot } from '../../utils/modalRoot';
import type { DeleteChoice, DeleteChoicePlan } from '../../utils/deleteChoices';

export interface DeleteChoicesModalProps {
  choices: Array<DeleteChoicePlan>;
  isOpen: boolean;
  /** "This file only" stands for all files of a photo that is shown as one (#1371). */
  isPair?: boolean;
  note?: string;
  onClose(): void;
  onConfirm?(choice: DeleteChoice, files: Array<string>): void;
}

const fileName = (path: string) => path.split(/[\\/]/).at(-1) ?? path;
const folderName = (path: string) => path.split(/[\\/]/).slice(0, -1).join('/') || '/';

/**
 * Asks which files of a shot go to the trash. "This file only" is the default, Cancel has focus,
 * and Enter never presses the delete button: it needs a click (or Space once focused).
 */
export default function DeleteChoicesModal({
  choices,
  isOpen,
  isPair,
  note,
  onClose,
  onConfirm,
}: DeleteChoicesModalProps) {
  const { t } = useTranslation();
  const [choice, setChoice] = useState<DeleteChoice>('selected');
  useModalGate(isOpen, onClose);

  useEffect(() => {
    if (isOpen) setChoice('selected');
  }, [isOpen, choices]);

  if (!isOpen) return null;

  const plan = choices.find((option) => option.choice === choice);
  const files = plan?.available ? plan.files : [];

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'Enter') return;
    // Enter on the focused Cancel button cancels; anywhere else it does nothing.
    const onCancel = (e.target as HTMLElement).closest('[data-delete-choices-cancel]');
    e.preventDefault();
    e.stopPropagation();
    e.nativeEvent.stopImmediatePropagation();
    if (onCancel) onClose();
  };

  const modalContent = (
    <div
      aria-labelledby="delete-choices-title"
      aria-modal="true"
      className="fixed inset-0 flex items-center justify-center z-[9999] bg-black/30 backdrop-blur-xs"
      onClick={onClose}
      role="dialog"
    >
      <div
        className="bg-surface rounded-lg shadow-xl p-6 w-full max-w-lg text-text-primary"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={handleKeyDown}
      >
        <Text variant={TextVariants.title} id="delete-choices-title" className="mb-4">
          {t('deleteChoices.title')}
        </Text>
        <div role="radiogroup" className="flex flex-col gap-2 mb-4">
          {choices.map((option) => (
            <label
              key={option.choice}
              className={`flex items-start gap-2 ${option.available ? 'cursor-pointer' : 'opacity-50 cursor-not-allowed'}`}
            >
              <input
                type="radio"
                name="delete-choice"
                value={option.choice}
                checked={choice === option.choice}
                disabled={!option.available}
                onChange={() => setChoice(option.choice)}
                className="mt-1"
              />
              <span>
                <Text as="span" className="font-medium">
                  {isPair && option.choice === 'selected'
                    ? t('deleteChoices.choice.pair')
                    : t(`deleteChoices.choice.${option.choice}`)}
                </Text>
                <Text as="span" variant={TextVariants.small} className="block">
                  {!option.available
                    ? t('deleteChoices.unavailable')
                    : isPair && option.choice === 'selected'
                      ? t('deleteChoices.hint.pair')
                      : t(`deleteChoices.hint.${option.choice}`)}
                </Text>
              </span>
            </label>
          ))}
        </div>
        <Text className="mb-2" data-testid="delete-choices-count">
          {t('deleteChoices.files', { count: files.length })}
        </Text>
        <ul
          className="max-h-48 overflow-y-auto rounded-sm bg-bg-primary p-2 mb-3 text-sm font-mono"
          data-testid="delete-choices-files"
        >
          {files.map((file) => (
            <li key={file} title={file} className="truncate">
              {fileName(file)} <span className="text-text-secondary">{folderName(file)}</span>
            </li>
          ))}
        </ul>
        {plan?.available && plan.kept.length > 0 && (
          <Text variant={TextVariants.small} className="mb-3" data-testid="delete-choices-kept">
            {t('deleteChoices.kept')} {plan.kept.map(fileName).join(', ')}
          </Text>
        )}
        <Text variant={TextVariants.small} className="mb-2">
          {t('deleteChoices.recordedOnly')}
        </Text>
        {note && (
          <Text variant={TextVariants.small} className="mb-2">
            {note}
          </Text>
        )}
        <div className="flex justify-end gap-3 mt-5">
          <Button
            autoFocus
            className="bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none"
            data-delete-choices-cancel=""
            onClick={onClose}
            variant="ghost"
          >
            {t('modals.confirm.cancel')}
          </Button>
          <Button
            disabled={files.length === 0}
            onClick={() => {
              onConfirm?.(choice, files);
              onClose();
            }}
            variant="destructive"
          >
            {t('deleteChoices.confirm', { count: files.length })}
          </Button>
        </div>
      </div>
    </div>
  );

  return typeof document !== 'undefined' ? createPortal(modalContent, modalRoot()) : modalContent;
}
