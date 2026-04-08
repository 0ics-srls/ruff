use lsp_types::{CallHierarchyItem, SymbolKind};
use ruff_db::files::{File, system_path_to_file, vendored_path_to_file};
use ruff_db::system::SystemPathBuf;
use ruff_text_size::TextSize;
use ty_project::ProjectDatabase;

use crate::PositionEncoding;
use crate::document::{PositionExt, ToRangeExt};
use crate::system::file_to_url;

/// Shared handler for incoming and outgoing call hierarchy requests.
///
/// `hierarchy_calls` should be either `ty_ide::call_hierarchy_incoming`
/// or `ty_ide::call_hierarchy_outgoing`, wrapped appropriately.
pub(crate) fn resolve_item_location(
    db: &ProjectDatabase,
    item: &CallHierarchyItem,
    encoding: PositionEncoding,
) -> Option<(File, TextSize)> {
    let system_path = SystemPathBuf::from_path_buf(item.uri.to_file_path().ok()?).ok()?;

    let file = if let Some(ref vendored_root) = ty_ide::cached_vendored_root(db)
        && let Some(vendored_path) = ty_ide::map_system_to_vendored(vendored_root, &system_path)
    {
        match vendored_path_to_file(db, vendored_path) {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(
                    "Could not resolve call hierarchy item location \
                     for vendored file path `{vendored_path}`: {err}"
                );
                return None;
            }
        }
    } else {
        match system_path_to_file(db, &system_path) {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(
                    "Could not resolve call hierarchy item location \
                     for system file path `{system_path}`: {err}"
                );
                return None;
            }
        }
    };

    let offset = item
        .selection_range
        .start
        .to_text_size(db, file, &item.uri, encoding)?;
    Some((file, offset))
}

pub(crate) fn convert_to_lsp_item(
    db: &ProjectDatabase,
    item: ty_ide::CallHierarchyItem,
    encoding: PositionEncoding,
) -> Option<CallHierarchyItem> {
    let uri = file_to_url(db, item.file)?;
    let full_range = item.full_range.to_lsp_range(db, item.file, encoding)?;
    let selection_range = item.selection_range.to_lsp_range(db, item.file, encoding)?;

    Some(CallHierarchyItem {
        name: item.name.into(),
        kind: SymbolKind::FUNCTION,
        tags: None,
        detail: item.detail,
        uri,
        range: full_range.local_range(),
        selection_range: selection_range.local_range(),
        data: None,
    })
}
