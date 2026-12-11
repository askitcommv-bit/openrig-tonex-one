# Local patch over `egui_glow` 0.31.1

Only two files differ from crates.io `egui_glow 0.31.1` (plus a unit test in `src/painter.rs`):
- `src/shader/vertex.glsl`
- `src/shader/fragment.glsl`

## Reason
Upstream `egui_glow 0.31.1` hardcoded `#ifdef GL_ES` -> `precision mediump float;` in both vertex
and fragment shaders. On Android devices with MediaTek / ARM Mali GPUs (reported in
`askitcommv-bit/openrig-tonex-one#38` on a Motorola G77 at 1080x2352), `mediump` is true 16-bit
half-float (10-bit mantissa = 1024 steps across `0.0..1.0`), which quantizes texture UVs across a
2048px+ high-DPI font atlas and causes clipped glyph edges and vertical slivers bleeding from
neighboring glyphs (`"O'ctave"`, `"Sub| Level"`, `"5|6%"`).

Both shaders now select `precision highp float;` whenever `GL_FRAGMENT_PRECISION_HIGH == 1`
(guaranteed on all GLES 3.0 and Mali/Adreno/PowerVR GLES 2.0+ GPUs), falling back to
`precision mediump float;` only on legacy GPUs without fragment `highp`.
