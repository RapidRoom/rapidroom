import { JobKind, useProcessStore } from '../../store/useProcessStore';
import { copyFilesInto, moveFiles } from '../libraryOps';

/** Pastes the copied photos into `destination`, as one undo step. Photos that were moved leave the clipboard. */
export const pasteFiles = async (kind: JobKind.Copy | JobKind.Move, destination: string) => {
  const { copiedFilePaths } = useProcessStore.getState();
  if (kind === JobKind.Copy) return copyFilesInto(copiedFilePaths, destination, { inPlace: true, alwaysSummary: true });
  const moved = await moveFiles(copiedFilePaths, destination);
  // The user can have copied others while the files moved.
  useProcessStore.setState((state) => ({
    copiedFilePaths: state.copiedFilePaths.filter((path) => !(path.split('?vc=')[0] in moved)),
  }));
};
