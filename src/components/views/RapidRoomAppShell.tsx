// RapidRoom-only app shell pieces: the cloud-auth provider wrapper with the
// auto-stack and denoise queues, the terminal dock and its lazily loaded
// panel, and the Lights Out chrome wrapper.
//
// Extracted from App.tsx (glue plan #512, item 14); render output is
// unchanged.
import { lazy, Suspense, useEffect, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { CloudAuthProvider } from '../../context/CloudAuthContext';
import AutoStackModal from '../modals/AutoStackModal';
import SetLocationFromModal from '../modals/SetLocationFromModal';
import DenoiseQueue from '../panel/DenoiseQueue';
import BottomDock from '../panel/BottomDock';
import { useUIStore } from '../../store/useUIStore';

const TerminalPanel = lazy(() => import('../panel/TerminalPanel'));

function TerminalLoading() {
  const { t } = useTranslation();
  return (
    <div role="status" className="p-3">
      {t('terminal.loading')}
    </div>
  );
}

export function RapidRoomTerminalPanel() {
  return (
    <Suspense fallback={<TerminalLoading />}>
      <TerminalPanel />
    </Suspense>
  );
}

type RenderPanel = React.ComponentProps<typeof BottomDock>['renderPanel'];

export function RapidRoomTerminalDock({
  renderPanel,
  hasMainContent,
}: {
  renderPanel: RenderPanel;
  hasMainContent: boolean;
}) {
  const supported = useUIStore((state) => state.terminalSupported);
  const fullscreen = useUIStore((state) => state.isFullScreen);
  useEffect(() => {
    if (!hasMainContent) {
      useUIStore.getState().setUI((state) => ({ activePanels: { ...state.activePanels, bottom: null } }));
    }
  }, [hasMainContent]);
  return supported && hasMainContent && !fullscreen ? <BottomDock renderPanel={renderPanel} /> : null;
}

export function RapidRoomAppProviders({ children }: { children: ReactNode }) {
  return (
    <CloudAuthProvider>
      <AutoStackModal />
      <SetLocationFromModal />
      <DenoiseQueue />
      {children}
    </CloudAuthProvider>
  );
}

export function RapidRoomChrome({ children }: { children: ReactNode }) {
  return <div className="lights-out-chrome">{children}</div>;
}
