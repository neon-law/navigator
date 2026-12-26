//! The `navigator` library: Projects, their Jujutsu repositories, the offline
//! `validate` gate, and the site client those commands speak through.
//!
//! The `navigator` binary is a thin `main` over [`commands::main`], so a host
//! other than the terminal (the menu-bar app) links the same rules.
//! `hudson` and `scorpio` reuse the shared modules from here rather
//! than keep second copies.

pub mod answers_file;
pub(crate) mod archive_receipts;
pub mod atomic_directory;
pub mod attorney_rates;
mod audiobook;
pub mod authorities;
pub mod billing;
pub mod blog;
pub mod closing_trailer;
pub mod commands;
mod counsel;
pub mod credentials;
pub mod document_deletion;
pub mod document_layout;
pub mod document_moves;
mod document_packets;
pub mod document_pull;
pub mod document_read;
pub mod document_reconcile;
mod document_sanitize;
pub mod document_sync;
pub mod docusign_contacts;
pub mod feedback_scan;
mod files;
pub mod forgejo_exchange;
pub mod forgejo_release;
pub mod github_setup;
pub mod glossary;
pub mod host;
pub mod legal_plans;
pub mod letterhead;
pub mod login;
pub mod matter_site;
mod media_transcribe;
pub mod palette;
pub mod pii_audit;
pub mod projects;
pub mod release;
pub mod release_check;
pub mod release_default_tag;
pub mod release_pins;
pub mod release_version;
pub mod remote;
pub mod scraper_config;
pub mod serving_host;
pub mod site_asset;
pub mod slugless_mail_repair;
pub mod snapshot_audit;
mod source_format;
#[cfg(test)]
mod test_paths;
pub mod upload_slug;
mod video_prepare;

pub use commands::{
    append_skill_pin_findings, cli_version, diagnostic_line, display_version, fix_directory,
    gate_root, navigator_command, published_cli_version, run_tracked_files_gate,
};

pub mod assumptions;
pub mod clause_usage;
pub mod conflict_check;
pub mod downloads;
pub mod inbox;
pub mod inbox_import;
pub mod lsp_download;
pub mod mail;

pub use commands::{concise_help, parse_asset_kind, HostOpt};
pub mod docusign;
pub mod firm_admin;
pub mod firm_forgejo;
mod form_command;
mod form_washington;
mod form_washoe_d4;
pub mod forms_render;
pub mod notation_import;
pub mod notation_kinds;
pub mod notation_render;
pub mod person;
pub mod rendering_letterhead;
