use lsp_types::request::CallHierarchyOutgoingCalls;
use lsp_types::{CallHierarchyOutgoingCall, CallHierarchyOutgoingCallsParams};

use crate::document::ToRangeExt;
use crate::server::api::call_hierarchy::{convert_to_lsp_item, resolve_item_location};
use crate::server::api::traits::{
    BackgroundRequestHandler, RequestHandler, RetriableRequestHandler,
};
use crate::session::SessionSnapshot;
use crate::session::client::Client;

/// Handles a `callHierarchy/outgoingCalls` request.
pub(crate) struct CallHierarchyOutgoingCallsRequestHandler;

impl RequestHandler for CallHierarchyOutgoingCallsRequestHandler {
    type RequestType = CallHierarchyOutgoingCalls;
}

impl BackgroundRequestHandler for CallHierarchyOutgoingCallsRequestHandler {
    fn run(
        snapshot: &SessionSnapshot,
        _client: &Client,
        params: CallHierarchyOutgoingCallsParams,
    ) -> crate::server::Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let encoding = snapshot.position_encoding();
        let mut results = vec![];

        for db in snapshot.projects() {
            let Some((file, offset)) = resolve_item_location(db, &params.item, encoding) else {
                continue;
            };
            for outgoing in ty_ide::call_hierarchy_outgoing(db, file, offset) {
                let Some(to) = convert_to_lsp_item(db, outgoing.to, encoding) else {
                    continue;
                };
                let from_ranges: Vec<_> = outgoing
                    .from_ranges
                    .iter()
                    .filter_map(|r| r.to_lsp_range(db, file, encoding))
                    .map(|r| r.local_range())
                    .collect();
                results.push(CallHierarchyOutgoingCall { to, from_ranges });
            }
        }

        if results.is_empty() {
            Ok(None)
        } else {
            Ok(Some(results))
        }
    }
}

impl RetriableRequestHandler for CallHierarchyOutgoingCallsRequestHandler {}
