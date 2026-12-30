import { useEffect, useState, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import Button from '../ui/Button';
import Text from '../ui/Text';
import { TextVariants } from '../../types/typography';
import { useModalGate } from '../../store/useUIStore';
import { modalRoot } from '../../utils/modalRoot';

interface ConfirmModalProps {
  cancelText?: string;
  confirmOnEnter?: boolean;
  confirmText?: string;
  confirmVariant?: string;
  defaultToSecondary?: boolean;
  isOpen: boolean;
  message?: string;
  messageClassName?: string;
  messageDetail?: string;
  onClose(): void;
  onConfirm?(): void;
  onSecondary?(): void;
  secondaryText?: string;
  title?: string;
  /** Opens above a modal `<dialog>` of the page, which would cover the question and make it inert. */
  topLayer?: boolean;
}

export default function ConfirmModal({
  cancelText,
  confirmOnEnter = true,
  confirmText,
  confirmVariant = 'primary',
  defaultToSecondary = false,
  isOpen,
  message,
  messageClassName,
  messageDetail,
  onClose,
  onConfirm,
  onSecondary,
  secondaryText,
  title,
  topLayer = false,
}: ConfirmModalProps) {
  const { t } = useTranslation();
  const [isMounted, setIsMounted] = useState(false);
  useModalGate(isOpen, onClose);
  const [show, setShow] = useState(false);

  const resolvedCancelText = cancelText || t('modals.confirm.cancel');
  const resolvedConfirmText = confirmText || t('modals.confirm.confirm');

  useEffect(() => {
    if (isOpen) {
      setIsMounted(true);
      const timer = setTimeout(() => {
        setShow(true);
      }, 10);
      return () => clearTimeout(timer);
    } else {
      setShow(false);
      const timer = setTimeout(() => {
        setIsMounted(false);
      }, 300);
      return () => clearTimeout(timer);
    }
  }, [isOpen]);

  const handleConfirm = useCallback(() => {
    // The buttons stay for a moment while the dialog fades out.
    if (!isOpen) return;
    if (onConfirm) {
      onConfirm();
    }
    onClose();
  }, [isOpen, onConfirm, onClose]);

  const handleSecondary = useCallback(() => {
    if (!isOpen) return;
    onSecondary?.();
    onClose();
  }, [isOpen, onSecondary, onClose]);

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      // An Enter still held from the dialog before must not press a button here.
      if (e.key === 'Enter' && !confirmOnEnter && e.repeat) e.preventDefault();
      if (e.key === 'Enter' && confirmOnEnter) {
        // Enter on a focused Cancel or secondary button must press that button, not the confirm one.
        if (
          (e.target as HTMLElement).closest('button') &&
          !(e.target as HTMLElement).closest('[data-default-action]')
        ) {
          e.stopPropagation();
          e.nativeEvent.stopImmediatePropagation();
          return;
        }
        e.preventDefault();
        e.stopPropagation();
        e.nativeEvent.stopImmediatePropagation();
        if (defaultToSecondary && secondaryText) handleSecondary();
        else handleConfirm();
      }
    },
    [handleConfirm, confirmOnEnter, handleSecondary, defaultToSecondary, secondaryText],
  );

  const openOnTop = useCallback((node: HTMLDialogElement | null) => {
    if (!node || node.open) return;
    node.showModal?.();
    // The buttons could not take the focus while the dialog around them was closed. The first is the safe one.
    node.querySelector('button')?.focus();
  }, []);

  if (!isMounted) {
    return null;
  }

  const modalContent = (
    <div
      aria-labelledby="confirm-modal-title"
      aria-modal="true"
      className={`
        fixed inset-0 flex items-center justify-center z-[9999]
        bg-black/30 backdrop-blur-xs
        transition-opacity duration-300 ease-in-out
        ${show ? 'opacity-100' : 'opacity-0'}
      `}
      onClick={onClose}
      role="dialog"
    >
      <div
        className={`
          bg-surface rounded-lg shadow-xl p-6 w-full max-w-md text-text-primary
          transform transition-all duration-300 ease-out
          ${show ? 'scale-100 opacity-100 translate-y-0' : 'scale-95 opacity-0 -translate-y-4'}
        `}
        onClick={(e: any) => e.stopPropagation()}
        onKeyDown={handleKeyDown}
      >
        <Text variant={TextVariants.title} id="confirm-modal-title" className="mb-4">
          {title}
        </Text>
        {message && <Text className={`mb-6 whitespace-pre-wrap ${messageClassName || ''}`}>{message}</Text>}
        {messageDetail && (
          <Text variant={TextVariants.small} className="-mt-3 mb-6 max-h-24 overflow-y-auto wrap-break-word">
            {messageDetail}
          </Text>
        )}
        {/* New buttons when the kind of dialog changes, so that the old focus on Confirm is gone. */}
        <div className="flex justify-end gap-3 mt-5" key={confirmOnEnter ? 'enter' : 'click'}>
          {secondaryText && (
            <Button
              className="mr-auto bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none focus:outline-hidden focus:ring-0"
              onClick={handleSecondary}
              variant="ghost"
              autoFocus={defaultToSecondary}
              data-default-action={defaultToSecondary ? '' : undefined}
            >
              {secondaryText}
            </Button>
          )}
          <Button
            className="bg-bg-primary shadow-transparent hover:bg-bg-primary text-white shadow-none"
            onClick={onClose}
            variant="ghost"
            tabIndex={0}
            autoFocus={!confirmOnEnter}
          >
            {resolvedCancelText}
          </Button>
          <Button
            onClick={handleConfirm}
            variant={confirmVariant}
            autoFocus={confirmOnEnter && !defaultToSecondary}
            data-default-action={defaultToSecondary ? undefined : ''}
            className="focus:outline-hidden focus:ring-0 focus:ring-offset-0"
          >
            {resolvedConfirmText}
          </Button>
        </div>
      </div>
    </div>
  );

  const layered = topLayer ? (
    <dialog
      ref={openOnTop}
      className="m-0 border-0 bg-transparent p-0 backdrop:bg-transparent"
      onCancel={(e) => e.preventDefault()}
    >
      {modalContent}
    </dialog>
  ) : (
    modalContent
  );

  return typeof document !== 'undefined' ? createPortal(layered, modalRoot()) : layered;
}
