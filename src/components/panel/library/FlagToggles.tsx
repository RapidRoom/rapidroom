import clsx from 'clsx';
import { useTranslation } from 'react-i18next';
import { ImageFlag } from '../../../types/library';
import { FLAG_FILL_CLASSES, FLAG_ICONS } from '../../../utils/imageFlags';
import { useShortcuts } from '../../../hooks/useShortcuts';

const FLAG_TOOLTIP_KEYS = {
  [ImageFlag.Pick]: 'ui.flags.togglePick',
  [ImageFlag.Reject]: 'ui.flags.toggleReject',
} as const;

const FLAG_SHORTCUTS = {
  [ImageFlag.Pick]: 'toggle_pick',
  [ImageFlag.Reject]: 'toggle_reject',
};

interface FlagTogglesProps {
  flag: ImageFlag | null;
  onToggle(flag: ImageFlag): void;
  inactiveClassName: string;
  disabled?: boolean;
  disabledReason?: string;
  size?: number;
  showShortcuts?: boolean;
  className?: string;
}

export default function FlagToggles({
  flag,
  onToggle,
  inactiveClassName,
  disabled = false,
  disabledReason,
  size = 18,
  showShortcuts = false,
  className,
}: FlagTogglesProps) {
  const { t } = useTranslation();
  const shortcut = useShortcuts();

  return (
    <div className={clsx('flex items-center gap-1.5', className)}>
      {Object.values(ImageFlag).map((option) => {
        const Icon = FLAG_ICONS[option];
        const isActive = !disabled && flag === option;
        return (
          <button
            key={option}
            className={clsx(
              'p-1 rounded-md focus:outline-hidden transition-all duration-200 active:scale-95 hover:scale-110 disabled:cursor-not-allowed disabled:hover:scale-100',
              isActive && FLAG_FILL_CLASSES[option],
            )}
            disabled={disabled}
            onClick={() => onToggle(option)}
            aria-pressed={isActive}
            aria-label={t(FLAG_TOOLTIP_KEYS[option])}
            data-tooltip={disabled && disabledReason ? disabledReason : t(FLAG_TOOLTIP_KEYS[option])}
            {...shortcut(showShortcuts && !disabled ? FLAG_SHORTCUTS[option] : null)}
          >
            <Icon
              size={size}
              className={clsx(
                'transition-colors duration-200',
                disabled ? 'text-text-secondary opacity-40' : isActive ? 'text-white' : inactiveClassName,
                isActive && option === ImageFlag.Pick && 'fill-white',
              )}
            />
          </button>
        );
      })}
    </div>
  );
}
