use rmcp::ServiceExt;
use rmcp::transport::TokioChildProcess;

#[tokio::test]
async fn gateway_initializes_and_exposes_four_tools() {
    let transport = TokioChildProcess::new(tokio::process::Command::new(env!(
        "CARGO_BIN_EXE_mcp-hub-gateway"
    )))
    .unwrap();
    let client = ().serve(transport).await.unwrap();
    let tools = client.peer().list_all_tools().await.unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool.name.as_ref())
            .collect::<Vec<_>>(),
        ["hub_search", "hub_inspect", "hub_call", "hub_read"]
    );
    client.cancel().await.unwrap();
}
