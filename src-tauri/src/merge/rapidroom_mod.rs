use super::*;

/// Largest finished output kept in memory so a failed save can be retried
/// without rendering again. Larger outputs fall back to rendering on retry.
pub(super) const PENDING_OUTPUT_LIMIT: usize = 1 << 30;
/// Prefix of the error returned when the merged image is on disk but its
/// sidecar could not be written. Saving again completes the sidecar only.
pub const SIDECAR_INCOMPLETE: &str = "MERGE_SIDECAR_INCOMPLETE:";
/// Prefix of the error returned when the chosen or default folder cannot be
/// written to (Card mode, read-only, probe failed), before anything is rendered.
/// The app then asks for another folder.
pub const DESTINATION_UNWRITABLE: &str = "MERGE_DESTINATION_UNWRITABLE:";
pub(super) enum SaveStage {
    /// Rendered and encoded, not yet published.
    Rendered(PreparedOutput),
    /// The image exists at `path`; only its sidecar is missing.
    Published {
        path: PathBuf,
        sidecar: SidecarUpdate,
    },
}
/// Finished save work owned by the current merge generation.
pub(super) struct PendingSave {
    pub(super) settings: Value,
    pub(super) stage: SaveStage,
}
/// The live merge: its session and any finished output awaiting publication.
/// Replacing or discarding the merge drops both.
#[derive(Default)]
pub struct MergeSlot {
    pub(super) session: Option<Box<dyn MergeSession>>,
    pub(super) pending: Option<PendingSave>,
    /// Goes up when the merge is discarded or replaced. A cancelled save comes back only without that.
    pub(super) discards: u64,
}
impl MergeSlot {
    pub fn clear(&mut self) {
        self.session = None;
        self.pending = None;
        self.discards += 1;
    }
}
pub(super) fn probe_destination(directory: &Path) -> Result<(), String> {
    crate::library::file_ops::ensure_card_writable(directory)?;
    tempfile::NamedTempFile::new_in(directory)
        .map(drop)
        .map_err(|error| format!("Could not write to the merge destination: {error}"))
}
pub(super) fn sidecar_incomplete(path: &Path, error: &std::io::Error) -> String {
    format!(
        "{SIDECAR_INCOMPLETE}The merged image was saved as {}, but its settings could not be written: {error}. Save again to finish them; no second image will be written.",
        path.display()
    )
}
/// Saves the merge. A failed save keeps the session and the finished output, so
/// a retry publishes the same bytes without reading the sources again. If the
/// image is published but its sidecar is not, the retry writes only the sidecar.
pub(super) fn render_and_save_merge(
    slot: &Mutex<MergeSlot>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
) -> Result<String, String> {
    render_and_save_merge_with_limit(slot, settings, context, destination, PENDING_OUTPUT_LIMIT)
}
pub(super) fn render_and_save_merge_with_limit(
    slot: &Mutex<MergeSlot>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
    pending_limit: usize,
) -> Result<String, String> {
    let (mut session, mut pending, discards) = {
        let mut guard = slot.lock().unwrap();
        if (context.cancelled)() {
            return Err(CANCELLED.into());
        }
        if guard.session.is_none() && guard.pending.is_none() {
            return Err("The merge is no longer available to save.".into());
        }
        (guard.session.take(), guard.pending.take(), guard.discards)
    };

    let result = save_merge_step(
        &mut session,
        &mut pending,
        settings,
        context,
        destination,
        pending_limit,
    );
    if result.is_err() {
        let mut guard = slot.lock().unwrap();
        if guard.discards == discards {
            guard.session = session;
            guard.pending = pending;
        }
    }
    result
}
pub(super) fn save_merge_step(
    session: &mut Option<Box<dyn MergeSession>>,
    pending: &mut Option<PendingSave>,
    settings: &Value,
    context: &MergeContext,
    destination: Option<&Path>,
    pending_limit: usize,
) -> Result<String, String> {
    if let Some(PendingSave {
        settings: saved_settings,
        stage: SaveStage::Published { path, sidecar },
    }) = pending.as_ref()
    {
        if !path.is_file() {
            let message = format!(
                "The merged image {} was removed before its settings were written. Save again to write a new image.",
                path.display()
            );
            *pending = None;
            return Err(message);
        }
        if saved_settings == settings {
            complete_sidecar(path, sidecar).map_err(|error| sidecar_incomplete(path, &error))?;
            return Ok(path.to_string_lossy().into_owned());
        }
        // The settings changed after the partial save: that image stays on disk,
        // and the new settings become a new image.
        if let Err(error) = complete_sidecar(path, sidecar) {
            log::warn!(
                "Could not finish the sidecar of the earlier merge {}: {error}",
                path.display()
            );
        }
        *pending = None;
    }

    if let Some(directory) = destination {
        probe_destination(directory).map_err(|error| format!("{DESTINATION_UNWRITABLE}{error}"))?;
    }

    // Settings that changed since the output was rendered make it stale.
    if pending
        .as_ref()
        .is_some_and(|saved| saved.settings != *settings)
    {
        *pending = None;
    }
    if pending.is_none() {
        let session = session
            .as_mut()
            .ok_or("The merge is no longer available to save.")?;
        let output = session.render(settings, context)?;
        context.ensure_active()?;
        context.report("Saving...");
        *pending = Some(PendingSave {
            settings: settings.clone(),
            stage: SaveStage::Rendered(prepare_output(output)?),
        });
    }

    let Some(PendingSave {
        stage: SaveStage::Rendered(prepared),
        ..
    }) = pending.as_ref()
    else {
        unreachable!("a pending save is either published or rendered here")
    };
    if (context.cancelled)() {
        if prepared.size_bytes() > pending_limit {
            *pending = None;
        }
        return Err(CANCELLED.into());
    }
    let path = match publish_output(prepared, destination) {
        Ok(path) => path,
        Err(error) => {
            // Too large to hold for a retry: render again next time.
            if prepared.size_bytes() > pending_limit {
                *pending = None;
                return Err(format!(
                    "{error} This merge is too large to keep. Saving again renders it again from the source files, which must stay connected."
                ));
            }
            return Err(error);
        }
    };
    let sidecar = prepared.sidecar();
    let published = finish_published(path, sidecar, pending, settings);
    if published.is_ok() {
        *pending = None;
    }
    published
}
pub(super) fn finish_published(
    path: PathBuf,
    sidecar: SidecarUpdate,
    pending: &mut Option<PendingSave>,
    settings: &Value,
) -> Result<String, String> {
    match complete_sidecar(&path, &sidecar) {
        Ok(()) => Ok(path.to_string_lossy().into_owned()),
        Err(error) if sidecar.is_required() => {
            let message = sidecar_incomplete(&path, &error);
            *pending = Some(PendingSave {
                settings: settings.clone(),
                stage: SaveStage::Published { path, sidecar },
            });
            Err(message)
        }
        Err(error) => {
            log::warn!(
                "Could not write the merge sidecar for {}: {error}",
                path.display()
            );
            Ok(path.to_string_lossy().into_owned())
        }
    }
}
