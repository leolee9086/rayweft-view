# 测试目录

每个 Cargo 包的测试都放在自己的 `tests/` 下，不在 `src/` 里写测试函数、夹具、探针插件，或为了测试增加一套业务状态。

- `tests/*.rs`：对公开接口的集成测试，Cargo 自动发现。
- `tests/unit/`：需要私有实现的单元测试，沿用所属模块的相对路径。源码只保留 `#[cfg(test)]` 下的外部模块声明；不要为了测试放宽可见性，也不要复制生产实现。
- 独立插件的测试跟随对应包，例如 `src/plugins/open-dlss-nr/tests/device.rs`。在主仓根目录用 `-p` 选择它，使用同一份依赖锁和 ThreeRT 补丁。

例如分块测试 [photo_tiles/overlap.rs](unit/photo_tiles/overlap.rs) 与实际程序共用同一个私有过渡模块；[输入插件探针](unit/input/probe.rs) 和个人设置只在临时目录运行。

```powershell
# 主库与桌面程序的单元测试（不需要窗口或模型）
cargo test --release --locked --lib --bin rayweft-view
# 仅分块写出测试；已有录制时可按下方文档运行条件测试
cargo test --release --locked --bin rayweft-view photo_tiles::
# 独立增强插件：默认只测扩展筛选，实机 Vulkan 另加 -- --include-ignored
cargo test --release --locked -p rayweft-open-dlss-nr --test device
```

录制、硬件和发行包验收的条件见[分块实验](../docs/enhanced-tiles.md)和[发光面实验](../docs/emission-receiver.md)。
