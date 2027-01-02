import { useLayoutEffect } from 'react';
import clsx from 'clsx';
import { Slide, ToastContainer, toast } from 'react-toastify';
import { useUIStore } from '../../store/useUIStore';

export default function AppNotifications({ isLightTheme }: { isLightTheme: boolean }) {
  useLayoutEffect(() => {
    const persistentErrors = new Set<string | number>();
    return toast.onChange(({ id, containerId, type, status }) => {
      if (status === 'removed' || type !== 'error') {
        persistentErrors.delete(id);
      } else if (!persistentErrors.has(id)) {
        persistentErrors.add(id);
        toast.update(id, { containerId, autoClose: false, closeOnClick: false });
      }
    });
  }, []);

  // Windows have their buttons at the bottom right (#1418).
  const hasWindow = useUIStore((state) => state.openModals > 0 || state.denoiseModalState.isOpen);

  return (
    <ToastContainer
      className={clsx(hasWindow && 'right-auto! left-4!')}
      position="bottom-right"
      autoClose={5000}
      hideProgressBar={false}
      newestOnTop={false}
      closeOnClick
      rtl={false}
      pauseOnFocusLoss
      draggable={false}
      pauseOnHover
      theme={isLightTheme ? 'light' : 'dark'}
      transition={Slide}
      style={{ maxHeight: 'calc(100dvh - 32px)', overflowY: 'auto', overflowAnchor: 'none' }}
      toastStyle={{ flexShrink: 0 }}
      toastClassName={({ defaultClassName, type } = {}) =>
        clsx(
          defaultClassName,
          'min-h-16 p-4 rounded-lg overflow-hidden mb-4',
          'bg-surface! text-text-primary! border! border-border-color! shadow-2xl! w-[380px]! max-w-[calc(100vw-2rem)]!',
          type === 'error' && 'order-first',
        )
      }
    />
  );
}
