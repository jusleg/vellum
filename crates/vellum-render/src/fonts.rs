//! Bundled SIL OFL 1.1 fonts for bit-for-bit deterministic rendering.
//!
//! Hard invariant: NEVER call `fontdb::Database::load_system_fonts()`. All text
//! rendering uses exclusively the four static TrueType faces embedded via
//! `include_bytes!`.

use std::sync::Arc;

use resvg::usvg::fontdb;

pub const SANS_FAMILY: &str = "IBM Plex Sans";
pub const MONO_FAMILY: &str = "JetBrains Mono";

const IBM_PLEX_SANS_REGULAR: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf");
const IBM_PLEX_SANS_BOLD: &[u8] = include_bytes!("../assets/fonts/IBMPlexSans-Bold.ttf");
const JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_BOLD: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf");

/// Builds a font database populated strictly with bundled open-licensed fonts.
pub fn build_bundled_fontdb() -> Arc<fontdb::Database> {
    let mut db = fontdb::Database::new();
    db.load_font_data(IBM_PLEX_SANS_REGULAR.to_vec());
    db.load_font_data(IBM_PLEX_SANS_BOLD.to_vec());
    db.load_font_data(JETBRAINS_MONO_REGULAR.to_vec());
    db.load_font_data(JETBRAINS_MONO_BOLD.to_vec());

    db.set_sans_serif_family(SANS_FAMILY);
    db.set_monospace_family(MONO_FAMILY);
    db.set_serif_family(SANS_FAMILY);
    db.set_cursive_family(SANS_FAMILY);
    db.set_fantasy_family(SANS_FAMILY);

    Arc::new(db)
}
