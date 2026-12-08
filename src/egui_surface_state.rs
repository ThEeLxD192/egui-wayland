//! One egui surface (layer surface, window or popup): its egui context,
//! input, frame pacing and GPU renderer, driven by the app's Wayland events.

use crate::Application;
use crate::EguiWgpuRenderer;
use crate::FrameScheduler;
use crate::Kind;
use crate::WaylandEvent;
use crate::WaylandToEguiInput;
use crate::egui_to_cursor_shape;
use egui::Context;
use log::trace;
use smithay_client_toolkit::compositor::FrameCallbackData;
use smithay_client_toolkit::reexports::csd_frame::WindowState;
use smithay_client_toolkit::seat::keyboard::KeyEvent;
use smithay_client_toolkit::seat::keyboard::Modifiers as WaylandModifiers;
use smithay_client_toolkit::seat::pointer::PointerEvent;
use smithay_client_toolkit::seat::pointer::PointerEventKind;
use std::ops::Deref;
use std::ops::DerefMut;
use std::time::Duration;
use std::time::Instant;
use wayland_client::QueueHandle;
use wayland_client::Proxy;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

/// Frame rate until the monitor is known, or if it reports none.
const DEFAULT_REFRESH: f32 = 60.0;
const MIN_REFRESH: f32 = 20.0;
const MAX_REFRESH: f32 = 500.0;
/// How long a shown frame may go without the compositor's frame callback
/// before the next one is drawn anyway: a hidden surface (another
/// workspace, a monitor turned off) gets none, and draws this often.
const FRAME_WAIT: Duration = Duration::from_secs(1);

/// Surface-specific EGUI state
pub struct EguiSurfaceState<T: Into<Kind> + Clone> {
    viewport: Option<WpViewport>,
    t: T,
    kind: Kind,
    renderer: EguiWgpuRenderer, // surface can be suspended via renderer.suspend()
    input_state: WaylandToEguiInput,
    init_width: u32,
    init_height: u32,
    width: u32,  // WGPU Surface width in logical pixels
    height: u32, // WGPU Surface height in logical pixels
    /// The whole-number scale of wl_surface (used without fractional scale).
    scale_factor: i32,
    /// Follows the compositor's fractional scale; None without the protocol.
    fractional: Option<WpFractionalScaleV1>,
    /// The fractional scale the compositor prefers, once it said.
    fractional_scale: Option<f64>,
    /// A frame was shown and its frame callback hasn't come yet (since then).
    awaiting_frame: Option<Instant>,
    /// A frame was due while waiting: draw it when the callback comes.
    frame_wanted: bool,
    qh: QueueHandle<Application>,
    suspended: bool,
    last_fulloutput: Option<egui::FullOutput>,
    has_keyboard_focus: bool,
    /// The pointer is over this surface: only then is its cursor ours to set.
    pointer_inside: bool,
    /// The cursor last set while the pointer is inside (`None`: set it again).
    cursor_sent: Option<egui::CursorIcon>,
    /// Monitors the surface is on: it draws at the fastest one's refresh
    /// rate (a fixed 60 looks choppy on a 144 or 240 Hz monitor).
    outputs: Vec<WlOutput>,
    /// The compositor configured it: before that, attaching a buffer is a
    /// protocol error (frames are kept until then).
    configured: bool,
    /// A size `resize` asked for, applied once no frame is on its way.
    pending_size: Option<(u32, u32)>,
    egui_context: Context,
    frame_scheduler: FrameScheduler,
}

