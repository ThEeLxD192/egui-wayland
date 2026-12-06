# egui-wayland

egui on Wayland without winit: layer-shell surfaces (bars, overlays,
notifications, launchers), popups and ordinary windows, drawn with wgpu, on
smithay-client-toolkit.

- Keyboard with key repeat, IME, clipboard, drag and drop of files, pointer
  and relative motion, fractional scale, frame pacing from egui's repaint
  requests.
- `snapshot`: draws a UI off screen to a PNG with the same GPU path (for
  checking looks without opening anything), optionally with the pointer at a
  point.
- `icons`: icon theme lookup (PNG and SVG). `theme`: re-exports
  [egui-theme](https://github.com/ThEeLxD192/egui-theme).

Started from [wayapp](https://github.com/Ciantic/wayapp) (MIT, see
`third_party/`).

MIT license.
