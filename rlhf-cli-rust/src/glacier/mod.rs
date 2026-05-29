//! Glacier video-routing CLI surface. Sibling to the LLM-training `cmd::` tree;
//! shares the same crate infrastructure (`db`, `paths`, `launcher`, `events`).
//! See `docs/RLHF_CLI_DEMO.md` and the project plan for the full 8-command flow.

pub mod dashboard;
pub mod eval_phase2;
pub mod export_dpo;
pub mod export_evals;
pub mod export_sft;
pub mod feedback_cli;
pub mod feedback_parser;
pub mod generate_mock_runs;
pub mod import_prompts;
pub mod ingest_feedback;
pub mod init;
pub mod intent_heuristic;
pub mod list_models;
pub mod list_prompts;
pub mod recommend;
pub mod report;
pub mod schemas;
pub mod score_rewards;
pub mod seed_demo_data;
pub mod status;
pub mod train_dpo;
pub mod train_sft;
pub mod update_routing_stats;
pub mod use_case_heuristic;
pub mod validate;