impl<T: Into<Kind> + Clone> EguiSurfaceState<T> {
    pub fn new(app: &Application, t: T, width: u32, height: u32) -> Self {
        let kind = t.clone().into();
        let wl_surface = kind.get_wl_surface();
        let egui_context = Context::default();
        let renderer = EguiWgpuRenderer::new(&egui_context, wl_surface, &app.conn, &app.gpu, app.lost_handler());
        let fractional = app.fractional_scale(wl_surface);
        let input_state = WaylandToEguiInput::new();
        let emitter = app.get_event_emitter();
        let wl_surface_clone = wl_surface.clone();
        let frame_scheduler = FrameScheduler::new(move || {
            // Note: Using wl_surface.frame(), wl_surface.commit(), conn.flush()
            // caused crashes with WGPU handling, so I created a way to emit Frame
            // event without Wayland dispatching.
            emitter.emit_events(vec![crate::WaylandEvent::Frame(
                wl_surface_clone.clone(),
                0,
            )]);
        });
        let frame_scheduler_fn = frame_scheduler.create_scheduler();
        egui_context.set_request_repaint_callback(move |i| {
            frame_scheduler_fn(i.delay);
        });

        Self {
            viewport: None,
            t,
            kind,
            renderer,
            input_state,
            init_height: height,
            init_width: width,
            width,
            height,
            scale_factor: 1,
            fractional,
            fractional_scale: None,
            awaiting_frame: None,
            frame_wanted: false,
            qh: app.qh.clone(),
            suspended: false,
            last_fulloutput: None,
            has_keyboard_focus: false,
            pointer_inside: false,
            cursor_sent: None,
            outputs: Vec::new(),
            configured: false,
            pending_size: None,
            egui_context,
            frame_scheduler,
        }
    }

    pub fn get_content(&self) -> &T {
        &self.t
    }

    /// The egui context drawing this surface.
    pub fn context(&self) -> &Context {
        &self.egui_context
    }

    /// Whether the surface is (partly) on `output`.
    pub fn is_on(&self, output: &WlOutput) -> bool {
        self.outputs.contains(output)
    }

    /// Whether `surface` is the one this state draws.
    pub fn is_surface(&self, surface: &WlSurface) -> bool {
        surface.id() == self.wl_surface().id()
    }

    fn wl_surface(&self) -> &WlSurface {
        self.kind.get_wl_surface()
    }

    fn configure(
        &mut self,
        app: &Application,
        width: u32,
        height: u32,
        window_state: Option<WindowState>,
    ) {
        let was_suspended = self.suspended;
        // 0 lets the client pick: keep the size it has (asked for, or
        // measured).
        let width = if width == 0 { self.width } else { width };
        let height = if height == 0 { self.height } else { height };
        log::trace!("configure {:?}: {width}x{height}", self.wl_surface().id());
        self.resize_viewport(app, width, height);
        self.width = width.max(1);
        self.height = height.max(1);
        self.input_state.set_screen_size(self.width, self.height);
        self.configured = true;
        self.suspended = window_state.is_some_and(|state| state.contains(WindowState::SUSPENDED));

        if self.suspended && !was_suspended {
            // Surface just got suspended — destroy the WGPU surface to free GPU
            // resources. Device, queue, and egui renderer are kept to preserve
            // texture state (EGUI doesn't handle renderer recreate well).
            trace!(
                "[EGUI] Suspending renderer for surface {:?}",
                self.wl_surface().id()
            );
            self.renderer.suspend();
        } else if !self.suspended && was_suspended {
            // Surface just got resumed — recreate the WGPU surface
            trace!(
                "[EGUI] Resuming renderer for surface {:?}",
                self.wl_surface().id()
            );
            self.renderer.resume();
        }

        self.update_refresh(app);
    }

    /// Paces frames to the refresh rate of the monitors the surface is on.
    fn update_refresh(&mut self, app: &Application) {
        let refresh = self
            .outputs
            .iter()
            .filter_map(|output| app.output_state.info(output))
            .filter_map(|info| info.modes.iter().find(|m| m.current).map(|m| m.refresh_rate))
            .max()
            // In mHz; a broken value falls back to the default.
            .map(|mhz| mhz as f32 / 1000.0)
            .filter(|hz| (MIN_REFRESH..=MAX_REFRESH).contains(hz))
            .unwrap_or(DEFAULT_REFRESH);
        self.input_state.set_refresh(refresh);
        self.frame_scheduler.set_fps_target(if self.suspended { 0.05 } else { refresh });
    }

    fn resize_viewport(&mut self, app: &Application, width: u32, height: u32) {
        let wl_surface = self.wl_surface().clone();
        let viewport = self.viewport.get_or_insert_with(|| {
            trace!("[EGUI] Creating viewport for surface {:?}", wl_surface.id());
            app.viewporter
                .get()
                .expect("wp_viewporter not available")
                .get_viewport(&wl_surface, &app.qh, ())
        });

        viewport.set_destination(width as i32, height as i32);
    }

