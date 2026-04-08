use lsp_types::request::CallHierarchyIncomingCalls;
use lsp_types::{CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams};

use crate::document::ToRangeExt;
use crate::server::api::call_hierarchy::{convert_to_lsp_item, resolve_item_location};
use crate::server::api::traits::{
    BackgroundRequestHandler, RequestHandler, RetriableRequestHandler,
};
use crate::session::SessionSnapshot;
use crate::session::client::Client;

/// Handles a `callHierarchy/incomingCalls` request.
pub(crate) struct CallHierarchyIncomingCallsRequestHandler;

impl RequestHandler for CallHierarchyIncomingCallsRequestHandler {
    type RequestType = CallHierarchyIncomingCalls;
}

impl BackgroundRequestHandler for CallHierarchyIncomingCallsRequestHandler {
    fn run(
        snapshot: &SessionSnapshot,
        _client: &Client,
        params: CallHierarchyIncomingCallsParams,
    ) -> crate::server::Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let encoding = snapshot.position_encoding();
        let mut results = vec![];

        for db in snapshot.projects() {
            let Some((file, offset)) = resolve_item_location(db, &params.item, encoding) else {
                continue;
            };
            for incoming in ty_ide::call_hierarchy_incoming(db, file, offset) {
                let Some(from) = convert_to_lsp_item(db, incoming.from, encoding) else {
                    continue;
                };
                let from_ranges: Vec<_> = incoming
                    .from_ranges
                    .iter()
                    .filter_map(|r| r.to_lsp_range(db, file, encoding))
                    .map(|r| r.local_range())
                    .collect();
                results.push(CallHierarchyIncomingCall {
                    from,
                    from_ranges,
                });
            }
        }

        if results.is_empty() {
            Ok(None)
        } else {
            Ok(Some(results))
        }
    }
}

impl RetriableRequestHandler for CallHierarchyIncomingCallsRequestHandler {}
