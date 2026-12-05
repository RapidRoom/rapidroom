import { invoke } from '@tauri-apps/api/core';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { SimilaritySearch, useLibraryStore } from '../store/useLibraryStore';

interface SimilarityResults {
  matches: Array<{ path: string; score: number }>;
  indexed: number;
  total: number;
}

const AI_SEARCH_UNAVAILABLE = 'ai-search-unavailable';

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

/** Ranks the photos in the current view by how well they match `query`. Runs on this machine. */
export async function searchByDescription(query: string): Promise<boolean> {
  const trimmed = query.trim();
  if (!trimmed) return false;
  const paths = useLibraryStore.getState().imageList.map((image) => image.path);
  try {
    const results = await invoke<SimilarityResults>(Invokes.SearchImagesByText, { query: trimmed, paths });
    useLibraryStore.setState({ similaritySearch: toSimilaritySearch('text', trimmed, results) });
    return true;
  } catch (err) {
    reportError(err);
    return false;
  }
}

/** Shows the photos in the current view that look like `path`, most similar first. */
export async function findSimilar(path: string): Promise<boolean> {
  const paths = useLibraryStore.getState().imageList.map((image) => image.path);
  try {
    const results = await invoke<SimilarityResults>(Invokes.FindSimilarImages, { path, paths });
    useLibraryStore.setState({ similaritySearch: toSimilaritySearch('image', path, results) });
    return true;
  } catch (err) {
    reportError(err);
    return false;
  }
}

export function clearSimilaritySearch() {
  useLibraryStore.setState({ similaritySearch: null });
}
