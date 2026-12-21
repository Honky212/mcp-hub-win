use rmcp::ErrorData;
use rmcp::model::ErrorCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::Fixture;

pub(crate) const SKILLS_EXTENSION: &str =
    "io.modelcontextprotocol/skills";

const DEMO_SKILL: &str = "---\nname: fixture-demo\ndescription: Deterministic fixture skill\n---\n\n# Fixture Skill\nUse references/guide.txt.\n";
const DEMO_GUIDE: &str = "Deterministic guide for the fixture skill.\n";
const LIVE_SKILL: &str = "---\nname: fixture-live\ndescription: Dynamic fixture skill\n---\n\n# Live Fixture Skill\n";
const LIVE_NOTES: &str = "Dynamic notes for the live skill.\n";
const LIVE_TODAY: &str = "Today's dynamic reference.\n";

pub(crate) fn resource_text(uri: &str) -> Option<&'static str> {
    match uri {
        "skill://fixture-demo/SKILL.md" => Some(DEMO_SKILL),
        "skill://fixture-demo/references/guide.txt" => Some(DEMO_GUIDE),
        "skill://fixture-live/SKILL.md" => Some(LIVE_SKILL),
        "skill://fixture-live/notes.txt" => Some(LIVE_NOTES),
        "skill://fixture-live/references/today.txt" => Some(LIVE_TODAY),
        _ => None,
    }
}

pub(crate) fn handle(
    fixture: &Fixture,
    method: &str,
    params: Option<Value>,
) -> Result<Value, ErrorData> {
    let params = params.unwrap_or_else(|| json!({}));
    match method {
        "skills/list" => Ok(list_skills(fixture, &params)),
        "resources/directory/read" => read_directory(&params),
        _ => Err(ErrorData::new(
            ErrorCode::METHOD_NOT_FOUND,
            format!("unsupported fixture custom method {method}"),
            None,
        )),
    }
}

fn list_skills(fixture: &Fixture, params: &Value) -> Value {
    match params.get("cursor").and_then(Value::as_str) {
        None => {
            let mut demo_files = vec![manifest_file(
                "skill://fixture-demo/SKILL.md",
                DEMO_SKILL,
            )];
            if fixture.skill_conflict() {
                let mut conflicting = manifest_file(
                    "skill://fixture-demo/SKILL.md",
                    DEMO_SKILL,
                );
                conflicting["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
                demo_files.push(conflicting);
            } else {
                demo_files.push(manifest_file(
                    "skill://fixture-demo/references/guide.txt",
                    DEMO_GUIDE,
                ));
            }
            json!({
                "ttlMs": 0,
                "cacheScope": "private",
                "skills": [{
                    "uri": "skill://fixture-demo/SKILL.md",
                    "frontmatter": {
                        "name": "fixture-demo",
                        "description": "Deterministic fixture skill"
                    },
                    "resources": demo_files
                }],
                "nextCursor": "skills-2"
            })
        }
        Some("skills-2") => json!({
            "ttlMs": 0,
            "cacheScope": "private",
            "skills": [{
                "uri": "skill://fixture-live/SKILL.md",
                "frontmatter": {
                    "name": "fixture-live",
                    "description": "Dynamic fixture skill"
                },
                "resources": "dynamic"
            }]
        }),
        Some(cursor) => json!({
            "skills": [],
            "debugInvalidCursor": cursor
        }),
    }
}

fn read_directory(params: &Value) -> Result<Value, ErrorData> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| ErrorData::invalid_params("missing uri", None))?;
    let cursor = params.get("cursor").and_then(Value::as_str);
    match (uri, cursor) {
        ("skill://fixture-live", None) => Ok(json!({
            "ttlMs": 0,
            "cacheScope": "private",
            "resources": [
                manifest_file("skill://fixture-live/SKILL.md", LIVE_SKILL),
                {
                    "uri": "skill://fixture-live/references",
                    "name": "references",
                    "mimeType": "inode/directory"
                }
            ],
            "nextCursor": "dir-2"
        })),
        ("skill://fixture-live", Some("dir-2")) => Ok(json!({
            "ttlMs": 0,
            "cacheScope": "private",
            "resources": [
                manifest_file("skill://fixture-live/notes.txt", LIVE_NOTES)
            ]
        })),
        ("skill://fixture-live/references", None) => Ok(json!({
            "ttlMs": 0,
            "cacheScope": "private",
            "resources": [
                manifest_file(
                    "skill://fixture-live/references/today.txt",
                    LIVE_TODAY
                )
            ]
        })),
        _ => Err(ErrorData::resource_not_found(
            format!("unknown fixture skill directory {uri}"),
            None,
        )),
    }
}

fn manifest_file(uri: &str, content: &str) -> Value {
    let bytes = content.as_bytes();
    json!({
        "uri": uri,
        "name": uri.rsplit('/').next().unwrap_or(uri),
        "mimeType": "text/plain",
        "size": bytes.len(),
        "digest": format!("sha256:{:x}", Sha256::digest(bytes))
    })
}
