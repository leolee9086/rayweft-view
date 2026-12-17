# 纹理导入插件

## 接入方法

实现 `rayweft_view::texture_plugins::Plugin`，用 `inventory::submit!` 在链接时注册，或由宿主显式调用 `Catalog::from_plugins` 和 `Importers::with_textures`。支持独立 crate 提供解码器。应用不会从模型目录装载 DLL。独立注册、禁用和来源去重的可运行示例见 [集成测试](../tests/texture_plugins.rs)。

- `id` 是稳定的启用开关键，`title` 和 `description` 用于导入插件面板。`suffixes` 用于选图和拖放。
- `extension` 可声明 glTF 纹理扩展的名称。所选扩展的 `source` 指向图像，`accepts` 仍需验证字节签名。普通图像按签名匹配，出现多个候选时导入失败。
- `decode` 接收所选字节，调用 `Texture::new` 交付原尺寸 RGBA8。尺寸范围为每轴 1 至 16384。保留 alpha，材质槽决定颜色或数据语义。压缩底色可以通过 `with_blocks` 附上块对齐、长度正确的 sRGB 顶层数据。没有相应硬件能力时仍能使用同一份像素。

## 从模型到场景

`ModelFormat::import` 接收本次导入的 `Snapshot`。模型插件可调用 `resolve`、`load` 或 `Document::parse_with`，无需再次访问配置文件。没有宿主的单次调用可以用 `ModelFormat::open` 和 `Document::parse`。宿主切换插件后，已开始的任务继续按原快照执行。

GLB、glTF 和内存转换结果先选源，再按相同 URI 或相同缓冲区间去重。普通槽和扩展槽同时指向相同来源时也只解码一次。显式声明互相矛盾的扩展会报错。选中的扩展图像解码失败时保留错误，避免误用备用图。未选中的备用图无需读取。

SKP 读取器提供原生网格和编码图像，禁用插件不会驱逐有效的原生缓存。USD、USDZ 和 MaterialX 按资源路径复用像素。模型底色与材质槽共享同一分配。光栅、预览导出和 ThreeRT 接收规范纹理或其中的共享像素，各自负责设备上传。这里的共享指 CPU 像素，GPU 图集仍会占用显存。

## 复验

```powershell
cargo test --release --locked --lib --test texture_plugins --test formats --test glb --test material_api --bin rayweft-view
cargo build --release --locked --bin rayweft-view
python tools/check_mesh_instances.py
```

窗口和离线脚本需要 Pillow、NumPy、OpenEXR 以及支持硬件光追的设备。双实例测量见[变换命令说明](transform-commands.md)。
