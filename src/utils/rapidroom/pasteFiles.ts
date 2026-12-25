import { JobKind, useProcessStore } from '../../store/useProcessStore';
import { copyFilesInto, moveFiles } from '../libraryOps';

/** Pastes the copied photos into `destination`, as one undo step. Photos that were moved leave the clipboard. */
export const pasteFiles = async (kind: JobKind.Copy | JobKind.Move, destination: string) => {
  const { copiedFilePaths, setProcess } = useProcessStore.getState();
  if (kind === JobKind.Copy) return copyFilesInto(copiedFilePaths, destination, { inPlace: true, alwaysSummary: true });
  const moved = await moveFiles(copiedFilePaths, destination);
  setProcess({ copiedFilePaths: copiedFilePaths.filter((path) => !(path.split('?vc=')[0] in moved)) });
};
