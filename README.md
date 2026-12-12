# Rayweft View · 光纬看模

A local GLB viewer in development. The goal is to let you orbit a model while the GPU prepares real-time path tracing, then switch to the traced image without moving the camera.

**Status: development build.** Open a static GLB with embedded PNG/JPEG images and triangle meshes. The initial raster preview shows basic color factors. On hardware supporting ray queries the viewer builds ThreeRT in the background, then switches to live path tracing. Press R to toggle after initialization. The first shader compilation can take tens of seconds. Use `--smoke-rt` before a model path to test four traced frames with camera motion.

## Open a model

```sh
cargo run --release --locked -- "path/to/model.glb"
```

Drop a GLB onto the window to switch models. Left drag orbits, right drag pans, the wheel zooms, and F frames the scene. For an automated window smoke test, pass `--smoke` before the file path. This submits four frames, exercising orbit, pan and zoom, then exits. The reported time measures submission from application entry, not physical display latency.

## Run the hardware probe

Use a current stable Rust toolchain with the native build tools for your platform. On Windows use the MSVC toolchain and a current Vulkan GPU driver.

```sh
cargo run --locked --release --example rt_probe
```

The probe creates a small emissive triangle in memory and moves a camera over 13 frames. It requires hardware ray queries. It checks the displacement of red pixels at three positions and fails if a camera edit rebuilds the scene. Readbacks deliberately synchronize with the GPU; timings are diagnostic, not viewer FPS.

## Design

- **First image:** lightweight raster preview with the same camera as the tracer.
- **Scene:** one authoritative Bevy ECS world per document; Cordis owns service lifetimes.
- **Rendering:** [ThreeRT](https://github.com/meshy-dev/ThreeRT) as a native Rust library. The root manifest pins its patched dependencies because Cargo ignores patches in dependency manifests. Update them together.

## License

Rayweft View is licensed under the [GNU Affero General Public License version 3 only](LICENSE) (SPDX: `AGPL-3.0-only`). Third-party dependencies retain their respective licenses.