    fn handle_pointer_event(&mut self, event: &PointerEvent) {
        self.input_state.handle_pointer_event(event);
    }

    fn handle_keyboard_enter(&mut self) {
        self.input_state.handle_keyboard_enter();
    }

    fn handle_keyboard_leave(&mut self) {
        self.input_state.handle_keyboard_leave();
    }

    fn handle_keyboard_event(&mut self, event: &KeyEvent, pressed: bool, repeat: bool) {
        self.input_state
            .handle_keyboard_event(event, pressed, repeat);
    }

    fn update_modifiers(&mut self, modifiers: &WaylandModifiers) {
        self.input_state.update_modifiers(modifiers);
    }

    fn scale_factor_changed(&mut self, new_factor: i32) {
        // With fractional scale, buffers are sized by it and placed by the
        // viewport: the buffer scale stays 1, as that protocol asks.
        if self.fractional.is_none() {
            self.wl_surface().set_buffer_scale(new_factor);
        }
        self.scale_factor = new_factor.max(1);
    }

    /// Request a frame via dispatching
    ///
    /// Strictly this wouldn't be necessary, as
    /// `egui_frame_scheduler.schedule_frame` could be used. However, this
    /// method can be used to break the FPS limit, and I wanted to break it
    /// for the window resizing events at least for now.
    fn request_dispatch_frame(&mut self, app: &mut Application) {
        self.wl_surface()
            .frame(&app.qh, FrameCallbackData(self.wl_surface().clone()));
        self.wl_surface().commit();
        // A full socket buffer goes out on the next flush; a lost connection
        // is noticed by the reader thread, which ends the app saving. A
        // panic here would end it without saving.
        if let Err(e) = app.conn.flush() {
            log::debug!("flush: {e}");
        }
    }

    /// Request a frame via Frame scheduler
    pub fn request_frame(&mut self) {
        self.frame_scheduler.schedule_frame(Duration::ZERO);
    }

    /// Process EGUI frame (layout, input) without GPU rendering
    /// This is cheap and can be called frequently
    fn process_egui_frame(&mut self, ui: &mut impl FnMut(&mut egui::Ui)) {
        let raw_input = self.input_state.take_raw_input();
        self.egui_context
            .set_pixels_per_point(self.scale() as f32);
        let full_output = self.egui_context.run_ui(raw_input, ui);
        for command in &full_output.platform_output.commands {
            self.input_state.handle_output_command(command);
        }
        if let Some(last_fulloutput) = &mut self.last_fulloutput {
            last_fulloutput.append(full_output);
        } else {
            self.last_fulloutput = Some(full_output);
        }
    }

    /// Runs egui at `width`×`height` without drawing, before the surface is
    /// shown: what `ui` lays out says how big to make the surface, so it
    /// is not resized (and animated by the compositor) right after it
    /// appears. Its output (font textures) is kept for the first frame.
    pub fn measure(&mut self, width: u32, height: u32, ui: &mut impl FnMut(&mut egui::Ui)) {
        self.width = width.max(1);
        self.height = height.max(1);
        self.input_state.set_screen_size(self.width, self.height);
        self.process_egui_frame(ui);
    }

    /// Makes the surface `width`×`height` (logical; a layer surface's size
    /// is set here too) with a frame drawn at that size in the same commit.
    /// Committing the size alone shows the old frame in the new box until
    /// the configure's frame comes: a smear for a frame.
    ///
    /// It waits for the frame on screen, if one is still on its way:
    /// Hyprland takes a layer surface's size when it applies a commit, not
    /// when it gets it, and a commit waits for its buffer to be drawn. The
    /// size sent while the last frame was being drawn would go with that
    /// frame, the old one stretched to the new size.
    pub fn resize(&mut self, app: &mut Application, width: u32, height: u32, ui: &mut impl FnMut(&mut egui::Ui)) {
        self.pending_size = Some((width.max(1), height.max(1)));
        self.frame_due(app, ui);
    }

