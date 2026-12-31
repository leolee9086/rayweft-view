# 光纬 · D5A 模型与 D5M 材质读取插件 0.1.0

光纬 Alpha 167 的 Windows 安装版和便携版已默认安装这两个插件，不必另行下载。单独安装需要支持资产清单协议 1 的光纬；Alpha 166 不含此接口。插件只负责读取，保存和渲染由光纬完成。

## 安装和使用

1. 如需手动安装，先退出光纬。只解压需要的插件 ZIP 到程序根目录，保留包内的 `plugins` 层级。安装后应为 `plugins/d5a/plugin.json` 和同目录的 `rayweft-d5a.exe`，或 `plugins/d5m/plugin.json` 和同目录的 `rayweft-d5m.exe`。两包没有运行时依赖关系。
2. 重启光纬。用“打开”或视口拖放载入 D5A。要替换材质，先打开模型，等光追就绪，在材质面板用“载入材质…”选 D5M，或把材质拖到模型表面、材质行上。视口拖入 USDZ 仍打开模型。
3. 模型另存为 USDZ，独立材质可保存为 USDZ 或 MaterialX（移动 .mtlx 时要一起移动旁边的贴图）。保存后打开标准副本不需要原始 D5 插件。不要把导入当作原格式回写。
4. 停用时在对应目录新建名为 `disabled` 的空文件（不要 .txt 后缀），恢复时移走该标记。便携版也可以移出对应插件目录，重启生效。安装版建议使用停用标记，修复或升级安装时可能会补齐随附的文件。无须改注册表。

仅安装可信插件。程序只扫描可执行文件旁的插件目录，不从打开的工程或工作目录加载代码。发现阶段只读清单，调用阶段运行本地子进程；临时输出、大小限制和超时不构成操作系统沙箱。

## 范围和已知保真边界

- 独立 Rust 读取器，基于已有自有解析代码和普通可读样本开发。按签名识别 ZIP / 7z；不访问归档外贴图、网络或外部 D5 程序，遇到加密和受保护载荷仅诊断，不解密。
- D5A 支持 D5Mesh 9/10/11、分组、子包、实例和按材质拆分的三角形。D5Mesh 从厘米 Z 上转换为米 Y 上。旧版静态 FBX 通过 ufbx 的 Rust 接口读取，包含原生库实现，另读 d5material.xml。多个旧 FBX 仅取首个并提示；不导入骨骼动画。
- D5A 和 D5M 共用现代材质映射。支持基础色、透明、粗糙度、金属度、法线、高光、遮蔽、自发光、玻璃、清漆及 UV 等。带高度图但缺米制幅度时保留高度图、关闭置换，不把相对比例当作米。
- 无需像素变换的 PNG、JPEG、WebP 原样传输；普通 TIFF、BMP 和明确标为 TGA 的图经插件转换为 PNG。纯转换保留 16 位灰度，进入光纬原生编辑、着色和存档时使用现有每通道 8 位贴图，不承诺工程保留原始位深。
- 第二参数集只补缺失槽，不会还原完整分层；独立槽 UV 暂以基础色的变换为准。草地、动态水体、次表面散射等专有效果不能等价重建。缺图、近似和不支持特性会输出诊断，不能据此宣称全保真。
- 进程参数为 `model.import` 或 `material.import`、输入路径、未占用的输出路径。一次性传输使用 RWAS0002 / RWMT0001；不是新的场景文件。宿主保留对旧 RWAS0001 的兼容。几何、共享实例、材质与灯光沿用 OpenUSD / UsdShade / MaterialX / UsdLux；不按格式或场景选择光追管线。

## 核验与构建

在程序根目录可检查实际注册的能力和素材诊断（警告写入标准错误）：

```powershell
./rayweft-view.exe --asset-plugins
./rayweft-view.exe --inspect-model "模型.d5a"
./rayweft-view.exe --save-model "模型.d5a" "新工程.usdz"
./rayweft-view.exe --inspect-material "材质.d5m"
./rayweft-view.exe --save-material "材质.d5m" "新材质.usdz"
./plugins/d5a/rayweft-d5a.exe --inspect "模型.d5a"
./plugins/d5m/rayweft-d5m.exe --inspect "材质.d5m"
```

在光纬源码根目录，使用 Windows x64 MSVC 工具链、Rust 2024 和 PowerShell 7。首次获取锁定依赖后支持离线构建。打包目录必须不存在；模型包需要提供含 ufbx-LICENSE.txt 和 ufbx-rust-LICENSE.txt 的授权目录。

```powershell
cargo fetch --locked --manifest-path plugins/d5/Cargo.toml
cargo test --release --locked --offline --manifest-path plugins/d5/Cargo.toml --workspace
cargo build --release --locked --offline --manifest-path plugins/d5/Cargo.toml -p rayweft-d5a
cargo build --release --locked --offline --manifest-path plugins/d5/Cargo.toml -p rayweft-d5m
./plugins/d5/package.ps1 -OutputDir target/d5-zip -LicenseDir <授权目录> -Package all
```

插件源码位于 `plugins/d5`，许可 AGPL-3.0-only。各包随附第三方依赖及授权说明。构建、分发不需要测试素材。
