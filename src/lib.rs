//! egui on Wayland without winit: xdg windows and wlr-layer-shell surfaces,
//! through smithay-client-toolkit and wgpu. Shared by stickynotes and
//! launcher (~/Repositories), so a fix here reaches both.
//!
//! Also shared helpers for those apps: `snapshot` draws a UI off screen to a
//! PNG with the same GPU path; `theme` gives the Quickshell bar's colors and
//! font; `icons` finds and loads icons from the icon theme.
//!
//! Adapted from wayapp 0.4.1 (https://github.com/Ciantic/wayapp), MIT licensed:
//! see third_party/wayapp-LICENSE.txt.

// Not every helper is used by the apps yet.
#![allow(dead_code)]

mod application;
mod egui_input_handler;
mod egui_surface_state;
mod egui_wgpu_renderer;
mod frame_scheduler;
mod kind;
pub mod icons;
pub mod snapshot;

pub use application::*;
pub use egui_input_handler::*;
pub use egui_surface_state::*;
pub use egui_wgpu_renderer::*;
pub(crate) use frame_scheduler::*;
pub use kind::*;

/// The bar's colors and font (its own crate: it works on Windows too).
pub use egui_theme as theme;
