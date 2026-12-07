
use super::*;

#[test]
fn incomplete_listing_preserves_embeddings_and_complete_pruning_is_dirty() {
    let mut store = embeddings::FolderEmbeddings::default();
    let fingerprint = embeddings::Fingerprint {
        size: 1,
        modified_ns: 1,
    };
    let vector = vec![1.0; embeddings::EMBEDDING_DIM];
    store.insert("keep.jpg".into(), fingerprint, &vector);
    store.insert("other.jpg".into(), fingerprint, &vector);
    let names = HashSet::from(["keep.jpg".to_string()]);

    assert!(!prune_embeddings(&mut store, &names, false));
    assert_eq!(store.len(), 2);
    assert!(prune_embeddings(&mut store, &names, true));
    assert_eq!(store.len(), 1);
    assert!(!prune_embeddings(&mut store, &names, true));
}
