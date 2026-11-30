//! UI-free editor layer for Pixel Studio: document model, tape brushes, screen
//! capture, OS shell registration and system font discovery. Shared by the Slint
//! app (`studio-app`) and the AcmeUI prototype (`studio-gui-acme`).

pub mod capture;
pub mod doc;
pub mod fonts;
pub mod shell;
pub mod tape;
