//! The co-admin's side of a headless host: the HTTP client for its `/admin`
//! routes, and what a co-admin does that the routes do not do for them.
//!
//! The host's side is `crate::admin`. Whether a change is allowed and what an
//! apply means is decided there; this module asks for it and reads the answer.
//! `lerevar-cli admin` and the desktop app's co-admin page are both built on it.

pub mod archive;
pub mod client;
mod host_text;
pub mod load_order;
pub mod problem;
mod repack;
pub mod saved_hosts;
pub mod scripts;
pub mod server;
pub mod servers;
pub mod settings;
pub mod undo;
pub mod upload;

pub use archive::package_name_from_archive;
pub use client::{AdminClient, Response, Takes};
pub use host_text::host_words;
pub use problem::{AdminProblem, AdminProblemKind};
pub use saved_hosts::{AdminAddress, FoundAddress, JoinedServer, SavedHost, SavedHosts};
pub use upload::{open_for_host, AdminUploads, ChosenArchive, ADMIN_UPLOAD_EVENT};
