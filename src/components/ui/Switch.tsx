import React, { useId } from 'react';
import clsx from 'clsx';
import { motion } from 'framer-motion';
import Text from './Text';
import { TextVariants } from '../../types/typography';
import { useClassicVariant } from '../../hooks/rapidroom/useClassicLook';

interface SwitchProps {
  checked: boolean;
  className?: string;
  disabled?: boolean;
  id?: string;
  label?: string;
  onChange(val: boolean): any;
  tooltip?: string;
  trackClassName?: string;
}

/**
 * A beautiful, reusable, and accessible toggle switch component.
 *
 * @param {string} [label] - The text label for the switch.
 * @param {boolean} checked - The current state of the switch.
 * @param {function(boolean): void} onChange - Callback function that receives the new boolean state.
 * @param {boolean} [disabled=false] - Whether the switch is interactive.
 * @param {string} [className=''] - Additional classes for the container.
 * @param {string} [trackClassName] - Custom classes for the switch's background track.
 */
const Switch = ({
  checked,
  className = '',
  disabled = false,
  id,
  label,
  onChange,
  tooltip,
  trackClassName,
}: SwitchProps) => {
  const classic = useClassicVariant() !== null;
  const generatedId = useId();
  const uniqueId = id ?? generatedId;

  const spring = {
    type: 'spring',
    stiffness: 700,
    damping: 30,
  } as const;

  const wrapperClassName = clsx(
    'flex items-center justify-between',
    disabled ? 'cursor-not-allowed opacity-50' : 'cursor-pointer',
    classic && disabled && 'classic-switch-disabled',
    className,
  );

  const toggle = (
    <div className="relative w-10 h-5 shrink-0">
      <input
        checked={checked}
        className="sr-only"
        disabled={disabled}
        id={uniqueId}
        onChange={(e: any) => !disabled && onChange(e.target.checked)}
        type="checkbox"
      />
      <div
        className={clsx(
          'w-full h-full bg-card-active/50 rounded-full shadow-inner',
          classic && 'classic-switch-track',
          trackClassName,
        )}
        data-classic-checked={classic ? checked : undefined}
      ></div>
      <motion.div
        className={clsx(
          'absolute top-0.5 left-0.5 w-4 h-4 rounded-full transition-colors',
          {
            'bg-accent': checked,
            'bg-text-secondary/80': !checked,
          },
          classic && 'classic-switch-knob',
        )}
        data-classic-checked={classic ? checked : undefined}
        transition={spring}
        initial={false}
        animate={{ x: checked ? 20 : 0 }}
      />
    </div>
  );

  if (!label) {
    return (
      <span className={wrapperClassName} data-tooltip={tooltip}>
        {toggle}
      </span>
    );
  }

  return (
    <label className={wrapperClassName} htmlFor={uniqueId} data-tooltip={tooltip}>
      <Text variant={TextVariants.label} className={clsx('select-none', classic && 'classic-switch-label')}>
        {label}
      </Text>
      {toggle}
    </label>
  );
};

export default Switch;
