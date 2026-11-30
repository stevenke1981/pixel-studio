//! AcmeUI prototype of the Pixel Studio editor. The document model lives in
//! `studio-editor`; this crate adds the AcmeUI view, messages and host bridge.

pub mod app;
pub mod canvas;
pub mod chrome;
pub mod contracts;
pub mod host;
pub mod model;
#[cfg(windows)]
pub mod native_window;
pub mod strings;
pub mod update;
pub mod view;
