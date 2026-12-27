#![forbid(unsafe_code)]

//! Lied — sheet music management tool.
//!
//! This crate is the application core: configuration, error handling,
//! the route trees (`/admin`, `/v1`, WebDAV, infra), and the wiring for
//! Postgres + MinIO (S3-compatible) clients.

pub mod auth;
pub mod config;
pub mod domain;
pub mod error;
pub mod file_history;
pub mod file_service;
pub mod listing;
pub mod pagination;
pub mod routes;
pub mod slug;
pub mod state;
pub mod storage;
pub mod telemetry;
pub mod webdav;
