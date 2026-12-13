# DLSS 5 · OpenDLSS-NR（Windows x64，实验插件）

使用 [OpenDLSS-NR](https://github.com/maanHimself/OpenDLSS-NR/tree/9d08f4184bbcb9d858e2fb7a7834ec0837a9d2f1) 的 Vulkan 实现，不是 NVIDIA 官方 SDK。主程序与桥接代码沿用 AGPL-3.0-only，上游代码为 MIT，模型不包含在源码或便携包中。仅使用自己有权使用的本机运行库与模型。

## 从仓库根目录构建

安装 MSVC x64、Python 3、Rust。上游工具链包含 glslang、Vulkan-Headers 和 volk，不需要 Filament。以下示例用于新的构建目录：

~~~powershell
$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true
git clone https://github.com/maanHimself/OpenDLSS-NR.git target/OpenDLSS-NR
git -C target/OpenDLSS-NR checkout 9d08f4184bbcb9d858e2fb7a7834ec0837a9d2f1
./target/OpenDLSS-NR/scripts/fetch_tools.ps1
./target/OpenDLSS-NR/scripts/build.ps1
./src/plugins/open-dlss-nr/native/build.ps1 -Source target/OpenDLSS-NR
cargo build --release --locked --bin rayweft-view
~~~

模型格式：使用 [静态转换工具及说明](https://github.com/AirDryingFish/opendlss-nr-client/tree/2bf94b1c03855ef08479b07d708d6f3c7e8635ed/scripts/model) 从 [RTX Remix 1.6.1](https://github.com/NVIDIAGameWorks/rtx-remix/releases/tag/remix-1.6.1) 的 x64 发布版中转换 NR 310.8.0。保留原始文件名 nvngx_dlssnr.dll 与导出清单字节。模型根目录包含 manifest.json 及 model/stage-0.bin 至 stage-10.bin。首用校验固定清单和所有分片；改写清单编码或文件名会导致校验失败。

## 启用

~~~powershell
$env:RAYWEFT_NR_RUNTIME=(Resolve-Path target/OpenDLSS-NR/build).Path
$env:RAYWEFT_NR_MODEL=(Resolve-Path target/nr-local/model310).Path
./target/release/rayweft-view.exe 'D:/Models/house.skp'
~~~

只配置运行库时，工具栏出现开关，初始关闭。设置 RAYWEFT_OPEN_NR=1 默认开启；设为 0 不安装插件。只指向可信本机目录，内含 rayweft_nr.dll、shaders 和 ptx。要求 Vulkan 1.3、FP8、协作矩阵和 CUDA kernel launch，按实际设备能力协商。

每个文档独立保存会话内开关。仅新光追帧进入处理；静止重绘和截图沿用最后输出，界面不进入推理。关闭后停止处理并恢复原生输出，保留当前文档的模型、管线和显存供快速重开；切换文档或退出释放。首次启用和尺寸变化会同步准备 GPU 资源，可能停顿数秒。界面显示“已输出”代表有增强输出缓冲，不表示实际画质评分。

## 诊断

~~~powershell
cargo test --release --locked --test open_nr_device -- --ignored --nocapture
$env:RAYWEFT_OPEN_NR=1
$env:RAYWEFT_TEST_FRAME_SWITCH=1
./target/release/rayweft-view.exe --smoke-rt 'D:/Models/house.skp' target/switch.png
~~~

在同一终端先设置上述运行库和模型目录。四帧依次开、关、开、关；switch_gpu_us 包含从视口应用请求到 GPU 队列完成的整帧时间，不是单个推理核耗时。RAYWEFT_NR_INPUT_PROBE=1 仅检查输入转换，不运行推理；正式使用时移除此变量。
