import clsx from 'clsx';
import type { TFunction } from 'i18next';
import { Columns2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { stopStepCompare } from '../../store/useCompareStep';
import type { Option } from '../../types/ui';

interface CompareStepProps {
  /** This row's comparison is on the screen. */
  isComparing: boolean;
  isSnapshot?: boolean;
  onCompare(): void;
}

/** The menu entry of a History step or Snapshot. Takes `t`, since a menu is built in an event. */
export const compareStepOption = (t: TFunction, { isComparing, isSnapshot, onCompare }: CompareStepProps): Option => ({
  label: isComparing
    ? t('editor.compareStep.stop')
    : isSnapshot
      ? t('editor.compareStep.startSnapshot')
      : t('editor.compareStep.start'),
  icon: Columns2,
  onClick: isComparing ? stopStepCompare : onCompare,
});

/** The small button at the end of a row. */
export default function CompareStepButton({
  isChosen,
  ...props
}: CompareStepProps & { /** Before/after uses this row, also while its view is closed. */ isChosen: boolean }) {
  const { t } = useTranslation();
  const { isComparing } = props;
  const { label, onClick } = compareStepOption(t, props);

  return (
    <button
      aria-label={label}
      aria-pressed={isComparing}
      data-tooltip={label}
      className={clsx(
        'shrink-0 rounded-md p-1 transition-opacity focus-visible:opacity-100',
        isComparing
          ? 'bg-accent text-button-text'
          : clsx(
              'hover:bg-menu-hover hover:text-text-primary',
              isChosen ? 'text-accent' : 'text-text-secondary opacity-40 group-hover/step:opacity-100',
            ),
      )}
      onClick={(event) => {
        event.stopPropagation();
        // After a mouse click the keys belong to the photo again.
        if (event.detail > 0) event.currentTarget.blur();
        onClick?.();
      }}
      onKeyDown={(event) => {
        if (event.key === 'Enter' || event.key === ' ') event.stopPropagation();
      }}
    >
      <Columns2 size={14} />
    </button>
  );
}
