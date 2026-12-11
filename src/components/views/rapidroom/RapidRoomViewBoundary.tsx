import type { ReactNode } from 'react';
import AppErrorBoundary from '../../ui/AppErrorBoundary';
import type { InterfaceScope } from '../../../utils/restoreInterface';

/**
 * Error boundary for an editor or library column. The div keeps the column's
 * show/hide classes, including while the recovery card is up, and it is the
 * same node upstream rendered. With no error, AppErrorBoundary adds no DOM node.
 * App.tsx uses this in place of that div so the view JSX keeps upstream's indent.
 */
export function RapidRoomViewBoundary({
  scope,
  resetKey,
  className,
  children,
}: {
  scope: InterfaceScope;
  resetKey?: string | null;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={className}>
      <AppErrorBoundary scope={scope} resetKey={resetKey}>
        {children}
      </AppErrorBoundary>
    </div>
  );
}
