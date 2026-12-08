//! egui on Wayland without winit: xdg windows and wlr-layer-shell surfaces,
//! through smithay-client-toolkit and wgpu. Shared by bar, launcher,
//! notifications and stickynotes (~/Repositories), so a fix here reaches
//! them all.
//!
//! Also shared helpers for those apps: `snapshot` draws a UI off screen to a
//! PNG with the same GPU path; `theme` gives the desktop's colors (from the
//! wallpaper) and font; `icons` finds and loads icons from the icon theme.
//!
//! Adapted from wayapp 0.4.1 (https://github.com/Ciantic/wayapp), MIT
//! licensed: its notice is in LICENSE.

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

/// The desktop's colors and font (its own crate: it works on Windows too).
pub use egui_theme as theme;