    /// The size `resize` asked for, with a frame drawn at it.
    fn apply_resize(&mut self, app: &mut Application, ui: &mut impl FnMut(&mut egui::Ui)) {
        let Some((width, height)) = self.pending_size.take() else {
            return;
        };
        if let Kind::LayerSurface(layer) = &self.kind {
            layer.set_size(width, height);
        }
        self.width = width;
        self.height = height;
        self.input_state.set_screen_size(width, height);
        if !self.configured {
            // The first configure brings the frame.
            self.wl_surface().commit();
            return;
        }
        self.resize_viewport(app, width, height);
        self.process_egui_frame(ui);
        self.update_cursor(app);
        if !self.present() {
            // Nothing drawn (suspended, or no image to draw on): the size
            // still goes, the configure's frame follows.
            self.wl_surface().commit();
        }
    }

    /// Render the last processed EGUI frame to WGPU
    /// Only call this when necessary (e.g., on frame callback or when content
    /// changed). Whether a frame was presented (and so committed).
    fn render_to_wgpu(&mut self, full_output: egui::FullOutput) -> bool {
        let width = self.physical(self.width);
        let height = self.physical(self.height);
        let pixels_per_point = self.scale() as f32;

        // Asked right before the frame is presented, so it goes with that
        // commit: the compositor says when the frame is shown, which paces
        // the next one (and stops drawing while the surface is hidden).
        let surface = self.wl_surface().clone();
        let qh = &self.qh;
        let shown = self.renderer.render_to_wgpu(full_output, width, height, pixels_per_point, || {
            surface.frame(qh, FrameCallbackData(surface.clone()));
        });
        if shown {
            self.awaiting_frame = Some(Instant::now());
        }
        shown
    }

    /// Full render of EGUI frame (layout, input + GPU rendering)
    fn render(&mut self, ui: &mut impl FnMut(&mut egui::Ui)) {
        self.process_egui_frame(ui);
        self.present();
    }

    /// Draws the frames processed since the last one; whether one was
    /// presented.
    fn present(&mut self) -> bool {
        self.frame_wanted = false;
        if !self.configured {
            return false;
        }
        if self.suspended {
            trace!(
                "[EGUI] Skipping rendering for suspended surface {:?}",
                self.wl_surface().id()
            );
            return false;
        }

        match self.last_fulloutput.take() {
            Some(full_output) => self.render_to_wgpu(full_output),
            None => false,
        }
    }

    /// Time for a frame (egui asked for one). Drawn now, unless the last
    /// one isn't on screen yet: then when the compositor says it is, or
    /// after `FRAME_WAIT` if it never does (a hidden surface).
    fn frame_due(&mut self, app: &mut Application, ui: &mut impl FnMut(&mut egui::Ui)) {
        if let Some(since) = self.awaiting_frame {
            let waited = since.elapsed();
            if waited < FRAME_WAIT {
                self.frame_wanted = true;
                self.frame_scheduler.schedule_frame(FRAME_WAIT - waited);
                return;
            }
            self.awaiting_frame = None;
        }
        if self.pending_size.is_some() {
            self.apply_resize(app, ui);
            return;
        }
        self.process_egui_frame(ui);
        self.update_cursor(app);
        self.present();
    }

    /// The compositor showed the last frame: draw the one that waited.
    fn frame_done(&mut self, app: &mut Application, ui: &mut impl FnMut(&mut egui::Ui)) {
        self.awaiting_frame = None;
        if self.frame_wanted || self.pending_size.is_some() {
            self.frame_due(app, ui);
        }
    }

    /// Shows egui's cursor for the pointer, if it is over this surface and
    /// the cursor changed.
    fn update_cursor(&mut self, app: &mut Application) {
        if !self.pointer_inside {
            return;
        }
        let Some(icon) = self.last_fulloutput.as_ref().map(|o| o.platform_output.cursor_icon) else {
            return;
        };
        if self.cursor_sent != Some(icon) {
            self.cursor_sent = Some(icon);
            app.set_cursor(egui_to_cursor_shape(icon));
        }
    }

    /// Physical pixels per logical one: the fractional scale (1.25, 1.5...)
    /// if the compositor gives one, else the whole-number one.
    fn scale(&self) -> f64 {
        self.fractional_scale.unwrap_or(f64::from(self.scale_factor.max(1)))
    }

