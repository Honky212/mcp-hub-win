pub mod catalog;
mod catalog_requests;
pub mod config;
pub mod error;
pub mod ipc;
pub mod model;
pub mod output;
pub mod policy;
mod raw_http;
mod raw_stdio;
pub mod rpc;
pub mod secrets;
pub mod server;
mod skill_manifest;
pub mod skills;

pub const PROTOCOL_VERSION: u32 = 1;

pub use catalog::CatalogStore;
pub use config::{Config, ConfigStore};
pub use error::{HubError, HubErrorCode, HubResult};
pub use ipc::{default_data_root, pipe_name, send_rpc};
pub use model::*;
pub use output::{InvocationService, ToolInvocation, bound_json};
pub use policy::{PolicyEngine, Rule};
pub use rpc::{
    RPC_MAX_MESSAGE_BYTES, RpcReply, RpcRequest, RpcRequestEnvelope, RpcResponseEnvelope,
};
pub use secrets::{MemorySecretStore, Redactor, SecretStore, WindowsCredentialStore};
pub use server::{ConnectedServer, ServerSupervisor};
pub use skills::{
    SkillExportFile, SkillExportItem, SkillExporter, SkillProfile, SkillProfileStore,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_is_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
    }
}
