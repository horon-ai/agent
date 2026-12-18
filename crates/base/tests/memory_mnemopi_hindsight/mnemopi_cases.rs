//! Mnemopi legacy-provenance compatibility cases for the shared
//! `memory_mnemopi_hindsight` integration target.

use horon_agent_base::config::{MnemopiConfig, MnemopiLlmMode, MnemopiScoping};
use horon_agent_base::memory_backends::{ProjectIdentity, mnemopi};

use super::EnvHomeGuard;

#[path = "mnemopi_cases/storage_compat.rs"]
mod storage_compat;

fn mnemopi_test_config() -> MnemopiConfig {
    MnemopiConfig {
        scoping: MnemopiScoping::PerProject,
        no_embeddings: true,
        llm_mode: MnemopiLlmMode::None,
        ..Default::default()
    }
}

fn mnemopi_project_banks() -> (tempfile::TempDir, mnemopi::schema::ResolvedMnemopiBanks, MnemopiConfig) {
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let config = mnemopi_test_config();
    let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config).unwrap();
    (project, banks, config)
}