    /// A logical length in physical pixels, rounded as the fractional
    /// scale protocol does (half away from zero).
    fn physical(&self, logical: u32) -> u32 {
        ((f64::from(logical) * self.scale()).round() as u32).max(1)
    }

    /// Handles the events meant for this surface (and those for every
    /// surface, like output changes), drawing with `ui` when they need it.
    pub fn handle_events(
        &mut self,
        app: &mut Application,
        events: &[WaylandEvent],
        ui: &mut impl FnMut(&mut egui::Ui),
    ) {
        for event in events {
            if let Some(surface) = event.get_wl_surface()
                && surface.id() != self.wl_surface().id() {
                    continue;
                }
            match event {
                WaylandEvent::WindowConfigure(_, configure) => {
                    let width = configure.new_size.0.map_or(self.init_width, |w| w.get());
                    let height = configure.new_size.1.map_or(self.init_height, |h| h.get());

                    self.configure(app, width, height, Some(configure.state));
                    self.render(ui);
                    self.request_dispatch_frame(app);
                }
                WaylandEvent::LayerShellConfigure(_, config) => {
                    let width = config.new_size.0;
                    let height = config.new_size.1;

                    self.configure(app, width, height, None);
                    self.render(ui);
                    self.request_dispatch_frame(app);
                }
                WaylandEvent::PopupConfigure(_, config) => {
                    let width = config.width as u32;
                    let height = config.height as u32;

                    self.configure(app, width, height, None);
                    self.render(ui);
                    self.request_dispatch_frame(app);
                }
                WaylandEvent::SurfaceEnteredOutput(_, output) => {
                    if !self.outputs.contains(output) {
                        self.outputs.push(output.clone());
                    }
                    self.update_refresh(app);
                }
                WaylandEvent::SurfaceLeftOutput(_, output) => {
                    self.outputs.retain(|o| o != output);
                    self.update_refresh(app);
                }
                // A monitor changed mode (its refresh rate may be new).
                WaylandEvent::OutputUpdated(_) => self.update_refresh(app),
                WaylandEvent::Frame(_, _) => self.frame_due(app, ui),
                WaylandEvent::FrameDone(_) => self.frame_done(app, ui),
                WaylandEvent::ScaleFactorChanged(_, factor) => {
                    let before = self.scale();
                    self.scale_factor_changed(*factor);
                    if self.scale() != before {
                        self.process_egui_frame(ui);
                        self.request_frame();
                    }
                }
                WaylandEvent::FractionalScaleChanged(_, scale) => {
                    if scale.is_finite() && *scale > 0.0 && self.fractional_scale != Some(*scale) {
                        self.fractional_scale = Some(*scale);
                        self.process_egui_frame(ui);
                        self.request_frame();
                    }
                }
                WaylandEvent::PointerEvent((surface, position, event_kind)) => {
                    self.handle_pointer_event(&PointerEvent {
                        surface: surface.clone(),
                        position: *position,
                        kind: event_kind.clone(),
                    });
                    match event_kind {
                        PointerEventKind::Enter { .. } => {
                            self.pointer_inside = true;
                            // Entering resets the cursor: set it again.
                            self.cursor_sent = None;
                        }
                        PointerEventKind::Leave { .. } => self.pointer_inside = false,
                        _ => {}
                    }
                    if matches!(event_kind, PointerEventKind::Motion { .. } | PointerEventKind::Axis { .. }) {
                        // These come by the hundred per second (as fast as
                        // the mouse reports): egui sees them all in the next
                        // frame instead of running once for each.
                        self.request_frame();
                    } else {
                        self.process_egui_frame(ui);
                        self.update_cursor(app);
                        }
                }
                WaylandEvent::KeyboardEnter(_, _serials, _keysyms) => {
                    self.handle_keyboard_enter();
                    self.has_keyboard_focus = true;
                    self.process_egui_frame(ui);
                }
                WaylandEvent::KeyboardLeave(_) => {
                    self.handle_keyboard_leave();
                    self.has_keyboard_focus = false;
                    self.process_egui_frame(ui);
                }
                WaylandEvent::KeyPress(key_event) => {
                    if self.has_keyboard_focus {
                        self.handle_keyboard_event(key_event, true, false);
                        self.process_egui_frame(ui);
                        }
                }
                WaylandEvent::KeyRelease(key_event) => {
                    if self.has_keyboard_focus {
                        self.handle_keyboard_event(key_event, false, false);
                        self.process_egui_frame(ui);
                        }
                }
                WaylandEvent::KeyRepeat(key_event) => {
                    if self.has_keyboard_focus {
                        self.handle_keyboard_event(key_event, true, true);
                        self.process_egui_frame(ui);
                        }
                }
                WaylandEvent::ModifiersChanged(modifiers) => {
                    self.update_modifiers(modifiers);
                    // They come with the keyboard: only the surface that has
                    // it redraws (Shift or Ctrl alone must not run every
                    // bar and popup).
                    if !self.has_keyboard_focus {
                        continue;
                    }
                    self.process_egui_frame(ui);

                    // Note: EGUI Doesn't have Event::ModifiersChanged, so we need to
                    // request a frame manually here. There doesn't appear to be a way to determine
                    // when modifiers change, but rather if they are pressed or not.
                    //
                    // Same problem in winit implementation:
                    //
                    // https://github.com/emilk/egui/blob/fa78d25564a5dbcb546ff6db0a9e14cb603ba03b/crates/egui-winit/src/lib.rs#L443-L465
                    //
                    // It doesn't call on_keyboard_input, it just updates state of modifiers without
                    // emitting events.
                    self.request_frame();
                }
                WaylandEvent::DndEnter(_, x, y) | WaylandEvent::DndMotion(_, x, y) => {
                    self.input_state.handle_dnd_motion(*x, *y);
                    self.process_egui_frame(ui);
                    self.request_frame();
                }
                WaylandEvent::DndLeave(_) => {
                    self.input_state.handle_dnd_leave();
                    self.process_egui_frame(ui);
                    self.request_frame();
                }
                WaylandEvent::PasteText(_, pasted) => {
                    remember_pasted(&self.egui_context, pasted.clone());
                    self.input_state.handle_paste_text(pasted.text.clone());
                    self.process_egui_frame(ui);
                    self.request_frame();
                }
                WaylandEvent::DndDrop(_, uri_list) => {
                    self.egui_context
                        .data_mut(|d| d.insert_temp(dropped_uri_list_id(), uri_list.clone()));
                    self.process_egui_frame(ui);
                    self.request_frame();
                }
                _ => {}
            }
        }

        // Clipboard work the frames above asked for.
        if let Some(text) = self.input_state.take_copied_text() {
            app.set_clipboard_text(text);
        }
        if let Some(plain) = self.input_state.take_paste_request() {
            app.request_paste(self.wl_surface().clone(), plain);
        }
    }
}

