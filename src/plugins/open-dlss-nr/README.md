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

## 预编译与多实例

**在构建机上完成以下步骤**，将生成的 sm_89 目录与 DLL、shaders、ptx 放在一起。适用于实际计算能力 8.9；没有匹配模块的设备沿用 PTX。无需在看模机上安装 CUDA Toolkit。驱动加载预编译模块失败时自动回到本地编译，不改变图结构、采样率或分辨率。

~~~powershell
./src/plugins/open-dlss-nr/native/compile-ptx.ps1 -Build target/OpenDLSS-NR/build -Ptxas (Get-Command ptxas.exe).Source
~~~

两个进程可以只读共享模块和原始权重；GPU 设备、队列、模型实例、历史帧和场景状态各自独立，显存开销仍按实例计算。驱动编译结果按物理设备、驱动和 PTX 摘要隔离，默认存放在 %LOCALAPPDATA% 下的 Rayweft/NR-PTX-v1，RAYWEFT_NR_CACHE 可指定绝对根目录。只选本机可信、当前账户可写的目录。完整缓存直接读；缺失或损坏时仅对该模块获取进程间租约，再校验并原子发布。等待超时可自行编译而不覆盖他人结果。RAYWEFT_NR_NO_AOT=1 用于测试无离线模块的路径。

## 启用

Alpha37 完整便携版解压即可用，无需配置环境变量。打开模型后在工具栏启用 DLSS 5。首次启用从 NVIDIA 的 [RTX Remix 1.6.1 x64 发行包](https://github.com/NVIDIAGameWorks/rtx-remix/releases/tag/remix-1.6.1) 后台读取模型（分段下载约 180 MiB；服务器不支持 Range 时流量更大）。只读取数据，不运行其中的 DLL。验证原始文件、清单和 11 个分片后，原子安装到 %LOCALAPPDATA%/Rayweft/Models/NR-310.8.0，多个窗口共用一份，之后可离线使用。下载期间仍可看模；网络失败后重新勾选即可重试。首次联网耗时另计。手动指定模型目录时不自动下载。

以下环境变量仅供开发或自定义安装使用：

~~~powershell
$env:RAYWEFT_NR_RUNTIME=(Resolve-Path target/OpenDLSS-NR/build).Path
$env:RAYWEFT_NR_MODEL=(Resolve-Path target/nr-local/model310).Path
./target/release/rayweft-view.exe 'D:/Models/house.skp'
~~~

只配置运行库时，工具栏出现开关，初始关闭。设置 RAYWEFT_OPEN_NR=1 默认开启；设为 0 不安装插件。只指向可信本机目录，内含 rayweft_nr.dll、shaders 和 ptx。要求 Vulkan 1.3、FP8、协作矩阵和 CUDA kernel launch，按实际设备能力协商。

每个文档独立保存会话内开关。仅新光追帧进入处理；静止重绘和截图沿用最后输出，界面不进入推理。关闭后停止处理并恢复原生输出，保留设备上的模型、管线和显存供快速重开；切换文档重置历史，退出时释放。首次启用和尺寸变化在准备线程使用同一 Vulkan 队列族的第二条队列上传、预热；不支持两条队列时保持原生光追。准备期间继续绘制，静止到 128 样本后由任务完成通知唤醒。关闭立即撤销显示请求，后台在安全边界取消，已进入驱动的调用不强制中断。需要重新构建 v3 桥，旧版 DLL 不兼容。界面显示“已输出”代表有增强输出缓冲，不表示实际画质评分。

### 背景覆盖和运行库配套

输入的 HDR 纹理为 RGBA16F。RGB 保留曝光后的场景值；A 只传递内部覆盖标记，0 表示 ThreeRT 的未命中且无反应区标记（深度与反应值都为零），不表示材质透明度。合成着色器对这些像素沿用插件自带的原色显示变换，并照常更新历史。窗口内神经色调不再改写纯背景。请将本版本主程序与上述原生构建产生的合成着色器一起部署；帧接口仍为 v3，单独替换旧包的程序文件不能启用这项修正。

## 多实例基准

先设置上面的运行库和模型目录，输出目录必须不存在。以下命令先并发两次启动，再以相同缓存并发重开。仅创建独立的插件缓存，不清空驱动或系统缓存。可用 --instances 1 单独测量。构建脚本传 -ProfileInit 可输出 Vulkan 函数级计时。

~~~powershell
python tools/measure-nr.py 'D:/Models/house.skp' target/nr-run --instances 2
~~~

RTX 4070、驱动 610.88、住宅 SKP、1100×720、37 个离线模块，一轮示例：双进程空应用缓存首次增强 GPU 完成 1596/1578 ms，准备期相机帧提交间隔 P95 18.07/18.65 ms，最长 28.99/31.97 ms；重开 1649/1680 ms，P95 17.47/17.46 ms，最长 28.40/36.21 ms。原生光追首次提交为进程内启动后 1364/1391 ms 和 1417/1418 ms。增强计时从视口首次应用请求开始，帧间隔包括最后一次原生提交到增强提交，但不代表显示器扫描输出。小样本不是性能保证。没有离线模块时 JIT 仍可能需要数秒。

另一次非诊断版并发复测：空缓存增强 1770/1758 ms、P95 18.42/17.92 ms、最大 22.99/33.50 ms，重开增强 2063/2098 ms、P95 均约 20.60 ms、最大 39.39/44.71 ms。两个进程从首次启动就使用相同的只读离线模块，重开不保证更快。禁用离线模块后，两个进程首次共发布 37 个缓存文件，首增强约 7.93 秒；重开各命中 37 个且不写入，首增强约 2.1 秒。

RAYWEFT_NR_REPLAY 指向不存在的输出文件时，下面的集成测试还会回放 4 帧固定 768×768 输入。独立进程对照离线与驱动缓存路径时，测试机上 4 帧 RGB 最大差均为 0。RAYWEFT_TEST_PREPARE 可在 --smoke-rt 下分别设为 cancel、close、resize，模拟快速取消重开、准备期关窗和连续缩放。仅开关测试需设置 RAYWEFT_TEST_FRAME_SWITCH=1；测试后清除这些环境变量。

## 诊断

~~~powershell
cargo test --release --locked --test open_nr_device -- --ignored --nocapture
$env:RAYWEFT_OPEN_NR=1
$env:RAYWEFT_TEST_FRAME_SWITCH=1
./target/release/rayweft-view.exe --smoke-rt 'D:/Models/house.skp' target/switch.png
~~~

在同一终端先设置上述运行库和模型目录。四帧依次开、关、开、关；switch_gpu_us 包含从视口应用请求到 GPU 队列完成的整帧时间，不是单个推理核耗时。RAYWEFT_NR_INPUT_PROBE=1 仅检查输入转换，不运行推理；正式使用时移除此变量。
