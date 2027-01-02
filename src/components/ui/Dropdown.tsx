import { useState, useEffect, useLayoutEffect, useRef, useMemo, CSSProperties, Fragment } from 'react';
import { createPortal } from 'react-dom';
import { AnimatePresence, motion } from 'framer-motion';
import { Check, ChevronDown } from 'lucide-react';
import Input from './Input';
import Text from './Text';
import { TEXT_COLOR_KEYS, TextColors, TextVariants, TextWeights } from '../../types/typography';
import clsx from 'clsx';

const MENU_GAP = 8;
/** Only a longer list skips the rows out of view: until they are drawn, it does not know how high it is. */
const LONG_LIST = 40;

export interface OptionItem<T extends React.Key> {
  label: string;
  value: T;
  disabled?: boolean;
  separator?: boolean;
  fontFamily?: string;
  /** A second, smaller line under the name. */
  description?: string;
  /** Not in the list, but found by typing its name. */
  hidden?: boolean;
}

interface DropdownProps<T extends React.Key> {
  className?: string;
  onChange: (value: T) => void;
  /** The option under the pointer, null once it leaves the list. */
  onHover?: (value: T | null) => void;
  options: Array<OptionItem<T>>;
  placeholder?: string;
  searchPlaceholder?: string;
  value: T | null;
  disabled?: boolean;
  triggerClassName?: string;
  searchable?: boolean;
  /** The list is as wide as its longest name, not as the button, and grows to the left. */
  menuFitsContent?: boolean;
  /** Names the button and the list for screen readers. */
  ariaLabel?: string;
  describedBy?: string;
  /** Shown under the options; using it leaves the list open. */
  footer?: React.ReactNode;
  /** Stands in front of a row without being part of it, such as a tick box. */
  rowStart?: (option: OptionItem<T>) => React.ReactNode;
}