fn pasted_id() -> egui::Id {
    egui::Id::unique("wayland-pasted")
}

/// Keeps what a paste brings for the frame its text arrives in.
pub fn remember_pasted(ctx: &Context, pasted: crate::Pasted) {
    ctx.data_mut(|d| d.insert_temp(pasted_id(), pasted));
}

/// What the paste whose text is in this frame's input brings.
pub fn take_pasted(ctx: &Context) -> Option<crate::Pasted> {
    ctx.data_mut(|d| d.remove_temp(pasted_id()))
}

fn dropped_uri_list_id() -> egui::Id {
    egui::Id::unique("wayland-dropped-uri-list")
}

/// Files dropped on the surface since the last call, as a `text/uri-list`.
pub fn take_dropped_uri_list(ctx: &Context) -> Option<String> {
    ctx.data_mut(|d| d.remove_temp::<String>(dropped_uri_list_id()))
}

impl<T: Into<Kind> + Clone> Drop for EguiSurfaceState<T> {
    /// The viewport and fractional scale objects go before the surface
    /// (dropped after this): each popup would leave them behind otherwise.
    fn drop(&mut self) {
        if let Some(viewport) = self.viewport.take() {
            viewport.destroy();
        }
        if let Some(fractional) = self.fractional.take() {
            fractional.destroy();
        }
    }
}

impl<T: Into<Kind> + Clone> Deref for EguiSurfaceState<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.t
    }
}

impl<T: Into<Kind> + Clone> DerefMut for EguiSurfaceState<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.t
    }
}
