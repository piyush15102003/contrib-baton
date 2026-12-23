//! contrib-baton-core: all the logic. The command-line crate is a thin shell around this.

pub mod github;
pub mod issues;
pub mod issues_stage;
pub mod model;
pub mod policy;
pub mod policy_stage;
pub mod report_model;
pub mod run;
pub mod score;
pub mod stack;
pub mod store;
pub mod turns;

pub use run::{FatalError, RunConfig, run};
