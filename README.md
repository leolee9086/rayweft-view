# Rayweft View · 光纬看模

A local GLB viewer in development. The goal is to let you orbit a model while the GPU prepares real-time path tracing, then switch to the traced image without moving the camera.

**Status: hardware integration experiment.** There is no viewer release yet.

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
