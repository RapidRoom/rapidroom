macro_rules! commands {
    ($($upstream:tt)*) => {{
        fn typed<F: Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static>(f: F) -> F {
            f
        }
        let handler = typed(tauri::generate_handler![
            $($upstream)*
            crate::library::culling_preview::begin_culling_preview_batch,
            crate::rapidroom::print_proof::validate_print_profile,
            crate::library::culling_preview::set_culling_retain_path,
            crate::rapidroom::focus_map::compute_focus_map,
            crate::metadata::af_points::get_af_areas,
            crate::metadata::rapidroom_location::place_photos,
            crate::metadata::rapidroom_places::list_photos_below,
            crate::metadata::rapidroom_places::read_photo_moments,
            crate::metadata::rapidroom_places::read_gpx_points,
            crate::library::focus_score::request_focus_scores,
            crate::render::commands::generate_culling_preview_for_path,
            crate::render::commands::warm_culling_decode,
            crate::integrations::mcp_control::mcp_control_status,
            crate::integrations::mcp_control::set_mcp_enabled,
            crate::decode::apple_raw::is_raw9_available,
            crate::ai::denoising::create_denoise_job,
            crate::ai::denoising::cancel_denoise,
            crate::ai::denoising::apply_denoising,
            crate::ai::denoising::batch_denoise_images,
            crate::ai::okeinla_denoise::okeinla_model_installed,
            crate::ai::rapidroom_denoise_methods::denoise_sensor_methods,
            crate::ai::denoising::queue::set_denoise_mark,
            crate::ai::denoising::queue::denoise_mark_status,
            crate::ai::denoising::queue::denoise_queue_paths,
            crate::ai::denoising::queue::run_denoise_queue,
            crate::ai::denoising::save_denoised_image,
            crate::decode::rapidroom_card_preview::get_card_preview,
            crate::export::export_recipes::get_export_recipes,
            crate::export::rapidroom_export::check_export_gpu_limit,
            crate::export::rapidroom_clipboard::copy_picture_to_clipboard,
            crate::library::file_ops::set_card_browse_root,
            crate::library::rapidroom_eject::removable_import_source,
            crate::library::folder_counts::count_folder_photos,
            crate::library::file_ops::preview_rename_files,
            crate::library::file_ops::get_last_rename,
            crate::library::file_ops::undo_last_rename,
            crate::library::albums::get_albums_snapshot,
            crate::library::albums::list_smart_album_images,
            crate::library::file_ops::instagram_export_folder,
            crate::library::file_ops::open_export_folder,
            crate::platform::terminal::open_terminal_here,
            crate::platform::terminal::lock_terminal_for_cloud_session,
            crate::platform::terminal::is_terminal_supported,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal::launch_terminal_agent,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal::terminal_agent_command,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal_pty::pty_open,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal_pty::pty_write,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal_pty::pty_resize,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal_pty::pty_ack,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal_pty::pty_detach,
            #[cfg(all(
                feature = "terminal",
                any(target_os = "linux", target_os = "macos", target_os = "windows")
            ))]
            crate::platform::terminal_pty::pty_close,
            crate::library::sidecars::import_xmp_adjustments_for_image,
            crate::library::sidecars::import_matching_xmp_sidecars_in_folder,
            crate::library::sidecars::read_compare_adjustments,
            crate::library::sidecars::get_default_raw_lens_adjustments,
            crate::library::preset_application::load_applied_preset,
            crate::library::preset_application::save_applied_preset,
            crate::library::rapidroom_batch_styles::read_batch_style_photo,
            crate::library::rapidroom_batch_styles::write_batch_style_photos,
            crate::library::rapidroom_batch_undo::count_batch_edits,
            crate::library::rapidroom_batch_undo::swap_batch_edits,
            crate::library::rapidroom_write_batch::write_photo_first,
            crate::library::rapidroom_copy_undo::are_gone_from,
            crate::library::rapidroom_copy_undo::undo_copied_files,
            crate::library::rapidroom_copy_undo::undo_copied_folder,
            crate::library::rapidroom_file_ops::move_undo::undo_merged_moves,
            crate::library::rapidroom_file_ops::take_rename_notices,
            crate::library::rapidroom_own_files::take_damaged_files,
            crate::library::rapidroom_file_ops::rename_undo::photo_stamps,
            crate::library::rapidroom_file_ops::rename_undo::take_back_rename,
            crate::library::rapidroom_file_ops::rename_undo::remove_empty_folders,
            crate::library::rapidroom_history::read_edit_history,
            crate::library::rapidroom_history::save_metadata_and_edit_history,
            crate::export::export_framing::get_instagram_framing_preview,
            crate::export::export_framing::save_instagram_framing,
            crate::library::presets::export_lightroom_preset,
            crate::library::thumbnails::get_thumbnail_cache_usage,
            crate::integrations::immich::rapidroom_exports::clear_immich_exports,
            crate::library::jpeg_culling::write_jpeg_metadata_for_paths,
            crate::library::jpeg_culling::undo_jpeg_metadata_write,
            crate::library::photo_stacks::edit_photo_stack,
            crate::library::photo_stacks::stack_member_paths,
            crate::library::photo_stacks::preview_photo_stacks,
            crate::library::photo_stacks::apply_photo_stacks,
            crate::library::photo_stacks::restore_photo_stacks,
            crate::library::capture_dates::restore_capture_times,
            crate::library::history::snapshot_put_back,
            crate::integrations::lightroom::collections::preview_lightroom_collections,
            crate::integrations::lightroom::collections::import_lightroom_collections,
            crate::integrations::lightroom::develop::preview_lightroom_develop,
            crate::integrations::lightroom::develop::import_lightroom_develop,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::validate_mcp_adjustments,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::create_mcp_virtual_copy,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::set_mcp_image_metadata,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::ui_response,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::sync_editor_state,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::clear_editor_session,
            #[cfg(feature = "mcp")]
            crate::integrations::mcp::mcp_status,
        ]);
        // Backend guard for offline browsing: file-writing commands that name a path inside a
        // folder shown from its offline snapshot are refused before they run.
        move |invoke: tauri::ipc::Invoke<tauri::Wry>| {
            if let Some(reason) = crate::library::offline::refuse_offline_invoke(&invoke.message) {
                invoke.resolver.reject(reason);
                return true;
            }
            handler(invoke)
        }
    }};
}

pub(crate) use commands;
