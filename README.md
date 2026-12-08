# egui-wayland

egui on Wayland without winit: layer-shell surfaces (bars, overlays,
notifications, launchers), popups and ordinary windows, drawn with wgpu, on
smithay-client-toolkit.

- Keyboard with key repeat, clipboard, drag and drop of files, pointer and
  relative motion, fractional scale (whole-number scale without the
  protocol), frame pacing from egui's repaint requests at the monitor's
  refresh rate, held back by frame callbacks while a surface is hidden.
- Hyprland's focus grab, for popups that close on a click outside them.
- `snapshot`: draws a UI off screen to a PNG with the same GPU path (for
  checking looks without opening anything), optionally with the pointer at a
  point.
- `icons`: icon theme lookup (PNG and SVG). `theme`: re-exports
  [egui-theme](https://github.com/ThEeLxD192/egui-theme).

Started from [wayapp](https://github.com/Ciantic/wayapp) (MIT; its notice
is in `LICENSE`).

MIT license.
