use std::sync::Arc;

use rmcp::model::{Tool, ToolAnnotations};
use serde_json::{Map, Value, json};

fn schema(value: Value) -> Arc<Map<String, Value>> {
    Arc::new(value.as_object().cloned().unwrap_or_default())
}

pub fn tools(count: usize) -> Vec<Tool> {
    let base = [
        Tool::new(
            "fixture_search",
            "Search deterministic fixture records. Used for local catalog and invocation tests.",
            schema(json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Literal query text"}
                },
                "required": ["query"]
            })),
        )
        .with_annotations(ToolAnnotations::new().read_only(true)),
        Tool::new(
            "fixture_write",
            "Write a deterministic fixture value. This can change external state.",
            schema(json!({
                "type": "object",
                "properties": {
                    "value": {"description": "Value to write"}
                }
            })),
        )
        .with_annotations(ToolAnnotations::new().read_only(false).destructive(false)),
        Tool::new(
            "fixture_large",
            "Return a deterministic structured array for output-budget experiments.",
            schema(json!({
                "type": "object",
                "properties": {
                    "items": {"type": "integer", "minimum": 0}
                }
            })),
        )
        .with_annotations(ToolAnnotations::new().read_only(true)),
    ];

    let mut tools: Vec<Tool> = base.into_iter().take(count).collect();
    for index in tools.len()..count {
        tools.push(
            Tool::new(
                format!("fixture_tool_{index:03}"),
                format!(
                    "Fixture tool {index} for testing a larger catalog without loading every schema."
                ),
                schema(json!({
                    "type": "object",
                    "properties": {
                        "value": {"type": "string"}
                    }
                })),
            )
            .with_annotations(ToolAnnotations::new().read_only(true)),
        );
    }
    tools
}