const Dropdown = <T extends React.Key>({
  className = '',
  onChange,
  onHover,
  options,
  placeholder = 'Select an option',
  searchPlaceholder = 'Filter options...',
  value,
  disabled = false,
  triggerClassName = '',
  searchable = false,
  menuFitsContent = false,
  ariaLabel,
  describedBy,
  footer,
  rowStart,
}: DropdownProps<T>) => {
  const [isOpen, setIsOpen] = useState(false);
  const dropdownRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [menuStyle, setMenuStyle] = useState<CSSProperties>({});
  const [opensUp, setOpensUp] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  // Without a call while the list fades out: it is gone before the pointer could leave it.
  const onHoverRef = useRef(onHover);
  const isOpenRef = useRef(isOpen);
  useEffect(() => {
    onHoverRef.current = onHover;
    isOpenRef.current = isOpen;
  });
  const hover = (option: T | null) => {
    if (isOpenRef.current) onHoverRef.current?.(option);
  };
  const [searchTerm, setSearchTerm] = useState('');
  const [typedSearch, setTypedSearch] = useState(false);
  const showSearch = searchable || typedSearch;
  const hasFooter = !!footer;
  const selectedOption = options.find((opt) => opt.value === value) || null;

  useEffect(() => {
    const handleClickOutside = (event: MouseEvent) => {
      const target = event.target as Node;
      if (!dropdownRef.current?.contains(target) && !menuRef.current?.contains(target)) {
        triggerRef.current?.blur();
        setIsOpen(false);
      }
    };
    document.addEventListener('mousedown', handleClickOutside);
    return () => {
      document.removeEventListener('mousedown', handleClickOutside);
    };
  }, []);

  useEffect(() => {
    if (!isOpen) {
      onHoverRef.current?.(null);
      setSearchTerm('');
      setTypedSearch(false);
    }
  }, [isOpen]);

  const handleSelect = (option: OptionItem<T>, byKeyboard = false) => {
    onChange(option.value);
    if (byKeyboard && hasFooter) triggerRef.current?.focus({ preventScroll: true });
    setIsOpen(false);
  };

  const filteredOptions = useMemo(() => {
    if (!searchTerm) return options.filter((opt) => !opt.hidden);
    return options.filter((opt) => opt.label.toLowerCase().includes(searchTerm.toLowerCase()));
  }, [options, searchTerm]);

  useLayoutEffect(() => {
    if (!isOpen) {
      return;
    }

    const place = (event?: Event) => {
      const trigger = dropdownRef.current?.getBoundingClientRect();
      const menu = menuRef.current;
      // When its own rows scroll: measuring makes it higher for a moment, which takes it back from its end.
      if (!trigger || !menu || (event?.target instanceof Node && menu.contains(event.target))) {
        return;
      }
      const { maxHeight } = menu.style;
      menu.style.maxHeight = 'none';
      const height = menu.offsetHeight;
      menu.style.maxHeight = maxHeight;
      const below = window.innerHeight - trigger.bottom;
      const up = 2 * MENU_GAP + height > below && trigger.top > below;
      setOpensUp(up);
      setMenuStyle({
        ...(menuFitsContent
          ? {
              right: window.innerWidth - trigger.right,
              minWidth: trigger.width,
              maxWidth: Math.min(320, trigger.right),
            }
          : { left: trigger.left, width: trigger.width }),
        ...(up ? { bottom: window.innerHeight - trigger.top + MENU_GAP } : { top: trigger.bottom + MENU_GAP }),
        // The options scroll in a low window.
        maxHeight: (up ? trigger.top : below) - 2 * MENU_GAP,
      });
    };

    place();
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    return () => {
      window.removeEventListener('scroll', place, true);
      window.removeEventListener('resize', place);
    };
  }, [isOpen, filteredOptions.length, showSearch, menuFitsContent, hasFooter]);

  const isPrintableKey = (e: React.KeyboardEvent<Element>): boolean => {
    if (e.metaKey || e.ctrlKey || e.altKey) return false;
    return e.key.length === 1;
  };

  const handleContainerKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      (e.target as HTMLElement).blur();
      setIsOpen(false);
      return;
    }

    if (e.key === 'Enter') {
      if (isOpen && filteredOptions.length === 1 && !filteredOptions[0].disabled) {
        e.stopPropagation();
        e.preventDefault();
        handleSelect(filteredOptions[0], true);
      }
      return;
    }

    if (isOpen && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.stopPropagation();
      e.preventDefault();
      const rows = [...(menuRef.current?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [])];
      const current = rows.findIndex(
        // A row's tick box stands right before it.
        (row) =>
          row === document.activeElement || (rowStart && row.previousElementSibling?.contains(document.activeElement)),
      );
      const selected = rows.findIndex((row) => row.getAttribute('aria-selected') === 'true');
      const from = current >= 0 || e.target === searchInputRef.current ? current : selected;
      const next = from + (e.key === 'ArrowDown' ? 1 : -1);
      rows[Math.min(Math.max(next, 0), rows.length - 1)]?.focus();
      return;
    }

    if (e.target === searchInputRef.current) return;

    if (isPrintableKey(e)) {
      e.stopPropagation();
      e.preventDefault();

      setIsOpen(true);
      setTypedSearch(true);
      setSearchTerm((prev) => prev + e.key);
    }
  };

  return (
    <div className={`relative ${className}`} ref={dropdownRef} onKeyDown={handleContainerKeyDown}>
      <button
        ref={triggerRef}
        aria-expanded={isOpen}
        aria-haspopup="listbox"
        aria-label={ariaLabel && `${ariaLabel}: ${selectedOption?.label ?? placeholder}`}
        aria-describedby={describedBy}
        disabled={disabled}
        className={clsx(
          'w-full border border-border-color rounded-md px-3 mr-4 py-2 flex justify-between items-center text-left disabled:opacity-50 disabled:cursor-not-allowed',
          'focus-visible:ring-accent focus-visible:border-accent focus-visible:outline-hidden focus-visible:ring-2',
          triggerClassName || 'bg-surface',
        )}
        onClick={(e) => {
          if (isOpen) e.currentTarget.blur();
          else e.currentTarget.focus({ preventScroll: true });
          setIsOpen(!isOpen);
        }}
        type="button"
      >
        <Text as="span" variant={TextVariants.label} color={TextColors.primary} className="truncate">
          {selectedOption ? selectedOption.label : placeholder}
        </Text>
        <ChevronDown
          className={`shrink-0 ${TEXT_COLOR_KEYS[TextColors.secondary]} transition-transform duration-200 ${isOpen ? 'rotate-180' : ''}`}
          size={20}
        />
      </button>

      {createPortal(
        <AnimatePresence>
          {isOpen && (
            <motion.div
              ref={menuRef}
              animate={{ opacity: 1, scale: 1 }}
              className={clsx('fixed z-60 flex flex-col', opensUp ? 'origin-bottom-right' : 'origin-top-right')}
              data-dropdown-menu
              exit={{ opacity: 0, scale: 0.95 }}
              initial={{ opacity: 0, scale: 0.95 }}
              onMouseDown={(e) => e.stopPropagation()}
              style={menuStyle}
              transition={{ duration: 0.1, ease: 'easeOut' }}
            >
              <div
                aria-label={ariaLabel}
                aria-orientation="vertical"
                className={clsx(
                  'bg-surface/95 backdrop-blur-md shadow-xl p-1.5 overflow-y-auto',
                  footer ? 'rounded-t-lg max-h-96' : 'rounded-lg max-h-80',
                  rowStart && 'relative',
                )}
                role="listbox"
                onMouseLeave={() => hover(null)}
              >
                {showSearch && (
                  <Input
                    ref={searchInputRef}
                    value={searchTerm}
                    onChange={(e) => setSearchTerm(e.target.value)}
                    placeholder={searchPlaceholder}
                    autoFocus={true}
                    className="mb-2"
                  />
                )}

                {filteredOptions.map((option: OptionItem<T>) => {
                  const isSelected = value === option.value;
                  return (
                    <Fragment key={option.value}>
                      {option.separator && !searchTerm && <div className="my-1 border-t border-border-color" />}
                      {rowStart?.(option)}
                      <button
                        onClick={(e) => handleSelect(option, e.detail === 0)}
                        onMouseEnter={() => hover(option.value)}
                        disabled={option.disabled}
                        className={clsx(
                          'w-full text-left px-3 py-1.5 rounded-md flex items-center justify-between',
                          'transition-colors duration-150',
                          // A row that is skipped has no width of its own.
                          !menuFitsContent &&
                            filteredOptions.length > LONG_LIST &&
                            '[content-visibility:auto] [contain-intrinsic-size:auto_20px]',
                          {
                            'bg-menu-hover': isSelected,
                            'hover:bg-menu-hover': !option.disabled,
                            'opacity-40 cursor-not-allowed': option.disabled,
                            'pl-10!': rowStart,
                          },
                        )}
                        role="option"
                        aria-selected={isSelected}
                      >
                        <Text
                          color={TextColors.primary}
                          weight={isSelected ? TextWeights.semibold : TextWeights.normal}
                          style={{ fontFamily: option.fontFamily }}
                        >
                          {option.label}
                          {option.description && (
                            <span className="block text-xs font-normal text-text-secondary">{option.description}</span>
                          )}
                        </Text>
                        {isSelected && <Check size={16} className={TEXT_COLOR_KEYS[TextColors.primary]} />}
                      </button>
                    </Fragment>
                  );
                })}
              </div>
              {footer && (
                <div className="shrink-0 bg-surface/95 backdrop-blur-md rounded-b-lg shadow-xl px-1.5 pb-1.5">
                  {footer}
                </div>
              )}
            </motion.div>
          )}
        </AnimatePresence>,
        document.body,
      )}
    </div>
  );
};

export default Dropdown;
