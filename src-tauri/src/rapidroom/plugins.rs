#[cfg(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
use tauri::Manager;

pub(crate) fn configure(
    builder: tauri::Builder<tauri::Wry>,
    is_headless: bool,
) -> tauri::Builder<tauri::Wry> {
    #[cfg(all(target_os = "linux", feature = "native-ui-test"))]
    let mut builder = builder;
    #[cfg(not(all(target_os = "linux", feature = "native-ui-test")))]
    let _ = is_headless;

    // The native smoke harness opts in explicitly. Ordinary builds do not
    // include the driver, and headless export/benchmark never starts it.
    #[cfg(all(target_os = "linux", feature = "native-ui-test"))]
    if !is_headless && let Ok(port) = std::env::var("RAPIDROOM_NATIVE_UI_TEST_PORT") {
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .expect("RAPIDROOM_NATIVE_UI_TEST_PORT must be a nonzero u16");
        builder = builder.plugin(tauri_plugin_wdio_webdriver::init_with_port(port));
        builder = builder.plugin(
            tauri::plugin::Builder::<_, ()>::new("native-ui-smoke-observer")
                .js_init_script(
                    r#"(() => {
                        const errors = window.__RAPIDROOM_SMOKE_ERRORS__ = [];
                        const record = value => {
                            if (errors.length < 200) errors.push(String(value));
                        };
                        window.addEventListener('error', event => record(event.message));
                        window.addEventListener('unhandledrejection', event => record(event.reason));
                        const original = console.error;
                        console.error = (...args) => {
                            record(args.join(' '));
                            original.apply(console, args);
                        };
                    })();"#,
                )
                .build(),
        );
    }

    builder
}

#[cfg(target_os = "linux")]
pub(crate) fn set_process_name() {
    // Window class and Wayland app ID, so desktops match RapidRoom.desktop, not RapidRAW's.
    gtk::glib::set_prgname(Some("RapidRoom"));
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn single_instance<R, F>(callback: F) -> tauri::plugin::TauriPlugin<R>
where
    R: tauri::Runtime,
    F: FnMut(&tauri::AppHandle<R>, Vec<String>, String) + Send + Sync + 'static,
{
    tauri_plugin_single_instance::Builder::new()
        .dbus_id("io.github.RapidRoom.RapidRoom")
        .callback(callback)
        .build()
}

#[cfg(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub(crate) fn manage_terminal(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder.manage(crate::platform::terminal_pty::Sessions::default())
}

#[cfg(not(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
pub(crate) fn manage_terminal(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
}

#[cfg(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub(crate) fn close_terminal_sessions(app_handle: &tauri::AppHandle) {
    app_handle
        .state::<crate::platform::terminal_pty::Sessions>()
        .close_all();
}

#[cfg(not(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
pub(crate) fn close_terminal_sessions(_app_handle: &tauri::AppHandle) {}

#[cfg(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
pub(crate) fn lock_terminal_sessions(app_handle: &tauri::AppHandle) {
    app_handle
        .state::<crate::platform::terminal_pty::Sessions>()
        .lock();
}

#[cfg(not(all(
    feature = "terminal",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
)))]
pub(crate) fn lock_terminal_sessions(_app_handle: &tauri::AppHandle) {}
