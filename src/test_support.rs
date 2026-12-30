//! Shared helpers of tests that need the official data.
use std::path::{Path, PathBuf};

pub(crate) fn data() -> PathBuf {
    std::env::var_os("ZERQON_TEST_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".cache/vanilla/26.3"))
}

pub(crate) fn items() -> zerqon_inventory::ItemCatalog {
    zerqon_inventory::ItemCatalog::load(&data()).expect("official item data")
}
