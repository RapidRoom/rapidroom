import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { SimilaritySearch, useLibraryStore } from '../store/useLibraryStore';
import { isPhotoFile } from '../store/videoIntegration';

interface SimilarityResults {
  matches: Array<{ path: string; score: number }>;
  indexed: number;
  total: number;
  weak?: boolean;
}

const AI_SEARCH_UNAVAILABLE = 'ai-search-unavailable';
let searchGeneration = 0;

export function toSimilaritySearch(
  kind: SimilaritySearch['kind'],
  query: string,
  results: SimilarityResults,
): SimilaritySearch {
  return {
    kind,
    query,
    scores: Object.fromEntries(results.matches.map((match) => [match.path, match.score])),
    indexed: results.indexed,
    total: results.total,
    weak: results.weak ?? false,
  };
}

function reportError(err: unknown) {
  const message = String(err);
  toast.error(
    message === AI_SEARCH_UNAVAILABLE
      ? i18n.t('library.aiSearch.unavailable')
      : i18n.t('library.aiSearch.failed', { error: message }),
  );
}

/** The photos in view (videos never get an embedding), each with the modified time the listing shows
 * so the backend ignores an embedding made from another file of the same name, and a check that the
 * view hasn't changed while the backend was working, so late results don't land on another folder
 * or album. */
function currentView(generation: number) {
  const { imageList, currentFolderPath, activeAlbumId } = useLibraryStore.getState();
  const photos = imageList
    .filter((image) => isPhotoFile(image.path))
    .map((image) => ({ path: image.path, modified: image.modified }));
  const unchanged = () => {
    const now = useLibraryStore.getState();
    return (
      generation === searchGeneration &&
      now.currentFolderPath === currentFolderPath &&
      now.activeAlbumId === activeAlbumId
    );
  };
  return { photos, unchanged };
}

/** Ranks the photos in the current view by how well they match `query`. Runs on this machine. */
export async function searchByDescription(query: string): Promise<boolean> {
  const trimmed = query.trim();
  if (!trimmed) return false;
  const { photos, unchanged } = currentView(++searchGeneration);
  try {
    const results = await invoke<SimilarityResults>(Invokes.SearchImagesByText, { query: trimmed, photos });
    if (!unchanged()) return false;
    useLibraryStore.setState({ similaritySearch: toSimilaritySearch('text', trimmed, results) });
    return true;
  } catch (err) {
    reportError(err);
    return false;
  }
}

/** Shows the photos in the current view that look like `path`, most similar first. */
export async function findSimilar(path: string): Promise<boolean> {
  const { photos, unchanged } = currentView(++searchGeneration);
  try {
    const results = await invoke<SimilarityResults>(Invokes.FindSimilarImages, { path, photos });
    if (!unchanged()) return false;
    useLibraryStore.setState({ similaritySearch: toSimilaritySearch('image', path, results) });
    return true;
  } catch (err) {
    reportError(err);
    return false;
  }
}

export function clearSimilaritySearch() {
  searchGeneration++;
  useLibraryStore.setState({ similaritySearch: null });
}
