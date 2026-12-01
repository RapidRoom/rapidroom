pub(crate) mod adjustments;
pub(crate) mod masks;

/// Accepts the bounded ASCII identifiers used for masks, presets and revisions.
pub(crate) fn valid_opaque_id(value: &str) -> bool {
    value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.'))
}
