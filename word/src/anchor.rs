//! Stable source anchors for imported Word blocks.

/// Build the deterministic fallback anchor used when a Word paragraph does
/// not carry an explicit `w14:paraId`.
#[must_use]
pub fn block_anchor(part_uri: &str, kind: &str, ordinal: usize) -> String {
    format!("{part_uri}:{kind}:{ordinal}")
}
