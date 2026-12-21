use std::collections::BTreeMap;

use mcp_hub_core::{CatalogLimits, ServerConfig, ServerSupervisor, SkillStatus};

fn config(conflict: bool) -> ServerConfig {
    let mut args = vec![
        "--server-id".to_owned(),
        "fixture".to_owned(),
        "--tool-count".to_owned(),
        "3".to_owned(),
    ];
    if conflict {
        args.push("--skill-conflict".to_owned());
    }
    ServerConfig::Stdio {
        id: "fixture".into(),
        command: env!("CARGO_BIN_EXE_mcp-hub-fixture").into(),
        args,
        environment: BTreeMap::new(),
        enabled: true,
        timeout_ms: 5_000,
    }
}

#[tokio::test]
async fn discovers_static_paginated_skill_manifest() {
    let (server, snapshot) = ServerSupervisor::new()
        .connect_and_discover(&config(false), CatalogLimits::default())
        .await
        .unwrap();
    assert_eq!(snapshot.skills.len(), 2);
    let demo = snapshot
        .skills
        .iter()
        .find(|skill| skill.name == "fixture-demo")
        .unwrap();
    assert_eq!(demo.status, SkillStatus::Available);
    assert_eq!(
        demo.description.as_deref(),
        Some("Deterministic fixture skill")
    );
    assert_eq!(demo.files.len(), 2);
    assert_eq!(demo.files[0].sha256.as_deref().unwrap().len(), 64);
    server.cancel().await.unwrap();
}

#[tokio::test]
async fn traverses_dynamic_skill_directories() {
    let (server, snapshot) = ServerSupervisor::new()
        .connect_and_discover(&config(false), CatalogLimits::default())
        .await
        .unwrap();
    let live = snapshot
        .skills
        .iter()
        .find(|skill| skill.name == "fixture-live")
        .unwrap();
    assert_eq!(live.files.len(), 3);
    assert!(
        live.files
            .iter()
            .any(|file| file.relative_path == "references/today.txt")
    );
    assert!(live.files.iter().all(|file| {
        file.sha256
            .as_deref()
            .is_some_and(|digest| digest.len() == 64)
            && file.size.is_some()
    }));
    server.cancel().await.unwrap();
}

#[tokio::test]
async fn conflicting_manifest_marks_skill_unavailable() {
    let (server, snapshot) = ServerSupervisor::new()
        .connect_and_discover(&config(true), CatalogLimits::default())
        .await
        .unwrap();
    let demo = snapshot
        .skills
        .iter()
        .find(|skill| skill.name == "fixture-demo")
        .unwrap();
    assert_eq!(demo.status, SkillStatus::Conflict);
    assert!(
        demo.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("conflicting"))
    );
    server.cancel().await.unwrap();
}
