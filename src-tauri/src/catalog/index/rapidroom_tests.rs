thread_local! {
    /// Makes this test's thread see no catalog, like a headless run.
    pub(crate) static NOT_RUNNING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn catalog_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static DIRECTORY: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let guard = LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let directory = DIRECTORY.get_or_init(|| tempfile::tempdir().unwrap());
    crate::catalog::index::init(&directory.path().join("catalog"));
    guard
}
