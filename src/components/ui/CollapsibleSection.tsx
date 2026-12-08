import { MouseEvent, ReactNode, useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import clsx from 'clsx';
import Text from './Text';
import VisibilityToggle, { HIDDEN_CONTENT_CLASS } from './VisibilityToggle';
import { TextVariants, TextWeights } from '../../types/typography';
import { useCollapsibleHeight } from '../../hooks/useCollapsibleHeight';
import { useClassicVariant } from '../../hooks/rapidroom/useClassicLook';

interface CollapsibleSectionProps {
  actions?: ReactNode;
  canToggleVisibility?: boolean;
  compact?: boolean;
  children: ReactNode;
  isContentVisible: boolean;
  isOpen: boolean;
  onContextMenu?(event: MouseEvent): void;
  onToggle(): void;
  onToggleVisibility?(): void;
  title: string;
}

export default function CollapsibleSection({
  actions,
  canToggleVisibility = true,
  compact = false,
  children,
  isContentVisible,
  isOpen,
  onContextMenu,
  onToggle,
  onToggleVisibility = () => {},
  title,
}: CollapsibleSectionProps) {
  const classic = useClassicVariant() !== null;
  const { contentRef, wrapperRef } = useCollapsibleHeight(isOpen);
  const [isHovering, setIsHovering] = useState(false);
  const hoverTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const handleMouseEnter = () => {
    if (!canToggleVisibility) {
      return;
    }
    hoverTimeoutRef.current = setTimeout(() => {
      setIsHovering(true);
    }, 250);
  };

  const handleMouseLeave = () => {
    if (hoverTimeoutRef.current) {
      clearTimeout(hoverTimeoutRef.current);
      hoverTimeoutRef.current = null;
    }
    setIsHovering(false);
  };

  return (
    <div
      className={
        classic ? 'classic-section overflow-hidden shrink-0' : 'bg-surface rounded-lg overflow-hidden shrink-0'
      }
      onContextMenu={onContextMenu}
    >
      <div
        className={clsx(
          'w-full flex items-center justify-between text-left hover:bg-card-active transition-colors duration-200',
          compact ? 'px-3 py-2' : 'px-4 pt-3 pb-2.5',
          classic && 'classic-section-header',
        )}
        role={compact ? 'button' : undefined}
        tabIndex={compact ? 0 : undefined}
        aria-expanded={compact ? isOpen : undefined}
        onKeyDown={
          compact
            ? (event) => {
                if (event.key === 'Enter' || event.key === ' ') {
                  event.preventDefault();
                  onToggle();
                }
              }
            : undefined
        }
        onClick={onToggle}
        onMouseEnter={handleMouseEnter}
        onMouseLeave={handleMouseLeave}
      >
        <div className={clsx('flex items-center gap-2 min-w-0', classic && 'flex-1 flex-row-reverse justify-between')}>
          <Text
            variant={TextVariants.title}
            weight={TextWeights.normal}
            className={clsx('truncate -m-5 p-5', classic && 'classic-section-title')}
          >
            {title}
          </Text>
          {canToggleVisibility && (
            <div className="w-6 h-6 flex items-center justify-center">
              <VisibilityToggle
                className={clsx(
                  'z-10',
                  isHovering || !isContentVisible
                    ? 'opacity-100'
                    : 'opacity-0 pointer-events-none focus-visible:opacity-100 focus-visible:pointer-events-auto',
                )}
                isVisible={isContentVisible}
                onToggle={onToggleVisibility}
              />
            </div>
          )}
        </div>
        {actions && (
          <div className="flex items-center ml-auto mr-2" onClick={(event) => event.stopPropagation()}>
            {actions}
          </div>
        )}
        {classic ? (
          <span aria-hidden="true" className="classic-section-triangle shrink-0">
            {isOpen ? '▾' : '◂'}
          </span>
        ) : (
          <ChevronDown
            className={clsx('shrink-0 text-accent transition-transform duration-300', { 'rotate-180': isOpen })}
            size={20}
          />
        )}
      </div>
      <div ref={wrapperRef} className="overflow-hidden transition-all duration-300 ease-in-out">
        <div
          className={clsx(
            classic ? 'classic-section-body' : 'px-4 pt-0.5 pb-4',
            'transition-opacity duration-300',
            !isContentVisible && HIDDEN_CONTENT_CLASS,
          )}
          ref={contentRef}
        >
          {children}
        </div>
      </div>
    </div>
  );
}
