use std::collections::HashSet;
use std::sync::Mutex;

use rmcp::model::{
    ClientJsonRpcMessage, ClientNotification, JsonRpcMessage, RequestId, ServerJsonRpcMessage,
    ServerNotification, ServerRequest,
};
use serde_json::Value;

pub(crate) const RAW_CATALOG_RESULT: &str = "mcp-hub.raw-catalog-result";

pub(crate) type RawMessage = JsonRpcMessage<ServerRequest, Value, ServerNotification>;

#[derive(Default)]
pub(crate) struct CatalogRequests {
    pending: Mutex<HashSet<RequestId>>,
}

impl CatalogRequests {
    pub(crate) fn sent(&self, message: &ClientJsonRpcMessage) {
        match message {
            ClientJsonRpcMessage::Request(request)
                if matches!(
                    request.request.method(),
                    "skills/list" | "resources/directory/read"
                ) =>
            {
                self.pending
                    .lock()
                    .expect("catalog request mutex poisoned")
                    .insert(request.id.clone());
            }
            ClientJsonRpcMessage::Notification(notification)
                if let ClientNotification::CancelledNotification(cancel) =
                    &notification.notification
                    && let Some(id) = &cancel.params.request_id =>
            {
                self.pending
                    .lock()
                    .expect("catalog request mutex poisoned")
                    .remove(id);
            }
            _ => {}
        }
    }

    pub(crate) fn pending(&self) -> bool {
        !self
            .pending
            .lock()
            .expect("catalog request mutex poisoned")
            .is_empty()
    }

    fn take(&self, id: &RequestId) -> bool {
        let mut pending = self.pending.lock().expect("catalog request mutex poisoned");
        pending.remove(id)
            || matches!(
                id,
                RequestId::String(id)
                    if id.parse().is_ok_and(|id| pending.remove(&RequestId::Number(id)))
            )
    }

    pub(crate) fn preserve(&self, message: &mut RawMessage) -> bool {
        match message {
            JsonRpcMessage::Response(response) if self.take(&response.id) => {
                let fields = [(RAW_CATALOG_RESULT.to_owned(), response.result.take())];
                response.result = Value::Object(fields.into_iter().collect());
                true
            }
            JsonRpcMessage::Error(error) => {
                if let Some(id) = &error.id {
                    self.take(id);
                }
                false
            }
            _ => false,
        }
    }

    pub(crate) fn decode(
        &self,
        mut message: RawMessage,
    ) -> serde_json::Result<ServerJsonRpcMessage> {
        self.preserve(&mut message);
        Ok(match message {
            JsonRpcMessage::Response(response) => {
                JsonRpcMessage::response(serde_json::from_value(response.result)?, response.id)
            }
            JsonRpcMessage::Request(request) => JsonRpcMessage::Request(request),
            JsonRpcMessage::Notification(notification) => {
                JsonRpcMessage::Notification(notification)
            }
            JsonRpcMessage::Error(error) => JsonRpcMessage::Error(error),
        })
    }
}
