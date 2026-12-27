# GPUI renderer changes for Peregrine Falcon

This folder contains the GPUI 0.2.2 library from crates.io, copyright 2022–2025 Zed Industries, Inc. It retains its [Apache 2.0 license](LICENSE-APACHE). The application uses a Cargo patch so gpui-component and the window share the same renderer. Examples, development tests and their manifest entries are omitted.

## Local changes

* `src/color.rs` and `src/style.rs` define a Windows-only backdrop marker. It uses GPUI's existing quad layout and is intercepted before buffer submission.
* `src/window.rs` adds `paint_gaussian_backdrop`. It records the clip mask, radius, opacity and the standard deviation in physical pixels at the point of drawing.
* `src/platform/windows/directx_renderer.rs` flushes batches around markers, handles device recreation and falls back to normal drawing if the effect is unavailable.
* `src/platform/windows/directx_renderer/gaussian.rs` and `gaussian.hlsl` implement the filter. A GPU copy of this window's render target is prefiltered at quarter dimensions. Two normalized convolution passes use bilinear pairing. The compositor limits the result to the requested region and realigns the full-resolution viewport. Scratch textures are reused for a given window size and never retain the swap-chain buffer.
* `src/taffy.rs` spells out two floating-point types required by newer Rust toolchains.

The UI skips the filter for clear glass and paints text afterward. All shader source is embedded. No desktop capture, external shader files or CPU image readback are required.
