# 光纬看模 · Rayweft View

面向本地 SKP、GLB、glTF、FBX、OBJ、STL、PLY 模型的开源 Windows 查看器。先显示可操作的贴图预览，后台准备实时路径追踪，就绪后自动切换到 PBR 光追画面。

**系统要求：Windows x64、支持硬件光线追踪的显卡及对应驱动。** 不支持无硬件光追的设备。光栅预览用于加快打开模型，不是面向非光追设备的兼容模式。

[下载 Windows x64 预发行版](https://github.com/leolee9086/rayweft-view/releases) · [源代码](https://github.com/leolee9086/rayweft-view)

## 快速上手

将压缩包完整解压，保留 presets 目录。打开 rayweft-view.exe 后拖入静态模型，也可以按 Ctrl+O。GLB 支持自包含三角形网格与内嵌 PNG、JPEG，以及通过扩展声明的 DDS、WebP。首次编译光追管线可能需要数十秒，此时可继续操作预览。实测环境为 Windows x64、RTX 4070、Vulkan。

### Alpha 94 · 离原点较远时也能吸到正确材质

近距离查看远离世界原点的模型时，旧版有时能点选实体，吸管却取不到材质。现在选实体、吸管、油漆桶和拖放底色图都以同一像素下最近的几何面为准。脚本可从 `transform_pick` 的 `hit.material_row` 直接取得[材质清单行号](docs/transform-commands.md#alpha-94同一像素的实体和材质)。

### Alpha 93 · 禁用材质面板也能撤销

如果只想通过脚本改材质，启动前设置 `RAYWEFT_NO_MATERIAL_PANEL=1`。工具栏和窗口清单会隐藏「材质调节」，仍可拖图、修改自发光、撤销和重做。正常启动时，直接关闭材质窗不会丢掉当前材质或历史。[命令示例与开关说明](docs/transform-commands.md#alpha-93无检查器时回放材质历史)。

第一次打开「材质调节」时就可以启用吸管。展开实体树等辅助窗口不再抢走视口焦点。

### Alpha 92 · 给一盏灯加减一档

选中灯具，在「实体属性」点「+1 档」把当前强度加倍，点「−1 档」减半。立即生效，不用再点应用。每次调档都能单独撤销，和移动、旋转共用一份历史。只改变所选灯的强度，不改相机曝光或 IES 配光。

如果刚改了色温等参数，先点「应用灯光」再调档。按钮变灰是为了保护尚未提交的草稿。命令也能调半档，见 [相对调光](docs/transform-commands.md#alpha-92相对调光)。

### Alpha 91 · 属性面板拖动跟随视口模式

在「实体属性 → 变换修改器」选择移动、旋转或缩放，再左右拖动对应轴。以前切到旋转或缩放后，面板上的轴按钮依然平移物体；现在可以绕共同枢轴旋转、沿单轴缩放或等比缩放。松开只记一次撤销，按 Esc 取消。

详见 [拖动尺度与多选枢轴](docs/transform-commands.md#alpha-91属性面板实时拖动)。

### Alpha 90 · 完整机位可以撤销，也能交给无头出图

「摄像出图」中换焦段、拖动焦距或取回已记住的机位后，可通过变换检查器撤销和重做。切机位时，位置、方向、滚转、轨道距离和镜头视角一起恢复。只调焦距不移动相机实体。

窗口 MCP 调用 `camera_view`，仅传 `document` 查询，也可传世界机位及焦距。返回的 `view` 可直接展开到无窗口 `render_frame`。详见 [完整机位操作与示例](docs/transform-commands.md#alpha-90完整机位的取回撤销和无头复用)。

### Alpha 89 · 大画幅和批量机位共用采样工作区

摄影面板选择「路径均值」时，同一次出图只建一条均值计算管线。切换分块或机位后，首个有效样本会先清空统计值和计数，先导训练帧不参与。普通成片与 OIDN 共用这条路径；「增强插件末帧」仍直接读取插件输出。

无头分块原来已经在每次遍历内共用管线，现在正逆序或不同块尺寸的对照也共用一条。改变工作尺寸只换统计和读回缓冲。计时中 `stage_ms.film_prepare` 单列首次统计工作区准备，以前这段时间计入首块准备。

例如 20480×11520、核心边长 768 的单机位桌面成片共 405 块，均值管线创建请求由 405 次减至 1 次。这不是 405 次冷编译，也不代表光追采样减少。工作区在出图任务结束或取消时释放，不跨设备常驻。

### Alpha 88 · 减轻大画幅增强成片的分块接缝

摄影面板选择「增强插件末帧」时，相邻块在交界处渐变衔接对同一个像素的估计。不会把旁边的颜色抹进来，普通路径均值和无头 HDR 输出不变。

增强插件不再按各窗口的推理结果给纯背景调色。实窗双面板场景中，原来跨带相差最多 5.4 个色阶的平坦背景，在五处抽测中差值均为 0。

在一组渐变棋盘录制中，末帧接缝最差一列的额外跳变由 0.928 降至 0.382 个 PNG 色阶。局部推理的整体明暗仍可能不同。见[测量、资源开销与限制](docs/enhanced-tiles.md)。

### Alpha 87 · 减少移动发光面的照明拖尾

用往返动画移动发光面时，静止墙面的明暗现在能更快跟上。内置实时重建根据同一表面附近的亮度变化校正历史：连续变化先校正亮度，明显跳变再减少旧样本权重。相机与场景不用每帧重建，也不要求关闭降噪。

在黑室灯板测试中，灯板经过同一位置时，去程和回程的墙面亮度差从近远亮度跨度的约 31% 降到约 13%。快速移动仍有滞后；这是固定相机、单块发光面下的结果，不是所有场景的精度。可查阅[测试方法和限制](docs/emission-receiver.md)。

### Alpha 86 · 调灯、取材和导航

- **调灯**：在实体树选中灯具，打开「实体属性」。调强度、开关、投影、色温或线性 RGB，再应用。带 IES 的灯具在视口显示三维配光线框：某方向越亮，该方向的线框越长。整体按峰值归一，不能用它判断照射距离。
- **取材和涂刷**：在「材质调节」点「吸取材质」，左击源物体。按住 **Shift**，左击目标物体即可涂刷，松手回到吸管。可以连续取材或涂刷，按 **Esc** 或右键退出。油漆桶替换整个目标材质槽，所有共用该槽的面都会改变；误刷可在材质面板撤销。
- **移动相机**：按 **1 / 2 / 3** 切换轨道、飞行、行走。飞行和行走用 **WASD** 移动、右键拖动转头；滚轮每两格将基础速度加倍或减半，也可在工具栏输入速度。按住 **Shift** 临时四倍速。飞行用 **Q / E** 下降、上升；行走保持当前高度，不跟随地形，也不检测碰撞。
- **改键**：点击工具栏「快捷键」，可按动作、按键、命令名或模式搜索，例如 `飞行 Shift` 或 `鼠标左键 只读`。点击「改键」替换，或「添加」保留原绑定。录入后点「确认绑定」；单独的修饰键要松开才会录入。还可清除、单项恢复或全部恢复默认。
- **保存模型**：模型载入后，即可点击「保存模型…」或按 **Ctrl+Shift+S** 另存 USDC，不必等光追准备完毕。**Ctrl+S** 是 PNG 截图。

更多示例见[窗口命令和验证说明](docs/transform-commands.md)。

### Alpha 85 · 编辑场景与预览动画

1. 打开「实体树」，按中文名或完整实体编号查找节点。在名称框中填写名称，选择「新建根组」「添加子组」或「改名」。移动时先点「移动此项」，再选择新父节点，点「挂到所选节点」。删除整枝需要确认；可用「撤销」「重做」恢复。
2. 打开「实体属性」，在「移动」「旋转」「缩放」中切换。拖彩环绕世界轴旋转，拖方头沿单轴缩放，拖中心等比缩放。多选可指定共同枢轴。点「重置手动变换」恢复首次手动编辑前的局部矩阵。
3. 选中组合、模型、灯或相机，点「挂载往返动画」。默认沿父坐标系 X 轴以 1 米为振幅，4 秒完成一个周期。点击「定位并暂停」，比较第 1 秒和第 3 秒；「停止」回到手动编辑的姿态。

编辑和动画保存在当前文档的内存中，未写回源模型。详见[窗口 MCP 与插件接口](docs/transform-commands.md)。

### Alpha 49 · 同一实例中的多种介质

显式边界按硬件实例和介质材质槽共同匹配。合批的不同介质可以嵌套，也可先进入的先退出。优先级数字越小越优先；同级最近进入者优先。折射率相同的直穿不再额外触发介质轮盘。

`tools/interior-overlap.py` 以相同折射率、纯吸收隔离验证五组边界顺序和优先级。对可能同时占用的壳，请使用不同介质材质槽或独立硬件实例：同一实例、同一材质槽的重叠仍不能区分。最多同时八层，相机仍需在介质外。

### Alpha 48 · 显式介质导入检查

`RAYWEFT_interior` 在导入时按 glTF 网格和材质合并三角形图元检查。允许法线、UV 缝处的同坐标拆点；不按距离焊接。缺面、同向重边、退化三角形、顶点多扇环或独立壳整体反向时，导入会报错。普通玻璃和开放薄片不启用此检查。可用 `tools/interior-boundary.py` 复验。

这是网格局部空间的拓扑检查，不检测几何自交、蒙皮变形后的闭合、变换退化或运行时实例身份冲突。每个独立壳须朝外；不支持用反向独立内壳表示密封空腔。请勿将其当作自动修复工具。

### Alpha 47 · 修复远离原点的实体薄玻璃漏交

显式介质在三角形上重建界面，只限制下一段的求交起点，不再把防自交偏移从吸收或散射光程中扣掉。建议使用 Alpha 46 的项目升级后重新出图。

`tools/interior-slab.py` 用 4 毫米平板对照双面多程解析解；`--angle` 可选 0、45、60 度。原点、横移或轴移 100 米共九组，RTX 4070 上线性 RGB 通道均值最大绝对误差 0.000231。此结果不保证任意坐标、极薄间隙、掠射角或病态实例变换；下述实验性介质限制仍适用。

### Alpha 46 · 实体透射与次表面散射（实验）

现在可以用 `RAYWEFT_interior` 显式声明均匀介质。吸收与散射系数按每米计，光线在实体内随机游走。修复强散射路径被表面反弹预算提前截断造成的变暗。示例生成与白炉测试见 `tools/interior-sphere.py`、`tools/interior-furnace.py`。

请从介质外拍摄，每个边界使用独立、闭合、朝外的网格实例和光滑白色纯透射材质。不支持相机初始介质，介质内直接光 MIS 尚未接入。普通玻璃不会自动开启散射。

单幅拍摄可用 `--budget-ms` 限定采样时间（不含预热、回读与显影），也可保存 `--guides` 后用 `--develop --guides` 单独显影。

### Alpha 84 · 统一设备管线与缓存

桌面窗口、无头 MCP、快速导出、渲染工具和硬件测试共用同一套设备初始化和缓存规则。窗口与无头光追按设备能力准备**场景无关管线集**。改变模型、相机、灯光和输出尺寸时继续使用这些入口。快速导出只绘制光栅预览，跳过光追着色模块。预览、画面呈现、样本统计和增强插件也使用设备缓存。

在 RTX 4070 上用同一小型 GLB 各测一次重开，从程序内部计时起点到光追首帧 GPU 完成，Alpha 83 约 1.65 秒，Alpha 84 约 1.21 秒。模型可操作时间分别约 0.71 和 0.74 秒。首次编译时间取决于驱动状态，独立探针首次准备光追曾耗时 61 秒，其中主计算管线的驱动调用约 58 秒。测试没有清空驱动缓存。

### Alpha 83 · 撤销和重做新增配光灯

拖入 `.ies` 后再移动灯具，在「实体属性」连续点击两次「撤销」，第一次把灯移回原位，第二次移除这盏灯和它的照明。即使当前没有选中对象，也能点「重做」依次恢复灯具和移动。撤销后提交另一项变换或创建新灯，原来的重做分支随之释放。

窗口 MCP 的 `ies_add` 和 `transform_history` 使用同一条历史。光追准备期间就能撤销，稍后只挂接场景中仍然有效的灯。追加模型后也能重做，恢复的实体沿用原句柄。详见[实体变换命令](docs/transform-commands.md)。

### Alpha 82 · 暗处的暖色亮斑

相机停下后，墙面和布料上偶尔会留下很亮的暖色斑点。新版在实时漫反射重建时检查附近表面和采样方差。噪声仍高的区域会继续使用中等范围的滤波，砖缝等缺少相近朝向表面的位置会限制孤立亮峰。光源本身、镜面分量和原始路径积分保持原有流程。

设计参考 [SVGF 的分层方差滤波](https://research.nvidia.com/publication/2017-07_spatiotemporal-variance-guided-filtering-real-time-reconstruction-path-traced) 和 [RELAX 的邻域秩判断](https://github.com/NVIDIA-RTX/NRD/blob/master/Shaders/RELAX_AntiFirefly.cs.hlsl)。光纬使用重投影后的深度、法线和历史估计误差判断支持程度，只改当前重建输入。受限采样下的罕见真实亮部仍可能被低估，参见 [Zirr 等对亮斑重加权的分析](https://cg.ivd.kit.edu/rwmc.php)。

在 RTX 4070 的 Bistro 暖灯街景窗口中，静置至 128 帧，固定暗墙区域的暖峰由 Alpha 79 的 158 个降到 40 至 44 个（候选程序 40 个，发行程序 44 个）。前十几帧的变化小。此处用 7 × 7 邻域中位数作背景，统计比背景亮至少 12 灰阶且红蓝差至少 6 灰阶的局部峰值。阈值用于对照画面，渲染器不区分颜色或场景。

可在源码仓库根目录运行 `python tools/check_diffuse_fireflies.py --baseline 旧版程序路径 --reference 8192`。脚本生成玻璃后小灯照射曲面的场景，同时检查亮峰、灯芯、暗部均值和相对另一随机种子高采样参考的误差。

### Alpha 81 · 拖到哪里就放到哪里

第一个模型沿用文件坐标。再次拖入时，先在想放的位置松开鼠标，再选择操作。

- **继续编辑** 按松手时的位置追加。当前镜头、选择、灯光和编辑历史都会保留。在这个场景里继续拖入模型时，每一项都记住自己的落点并依次加载。
- **打开新文件** 在新文件成功载入后替换场景。下次拖入模型会再次询问。Ctrl+O 也可以直接打开新文件。
- **取消** 跳过这一项，继续处理队列中的下一项。

加载时，青色小框先标出落点。拖动圆点可以调整位置，拖动中加载完成会等到松手再放下。GLB 和 glTF 在读到尺寸后显示估计范围，完整几何到齐后按实际包围盒摆放。模型太大或太小时，小框只提示位置，旁边的数字给出实际尺寸或带「约」的估计尺寸。

拖到水平面时以底部中心对准落点，拖到墙面时让背面贴墙。拖到空白处时，优先放在世界地面（Y = 0）。平视、仰视或交点过远时使用镜头目标所在的深度。模型保持原来的方向和比例。

追加会为新模型分配独立的材质和贴图编号。光栅预览保留已有的几何缓冲，光追场景在后台重建。蒙皮模型暂时只能单独打开。撤销和重做支持变换、材质编辑，暂不支持撤销整次导入。

自动化可用 `model_import`，`action` 取 `drop` 或 `open` 时传入模型绝对路径 `path`。`viewer_snapshot` 的 `imports.prompt` 有值时，用 `action=choose`、提示中的 `ticket` 和 `choice`（`append`、`open` 或 `cancel`）回答。检查 `imports.files`、`imports.generation`、`imports.queued` 和 `loading` 确认进度。

`action=drop` 可选传 `pixel=[x,y]`，单位为视口左上角起算的物理像素。省略时保留文件原坐标。加载期间可读取 `imports.placement`，用 `action=reposition` 传入对应的 `ticket` 和新的 `pixel`。`size` 以米为单位，`exact` 表示尺寸是否来自完整几何。

### Alpha 79 · 纹理导入插件与实例编辑

按 H，在「导入插件」中搜索扩展名、名称或格式，查看启用状态与本次会话是否已使用。开关在下次打开模型时生效，不改变已打开的场景。设置保存在 %APPDATA%/Rayweft 下，可用 RAYWEFT_SETTINGS_DIR 指定独立配置目录。

```powershell
./rayweft-view.exe --texture-plugins
./rayweft-view.exe --texture-plugins disable MSFT_texture_dds
./rayweft-view.exe --texture-plugins enable MSFT_texture_dds
```

PNG、JPEG、WebP 和 DDS 都通过纹理插件注册。窗口、CLI、MCP、材质选图和图片拖放使用同一目录。每次导入开始时固定启用状态。glTF 和 GLB 先选择图片来源，再读取所选字节。禁用可选扩展时读取备用图，禁用必需扩展会给出错误。已选中扩展时无需提供备用 PNG。

同一模型中指向相同 URI 或缓冲区间的纹理共用一份解码结果。光栅预览、预览导出和光追都使用这份像素。刚性 glTF 按节点独立移动，两个节点即使同名、引用同一个网格，也能单独撤销和重做。蒙皮模型仍按整模处理。详见[纹理插件契约](https://github.com/leolee9086/rayweft-view/blob/v0.1.0-alpha.79/docs/texture-plugins.md)。

支持二维 8 位 DDS（包括 BC7）。保留顶层尺寸和 alpha；兼容设备可直接用 BC7 块预览，光追图集仍使用 RGBA8 并重新生成 mip，须预留显存。高精度 DDS 不静默降精度。镜面光泽工作流读取彩色镜面反射率和光泽度。窗口与无窗口出图共用分块布局，PNG、EXR 不写入工作块邻域。

### glTF 窗玻璃与透射标定

`KHR_materials_transmission` 未提供体积或 `KHR_materials_volume.thicknessFactor` 为零时使用薄片路径；正厚度走实体界面。这里按材质定义判断，不按名称猜测，也不代表已实现体积吸收或厚度贴图。

`cargo test --release --locked --test thin_window_gpu -- --ignored --nocapture` 以黑天空和单位发光条检查薄片视线与正入射透射。光滑、无吸收、折射率 1.5 的平行薄片参考透射为 12/13，发光条投影宽 64 像素。检查线性 EXR，不使用色调映射或重建图。

硬件测试还将相机放在白板和玻璃之间，只让灯光穿窗，在 0°、55° 两个方向用独立 s/p 菲涅耳公式校验受光。它不验证粗糙玻璃、体积吸收或降噪重建质量。

**近似选项**：`THREERT_APPROX` 是位掩码，不是质量等级。默认 126，显式 127 复现旧版全透阴影。0 只关闭以下七项，不表示缓存、复用、路径截断等误差全部消失。渲染记录中的 `approx` 为所请求掩码；连续覆盖材质会禁用不相容的遮罩近似。

| 位值 | 影响 |
| --- | --- |
| 1 | 跳过解析灯和天空的玻璃阴影衰减，默认关闭 |
| 2 | 介质阴影仅计算均匀介质 |
| 4 / 8 / 32 | 分别简化后续路径、发光面可见性、深层遮罩，可能改变遮挡 |
| 16 | 剔除远处发光面候选，可能漏光源贡献 |
| 64 | 粗糙度正则化、透明主路径与高光复用等组合，不是单纯降噪 |

默认阴影仍沿直线评估，不求折射焦散；有厚度或粗糙界面不是完整体积输运。

### 实验性实体介质（开发版）

光纬通过 ThreeRT 主路径追踪封闭网格内的 RGB 吸收和散射。仅对明确声明 `RAYWEFT_interior` 的 glTF 材质启用，未标注资产不推断厚度或散射。不是 Khronos 标准扩展。
在 `extensionsUsed` 中声明扩展，材质使用白色无纹理、无涂层、非金属、粗糙度零、完全透射且 `KHR_materials_volume.thicknessFactor` 为正的闭合边界。示例材质扩展：

```json
"RAYWEFT_interior": {"absorption":[0.08,0.45,1.1],"scattering":[1.2,1.2,1.2],"g":0.4,"priority":1}
```

系数为每米 RGB 非负值，`-1 < g < 1`，优先级为 0–65535，数值小者优先。实际路径长度由网格决定，体积厚度标记不代替几何。使用外部相机、法线朝外、每个边界独立实例。当前未自动验证闭合与相机初始介质，重叠集合最多同时 8 个，失配或溢出会终止该路径。不能把该版本用作复杂嵌套场景的无偏参考。
仅相函数采样，尚无介质内光源 MIS；直线阴影不模拟穿越折射实体的焦散。显式实体内部的碰撞和内反射不消耗普通表面反弹额度，按折射率补偿后的路径权重做俄罗斯轮盘。高光学厚度仍可能有高方差与长尾成本。不要把低采样验证图当作最终材质效果。

`uv run --no-project --with numpy --with trimesh --with OpenEXR --with pillow python tools/interior-furnace.py --out target/furnace-demo`：独立白炉测试，单位均匀环境、无吸收，三档散射系数下球心和环带线性均值应为 1，允许 2% 采样误差。

在项目根目录运行 `uv run --no-project --with numpy --with trimesh --with pillow --with OpenEXR python tools/interior-sphere.py --out target/sss-demo`，对比同一网格的无色、纯吸收和吸收加散射，保留未降噪线性 EXR 与同曝光预览。

### 分量显影对照（研究工具）

在仓库根目录用 `uv run --no-project --with numpy --with OpenEXR --with pillow python tools/denoise-pair.py --source 采样目录 --out 新实验目录`，输入为同时启用 `--guides --signals --sample-stats` 的整帧结果，实验目录与输入须支持同卷硬链接。先检验线性分量重构，再用 CUDA 比较保留自发光或并入镜面两种方案。

再次运行同一命令并追加 `--joint 整图双引导显影目录 --reference 独立种子更高帧数的采样目录 --roi 名称:x,y,宽,高`，对比同曝光的线性和显示误差。需自行保证同一资产、版本及相机；参考仍有噪声。自发光直加可能重新引入亮点，分量方案不作为默认输出。

### 最终积分噪声定位

整帧 `--sample-stats --signals` 至少两帧时，额外输出两个有符号浮点 EXR 数据容器。`cov-diffuse-specular-emission` 的 RGB 是各分量亮度与总亮度的样本协方差；`cov-direct-variance-residual` 的 RGB 依次为分离直射协方差、总亮度样本方差、总方差减四项之和。复用帧相关，不能除以帧数冒充独立估计误差。通道按 Film 存储归类，镜面含透射，分离直射不是全部直接照明。

`uv run --no-project --with numpy --with OpenEXR --with pillow python tools/film-covariance.py ./任务目录 --out ./分析目录 --roi wall:255,480,94,130`。分析目录须为新目录。区域四项顺序为漫、镜、自发光、分离直射；最大贡献颜色依次为绿、蓝、橙、紫。数值包含抗锯齿抖动和高亮边界变化，不直接代表显示后可见噪声。

### 从线性 EXR 显影（开发版）

整帧 `--render` 使用 `--sample-stats --guides`（MCP 对应 `sample_stats`、`guides`）会从同一组原生 GPU 样本累积反照率和世界法线，输出 `guide-albedo.exr` 与 `guide-normal.exr`。可与 `--signals` 并用，额外占用每像素 32 字节统计缓冲。

`rayweft-view.exe --develop --guides ./任务目录/sample-mean.exr ./引导显影目录` 要求同目录内的两个引导文件与原图来自同一任务。只检查尺寸及数值，不验证外部文件的相机姿态；不要混用任务。按有噪辅助层处理，不把玻璃后所有物体视为已正确引导。当前此选项不改变窗口和分块输出。

`rayweft-view.exe --develop ./sample-mean.exr ./新输出目录` 直接使用已积分的线性 RGB EXR，调用完整包内的 CUDA OIDN RT high（仅颜色），不重新渲染。末尾可追加曝光补偿档数，例如 `5`，否则用原图亮度直方图 80%–95% 区间测光。
输出未曝光的 `denoised.exr`、共享曝光与白点的 `raw.png` 和 `final.png`、记录后端与时间的 `develop.json`。曝光只用于观看，测量仍以输入 EXR 为准；降噪均值不能替代物理参考。目录必须不存在。

### 隔间漏光诊断

`uv run --no-project --with numpy --with OpenEXR --with pillow python tools/partition-leak.py --out target/partition-run` 在同一几何上保留两套机位。`inside-*` 为封闭暗室内零能量参考；其余四帧的针孔恰在两墙交线上，属于主射线零距离自交压力测试，不应将其暗侧条纹解释为普通房间中的缓存漏光。统计源为线性 Film，图像从上至下为单跳、八跳无缓存、八跳仅缓存、默认八跳。

### 多跳漫反射校验

研究脚本 `uv run --no-project --with numpy --with OpenEXR python tools/parallel-radiosity.py --out target/radiosity-run` 在新目录创建独立夹具：两块 4×4 米平行朗伯板，相距 2 米，反射率 0.8，四周单位天空。以零填充 FFT 计算两板间的形状因子积分，比较 128 和 256 网格及 1、2、4、8 跳硬件测量。无需将 Python 打入发行包。

`bounce_cap` 限制显式路径，并不截断缓存提供的后续光照。`result.json` 的 `transport` 标明缓存模式与复用配置（可用不代表每个像素都命中）。仅本夹具在关闭缓存时按对应阶数验收；开启缓存时一跳以直接光为准，二跳及以上对比接近收敛的 16 阶参考。这个判据不外推到其他场景。

### 天空穿窗积分验收

`cargo test --release --locked --test sky_window_gpu -- --ignored --nocapture` 在独立黑壁夹具上分别验证开孔和 IOR 1.5 光滑薄窗。白板与 2×2 米窗平行、间距 2 米。每个像素按中心位置独立对窗面作 64×64 中点积分，权重为 `T cos²θ / (π r²)`；不含微小接收板和玻璃之间的高阶互反射。
固定 96×96、512 帧，比较普通采样和 80% 窗孔混合采样的原始线性亮度。要求均值相对偏差小于 1%，且窗孔采样降低 RMSE。这不是室内多次反射验证或等时性能结论。

### 固定全景环境（开发版）

在 `--render` 或 `--mcp --headless` 前指定 `--panorama <全景路径>`。只在启动时读取一次 RGBE HDR 或 OpenEXR 经纬图，沿用视口默认值（旋转 0°、环境 0 EV、背景可见、棚拍主灯关闭）。不与 `--light-rig`、`--uniform-sky` 叠加。结果中 `light_rig.sky` 为 `panorama`。

~~~powershell
./rayweft-view.exe --panorama ./room.hdr --render ./model.skp ./out compare --width 960 --height 832 --frames 64 --tile 448 --compare-tile 960 --halo 16 --cache-pilot 32 --no-fast-bounce --sample-interfaces
~~~

该例在同一份冻结缓存下输出六块 `linear.exr` 和单块 `alternate.exr`，仅比较原生路径均值，不经过增强插件或成片降噪。

### 静态灯组与 IES（开发版）

在启动参数前指定 **--light-rig 灯组JSON 配光根目录**，可用于窗口、--render 和 --mcp --headless。灯组在启动时固定；使用新模型时仍沿用本次进程的灯组。没有显式环境时，灯组使用零辐亮度背景而不是 Studio 主光。仅解析图中的静态灯光，不自动加载其他模型、动画或环境。

~~~powershell
./rayweft-view.exe --light-rig lamps.json ./ies ./room.glb
./rayweft-view.exe --light-rig lamps.json ./ies --render ./room.glb ./renders test01 --frames 64 --sample-stats
./rayweft-view.exe --light-rig bistro-rtxdi.scene.json ./ies-profiles --rtxdi-sky --render ./bistro.gltf ./renders sky01 --frames 256 --sample-stats
~~~

`--rtxdi-sky` 是显式的对照预设，放在配光目录后，与 `--uniform-sky` 互斥。按 RTXDI FullSample fdbd9b36 与 Donut 52efbe37 的默认参数生成 2048×1024 线性环境，使用第一盏方向灯作为太阳，法向照度设为 1，保留环境日盘及单独方向光。它不是物理日光模型，也不包含自动曝光或场景动画。原始线性均值不作显示补偿。

硬件回归 `cargo test --release --test ies_gpu -- --ignored` 需要将 `RAYWEFT_IES_TEST_DIR` 指向 NVIDIA RTXDI-Assets 的 ies-profiles 目录；检查 Umbrella 轴向白板绝对亮度、正交光强比和灯具旋转。

~~~json
{"graph":[{"type":"PhotometricLight","profile":"washer.ies","translation":[0,3,0],"rotation":[-0.70710678,0,0,0.70710678],"intensity":1,"tiltDegrees":0}]}
~~~

- PhotometricLight 直接读取光强网，intensity 是调光倍率，省略为 1。局部 −Z 为光轴，+X 为 C0，+Y 为 C90。旋转是 xyzw 四元数，位置为米。tiltDegrees 是 TILT 的灯泡倾角参数，不是灯具姿态。支持 NONE、INCLUDE 或同目录内外部倾角表。色彩需由场景指定，未提供时白光。
- Donut 风格的 PointLight / SpotLight 指定 profile 时以峰值归一化并乘场景强度；仅显式 innerAngle / outerAngle 形成额外角度遮罩。光度表按原始非均匀网格双线性插值，不用聚光锥拟合；无配光时普通聚光灯使用其角度参数。缺失指定文件时报错，不替换成默认灯。
- IES 为远场测量，不足以重建发光面的近场空间分布。数据源来自 [RTXDI-Assets](https://github.com/NVIDIA-RTX/RTXDI-Assets/tree/1da7b749ef0e3fb606ab46dde8e5bfbacd078a02/ies-profiles)，不随包提供。19 份真实样本都是 Type C；Type A/B 仍需实测仪器数据对照，不能把解析测试当作全标准合规认证。

以下是默认操作的节选。实际按键以「快捷键与鼠标」窗口为准。相同按键在不同模式下可执行不同操作，鼠标单击和拖动也可共用一键。只读项由界面框架处理，列出供查询。

| 操作 | 功能 |
| --- | --- |
| 轨道：左键拖动 / 右键拖动 / 滚轮 | 环绕 / 平移 / 缩放 |
| F / I | 重新取景 / 标题栏信息 |
| R | 光追就绪后切换预览与光追 |
| Ctrl+S | 在模型目录保存 PNG，保留同名旧图 |
| Ctrl+Shift+S | 另存当前模型和生效材质为 USDC |
| 拖入等距柱状 HDR 或 EXR | 替换光追天球，保留当前模型和相机 |
| [ 和 ] | 天球旋转，每次 5° |
| - 和 + | 天球曝光，每次 0.5 EV |
| B / L | 切换背景显示 / 切换附加主光 |

按 **H** 打开或隐藏中文环境面板。拖入 HDR / EXR 后自动展开；可调整天球旋转、曝光、背景可见性、太阳倍率、方位角、高度角和角直径。太阳倍率默认为零，增加后可勾选跟随天球旋转。角直径越大，阴影边缘越柔和。Ctrl+S 截取场景画面，不包含面板。也可以从命令行依次传入模型和天球路径。

GLB 导入时并行解码纹理。预览使用底色和 UV 变换，光追使用法线、粗糙度等完整 PBR 通道。天球照明在光追路径生效。建议使用 2:1 全景图，单张上限 3400 万像素。中文界面使用本机微软雅黑、黑体或宋体。「背景补偿」调整相机直接看到的天空亮度（±8 EV），环境照明和反射采样沿用原亮度。静止累积 128 帧后复用已渲染图像，移动相机或更改环境后重新采样。

## 在线天球 · Poly Haven

打开模型后按 H，选择「在线天球 · Poly Haven」。首次点击时加载目录，按英文名称或标签搜索，例如 studio、sunset、courtyard。每页显示四张预览图，选择 1K、2K、4K 或 8K 后点击「下载并应用」。先用 1K 选好光照，再按需要提高分辨率。下载完成后校验长度和官方 MD5，再解码、缓存和应用。当前模型与相机保持原位。

素材来自 [Poly Haven](https://polyhaven.com/hdris)，遵循 [CC0 许可](https://polyhaven.com/license)，客户端使用其[官方 API](https://polyhaven.com/our-api)。仅访问资源服务，模型留在本机。目录缓存可点「更新目录」刷新。默认缓存位于 %LOCALAPPDATA%/Rayweft/PolyHaven；该目录只读时尝试程序旁的 cache/PolyHaven。可指定 RAYWEFT_CACHE 作为缓存根目录。缓存过的天球也能直接拖入查看器。

## 查看工具插件

打开模型后点击左上角「查看工具」。前、后、左、右、顶、底和等轴测方向直接控制光纬相机，保留当前焦点和距离；F11 切换全屏。等轴测方向仍使用透视投影。

### 保存模型与材质

主工具栏「保存模型…」和 Ctrl+Shift+S 都从当前文档另存 USDC，不依赖光追场景或材质插件。保存的是模型的创作姿态，不是播放动画时的临时姿态。其他格式从「材质调节 → 保存与导入」选择。材质调节和油漆桶仍需要已就绪的材质编辑服务。

整模导出取当前生效的材质；关闭覆盖时取原材质。单独保存材质取编辑值。请使用新文件名，不会覆盖已有文件。导出在后台完成，等窗口提示成功后再退出。

| 用途 | 选择 | 交付内容 |
|---|---|---|
| 可编辑二进制场景 | USDC | 模型及同目录 textures_… 贴图目录 |
| 文本检查或版本管理 | USDA | 文本场景及相对路径贴图目录 |
| 单文件传递 | USDZ | USDC 和 PNG 贴图全部装入一个标准包 |
| 当前材质复用 | MaterialX | .mtlx 和相对路径贴图目录，在另一材质上点击「载入材质」应用 |

导出的是静态模型，不是源工程备份。保存当前 ECS 的网格、实例、节点变换、顶点法线与一组 UV。未导入的动画、约束、渲染器私有特效、相机、环境与编辑历史不随模型导出。SKP 不经过 GLB。OpenUSD 带 UsdPreviewSurface 和 MaterialX/OpenPBR 两个着色上下文；不支持 OpenPBR 的应用只能看到近似效果。盒式投影在 MaterialX 中映射为三向投影，USD 预览着色器使用原 UV，不能保证跨软件逐像素一致。

支持重开本程序写出的 USD 静态场景和 OpenPBR 材质，不是任意 USD 层、外部引用或任意 MaterialX 图的通用导入器。贴图目录请和主文件一起移动。使用 Rust openusd、roxmltree 和共享节点图直接读写，运行时不启动脚本解释器。验证：cargo test --release --locked --lib standard_roundtrip。

### 原生查看工具

标准视角和全屏在本窗口执行。不调用外部查看器。F3D 仅用于开发时的功能参考和独立基准测试。

## 场景与插件的职责边界

- Cordis 管理导入器、资源目录和查看工具的生命周期。格式插件不直接创建窗口、GPU 管线或持有事件循环。
- 内置材质插件发布 [MaterialService 契约](src/plugins/material-api/src/lib.rs)（Cordis 服务 rayweft/materials/v2）。[参数面板](src/plugins/material-panel/src/lib.rs) 和 [固有色拖放](src/plugins/albedo-drop/src/lib.rs) 是独立的插件包，只注入契约，不链接内置实现、ECS 或 ThreeRT。消费者读取当前文档快照，并带文档代次提交命令；提交成功表示入队，应用时宿主再次检查文档。可用替代服务单独测试消费者。
- 光追就绪后，将本地 PNG、JPEG 或 WebP 直接拖到模型表面，按最近几何交点选择材质，并在后台解码。替换时把底色乘数设为白色，可再染色。沿用模型 UV，不自动展开无 UV 的网格。影响所有共用该材质的实例，不改变仅共用原贴图的其他材质。还原当前或全部还原会一并移除替换贴图。图片不会写回模型。HDR、EXR 仍进入环境光插件。
- 仅禁用检查器用 `RAYWEFT_NO_MATERIAL_PANEL=1`，仍可拖图和用 MCP 编辑、撤销、重做；仅禁用拖图用 `RAYWEFT_NO_ALBEDO_DROP=1`。`RAYWEFT_NO_MATERIALS=1` 不加载内置材质服务、检查器和图片替换插件。
- 材质编辑器是独立的 Cordis 插件。硬件光追就绪后点击「材质调节」，点击材质名按名称或编号筛选，也可以点击「吸取材质」再左击模型表面。取材后吸管保持激活，未命中可重试；按住 Shift 切换到油漆桶，松开恢复吸管。右键或 Esc 退出。自发光可独立开关，换图保留非零强度，首次设置非黑发光色自动点亮。按几何最近交点拾取，透明贴图的空洞也可能选中前景。底色与原贴图相乘；粗糙度、金属度调节 PBR 因子，保留原有贴图。共享该材质的实例一起变化。
- 「启用材质覆盖」可对比原始效果和修改效果，关闭窗口不会撤销调整。「还原当前」只重置所选材质，「全部还原」清空本模型调整。修改不会自动写回源文件或缓存，需要另存为标准格式。R 切回光栅预览时显示原始材质。启动前设置 RAYWEFT_NO_MATERIALS=1 可完全不加载该插件。
- 进程状态通信是可选插件。通用 [消息契约](src/plugins/messages/src/lib.rs) 不依赖 Windows、Go 或场景；[共享内存实现](src/plugins/shm/src/lib.rs) 在独立 Cordis 作用域发布服务，按任务分配、随任务释放。卸载后新任务不获取通道，已开始的任务继续完成。设置 `RAYWEFT_NO_SHM=1` 可不挂载该插件，SKP 仍可正常导入。缓存命中不启动子进程。
- 跨语言范例：[Go 发送端](src/plugins/sketchup/shm/latest_windows.go) 通过环境变量 `CORDIS_SHM_LATEST_V1` 打开本地命名映射。Windows x64 单写者以一次原子写发布对齐的 64 位小端字，高 32 位是非零递增序号，低 32 位为状态值。接收端约每 40 ms 取最新快照，任务结束再取一次。短阶段可能被合并，不用于可靠命令、完成确认或模型数据。SKP 约定 1 读取、2 提取、3 传输；最终结果由退出状态和原生资产流校验决定。仅用于可信本地插件，不是安全沙箱。
- Bevy ECS 文档拥有场景层级、组件和变换。共享几何以资源身份分组，不将实例烘焙为多份可编辑网格。
- 提取层生成派生绘制快照，保留实体与实例的映射；窗口与离屏预览共用快照接口。预览按共享网格上传顶点和索引、按实例上传矩阵。相机移动只更新相机参数。
- ThreeRT 当前仍通过模型资产建立独立渲染表示；未来动态编辑需要增量同步，不把预览快照当成第二份场景真相。

## 摄像出图（Alpha 44）

原生模型中声明透明、未设置正裁切阈值且无物理透射的表面，按材质与纹理 alpha 做随机覆盖。相机、阴影和间接光不再将它当作全遮挡实墙。双层表面的覆盖率逐面计算；不把不透明度强行换算成折射率。需要真实介质时可用材质面板显式设置透射与 IOR。

打开模型并调整镜头、材质和光照，点工具栏「摄像出图」。焦距按 24 mm 片高换算，与移动相机不同，变焦不改变拍摄位置。可记住多个机位（含焦距），当前模型会话内有效。复制参数包含 --vertical-fov（度，5–120，默认 45）。

1. 画幅可跟随视口，或选 4K、8K、16K、20K（20480×11520）、自定义及横竖互换。自定义每边 1–32768。固定垂直视角，比例变化会改变左右取景。超过 4194304 像素或单边超过 4096 时自动分块，不再拒绝出图。无需运行脚本。

   大画幅在当前场景上以 768 像素为核心分块，开启世界缓存时以 32 帧全视场先导后冻结。每块独立完成所选帧数，不是整幅共享该帧数。进度按总工作帧显示。PNG 按块带流式写出；EXR 直接写无压缩 RGB32F 块，20K 约需 2.64 GiB。请留出额外临时空间。增强或降噪启用时使用 96 像素邻域，局部推理不能保证与整幅推理一致；降噪为每块独立调用，可能短暂阻塞。取消时保留已完成的机位，未完成图片不发布。
2. 帧数和积分参数独立设置。默认 256 帧、反弹上限 8、关闭快速反弹、逐界面采样、额外 8 次离散透射。可改为单帧；单帧不计算样本方差。
3. 选择来源：路径均值或增强插件末帧。后者需在视口开启增强，使用插件最后一帧的 BGRA8 显示结果，逆 sRGB 后仍是显示线性，不会恢复原始高光。帧数是运行帧数，不是对增强结果求平均。
4. 两种来源均可选择输出 EV、PNG 或 EXR。仅路径均值可使用最终 HDR OIDN。增强末帧不叠加该滤波器，切换不修改原生路径的降噪偏好。最终 OIDN 默认 CUDA，可显式选择 CPU；不自动换设备。要取得原始 HDR 请选路径均值、取消 OIDN、0 EV、EXR。PNG 按 sRGB 编码并截白。设备不支持硬件光追时拒绝启动，不切换到光栅渲染。
5. 选择新文件，或批量输出到指定目录（view-001 起）。可暂停、继续、取消；开始后冻结机位和画幅。视口导航不影响正在积分的镜头；改动灯光、材质或切场景会取消以避免混帧。最终读回、降噪和编码时可能短暂停顿。

## 视口机位与线性快照

打开「查看工具」→「复制出图机位」，把复制的参数追加到下方脚本命令末尾，可复现当前镜头和窗口画幅。只传递位置、目标和物理像素尺寸，不传递未保存的环境或材质调节。超大窗口超出整帧限制时请使用分块模式。

硬件光追就绪后可选「保存线性 EXR…」，使用新文件名。输出当前视口分辨率的实时重建帧，不含 UI、色调映射和神经增强，并非离线多帧均值。保存时会同步回读并编码该帧。

## 原生积分等时整档对照（Alpha 41）

固定镜头命令增加 `--sample-stats --frames 8192 --abba-photo --sweep-ms 200 800`（不再另设反弹、透射、采光口和单个预算）。每个进程共享设备预热，各作业重建场景与历史。A：4 跳快速反弹，折叠界面；B：8 跳非快速反弹，逐界面，额外 8 次离散透射。两者均取原始路径均值，不计显示降噪。独立诊断也可用 --fast-bounce / --no-fast-bounce。

换种子及任务名反序运行，再通过 tools/time-to-error.py 的 --photo 代替 --extra 做阶梯统计。阈值按同档最差重复及所有更高预算判定，不插值。只比较整组策略，不可归因为某个单独参数；不代表含初始化、写盘及最终降噪的总时间。

## Alpha 44：原生无窗口出图

在完整便携包目录打开 PowerShell，直接运行主程序。把模型路径换成本机文件，每次使用新任务名。源码仓库 tools 下的实验工具不随包发布，也不是运行依赖。

~~~powershell
.\rayweft-view.exe --render 'D:\Models\room.skp' .\renders test01 --width 960 --height 540 --frames 64 --sample-stats --signals
~~~

查看 renders/test01 下的 display.png（实时显示）、sample-mean.exr（曝光前原生路径均值）、sample-variance.exr（帧间方差）、分量及 result.json。linear.exr 在整帧模式为实时重建结果，并非上述均值。固定机位加 --eye X Y Z --target X Y Z，Y 向上。默认自动取景可能在室外。SKP 透明度不等于已知介质属性，不按名称自动补偿。

支持 MCP stdio：rayweft-view.exe --mcp --headless <模型路径> <输出根目录>，调用 render_frame。超大图用 --tile 768 --cache-pilot 64 --halo 5 代替 --sample-stats --signals；此时 linear.exr 为分块原生均值。整帧原生均值和分块均值均可只渲染 1 帧；整帧 --sample-stats 只有实际采到至少 2 帧才写出样本方差，单帧不生成虚假零方差。20480×11520 单张约 2.83 GB。只读缓存、透射独立预算和采光口均为实验项；不包含分块神经增强。不是 GUI 新增导出按钮。

### 按时间出图

窗口摄影面板选择「按时间」，秒数按每个机位分别计算，暂停、最终降噪和写盘不占预算。按活动墙钟停止提交，不增加 GPU 等待；显示节流和交互负载会影响完成的帧数。分块仍按帧数，避免不同块抢占时间。

CLI 整帧用 `--budget-ms 60000`，MCP `render_frame` 用 `budget_ms: 60000`，可以省略帧数；同时传 `--frames` / `frames` 时先到先停，都省略时为 64 帧。预算须为正。仅时间模式达到浮点计数上限（2²⁴ 帧）也会停止。

无窗口按吞吐自适应批量检查 GPU 完成，至少采样一帧；`budget_checks` 是预算同步检查次数，`budget_overrun_ms` 为实际超出预算的毫秒数，`stop_reason` 标明时间、帧数或计数上限。计时目标不是硬截止，不保证误差或文件完成时刻。

### 如何测渲染性能（CLI / MCP，timing_version = 2）

**比较生产采样请用 render_wait_ms**，从采样循环开始到设备完成。包括主机编码、提交、路径积分、同帧重建与统计、同步等待；不是纯 GPU 时间戳。--budget-ms 只约束此阶段，按批同步检查，实际值可能略超预算。需要预热时整帧配合 --sample-stats --pilot-frames N，分块用 --cache-pilot N。没有显式预热时首帧成本仍在生产采样内，比较时固定预热策略、画幅、缓存、种子、帧数及信号开关。旧版含预热的计时不要与新版合并。

- stage_ms 按时间顺序切分为输入校验、导入（含解码）、几何提取、相机与材质、设备、建场同步、工作缓冲、先导（如有）、生产采样、回读及各格式输出。未执行阶段可缺省。全字段相加为 through_write_ms：从任务开始到图像写出，不含记录本身和设备销毁，**不是渲染耗时**。
- setup_ms 为准备累计值，pilot_ms 为先导。scene_diagnostics 是 ThreeRT 内部建场诊断（保留每项名称与单位，含顶点数、MB 和可能嵌套的毫秒数）；render_detail_ms 将采样墙钟拆成主机提交与控制（可能含驱动阻塞）和显式等待。CPU 与 GPU 并行，显式等待不能代表 GPU 总工作量。这些明细都不再加到 stage_ms 上。
- 分块 passes 按遍记录工作块边长、块数、各阶段累计值及采样明细；render_wait_ms 顶层只报第一遍，stage_ms 汇总含对照遍在内的整项任务。pass_ms 包括该遍回读与写盘，不作积分性能指标。分块阶段间的显式同步会影响流水重叠，比较时保持分块配置一致。

## 命令系统与 MCP（可选）

在 MCP 客户端中以 stdio 启动独立的查看器进程。示例（按实际位置改写绝对路径）：

```json
{"mcpServers":{"rayweft":{"command":"D:/Apps/Rayweft/rayweft-view.exe","args":["--mcp","D:/Models/demo.skp"]}}}
```

正常启动不监听网络、不接管已有窗口。只把此进程交给可信客户端，客户端可读取当前模型画面、材质及面板状态，修改相机和发光参数。标准输入关闭时该进程退出。截图不读取其他窗口，但包含 UI 时可能显示本地文件名等信息。

- viewer_snapshot 返回窗口尺寸、文档代次、光追与检查器状态；等待 rt=true 且 samples>0 后再截图。camera_orbit 接收像素增量 dx、dy。
- viewer_screenshot 的 ui 布尔参数选择纯视口或包含 egui 的 PNG。material_panel 接收 open、picking；material_pointer 按截图的 x、y 物理像素悬停，sample=true 执行场景拾取；不注入系统鼠标事件。
- material_list 返回文档与材质，material_emission 接受 document、index、color（线性 RGB）、intensity；queued 仅表示入队。先调用 viewer_snapshot 经过主线程，再读取材质验证结果。
- [calibur-rs](src/plugins/calibur-rs/README.md) 是独立集合代数库。[命令插件](src/plugins/commands/src/lib.rs) 按名称索引，在名称内部用来源与参数的结构集合证明分支互斥；未覆盖的状态拒绝执行。插件卸载恢复该子集。两个截图模式共享一项工具定义。[MCP 插件](src/plugins/mcp/src/lib.rs) 仅适配开放给 Automation 的命令，不包含业务名称。关闭对应材质插件后其工具不会注册。
- 独立库测试：`cargo test --manifest-path src/plugins/calibur-rs/Cargo.toml`。协议回归：`python tools/check-mcp.py target/release/rayweft-view.exe <单材质花瓶.glb> target/check`。

## 快速重开与本地缓存

窗口启动时预览、呈现与光追共用一个缓存批次，首次建场和首帧预热也由批次合并保存。`rt_build`、`warm`、`persist` 分别记录建场、预热提交和缓存收尾的主机耗时。默认将 Vulkan 管线保存到 `%LOCALAPPDATA%/Rayweft/PipelineCache`，按设备隔离。`THREERT_PIPELINE_CACHE` 可直接指定目录，显式设为空字符串可关闭管线持久化。`THREERT_CACHE_LOG=1` 输出通过完整性校验的输入字节数和实际写回字节数。驱动采用哪些管线还取决于兼容性和自身缓存。`./tools/check-cache.ps1 -Model <带贴图的建筑.skp>` 使用独立目录验证首次写入和重开读回。

SKP 缓存位于同一根目录下的 AssetCache/skp-v2，存有含几何和贴图的模型转换结果。仅在模型、读取器和 SDK 的路径、长度及修改时间一致时复用，避免逐次扫描大文件内容。因此保留时间戳且等长替换模型时请设置 RAYWEFT_NO_SKP_CACHE=1 绕过缓存，涉密模型也建议提前设置。缓存约 4 GiB，按写入时间淘汰旧项。关闭程序后可自行清理缓存。

应用数据目录无写权限时使用便携程序旁的 cache 目录。RAYWEFT_CACHE 可指定 Rayweft 文件夹的父目录。首次和重复打开测试请区分应用缓存与显卡驱动自有缓存；日志中的 skp_cache=hit 表示跳过转换。

## SketchUp 建筑场景插件

Windows x64 主包内含 SKP 读取器。保留 `plugins/sketchup/rayweft-skp.exe` 的相对路径，不需要另下插件。默认只发布这一个 ZIP；自行构建时可用 `./tools/package.ps1 -StandaloneSkp` 额外生成独立插件包。插件使用本机已安装的 SketchUp C API，也可将 SKETCHUP_API_DLL 指向已获授权的 SketchUpAPI.dll 完整路径。发行包不含专有 SDK。支持的 SKP 版本取决于本机读取器。

按可见性读取群组、组件实例和面，保留层级与变换，把英寸与 Z 向上转换为米与 Y 向上。单侧着色面复用一份双面几何，正反面分别上色时保留不同材质。暂不导入线框、标注、场景页、剖切和其他渲染器的程序材质。无需先在 SketchUp 中手工导出。

Alpha 16 起，SKP 必须使用配套的新读取器。Go 将 RWAS0001 原生资产流写入子进程标准输出，日志走标准错误，进度走可选共享内存。Rust 校验并将网格、法线、UV、索引、贴图、材质与节点直接放入 ECS；预览和 ThreeRT 使用同一场景提取的数据，不再生成、解析或回退到 GLB。旧版 SKP 缓存不会复用。可选缓存保存原始消息，不是渲染器的文件依赖。Alpha 26 起，几何提取完成后，Go 工作线程发送已复制的资产，同时绑定线程释放 SDK 模型。两边均成功才接收场景并发布缓存；日志 serialize_ms 与 release_ms 重叠，尾段墙钟时间看 tail_ms。Alpha 25 起，同一材质批次内按位置、法线和 UV 的 8 个浮点分量逐位比较、原地复用顶点，不改变三角形顺序。哈希碰撞只会错过复用机会。Alpha 24 起，面级几何、法线、STQ 与索引走固定参数的 Windows x64 调用，图层可见性在单次只读导入中复用，每个对象的隐藏状态仍独立判断。Alpha 21 起，SDK 在绑定线程读取调色后的 RGBA，最多四个编码任务与几何遍历重叠，按原顺序传送无损 PNG；仅旧 SDK 或不支持直接读取的图像使用临时 PNG。

不按 SKP 源文件大小拒绝导入。单批次 32 位索引、GPU 缓冲与贴图尺寸、内存和显存仍会限制实际可载入的场景。当前是静态导入，不是实时同步。

窗口底部的进度条按已完成阶段推进：读取模型与材质 → 准备光追引擎 → 构建光追场景与渲染管线 → 预热光追首帧。显示已用时间与可用贴图计数，非剩余时间估算。预览出现后即可交互。

从源码构建插件需要 Go 1.23 或更高版本（在仓库根目录运行）：

```powershell
go -C src/plugins/sketchup test ./...
go -C src/plugins/sketchup build -trimpath -o ../../../target/release/plugins/sketchup/rayweft-skp.exe .
```

## 单体模型格式插件

六种格式共用拖放、Ctrl+O、贴图预览、硬件光追和 --export-preview，不依赖 F3D。

| 格式 | 支持范围 |
|---|---|
| GLB | 静态三角网格，内嵌 PNG、JPEG、DDS 或 WebP |
| glTF 2.0 | 多个相对路径 BIN、插件支持的图像和 Base64 数据 URI。保留目录结构，不加载远端资源 |
| OBJ | 多边形三角化、UV、法线，读取首个 mtllib 或同名 MTL，支持基础颜色贴图 |
| FBX | 静态网格、按材质分组，详见下文 |
| STL | ASCII / 二进制几何，保留原始单位 |
| PLY | ASCII / 二进制三角网格与凸多边形；仅几何，不读取点云、顶点色或高斯泼溅 |

## FBX 与格式插件

窗口、拖放和预览导出通过 Cordis 的 Importers 服务分发到独立 ModelFormat 实现。GLB 和 glTF 共用导入器。FBX 使用内置 ufbx，无需安装 Blender。FBX 转换将静态网格按节点世界变换展开，统一为米制、Y 向上，保留法线、第一组 UV 和材质分组。FBX 和 OBJ 在内存中传递转换结果，无需写入临时 GLB。

支持基础颜色、粗糙度和金属度数值，尝试读取内嵌或模型目录及子目录内的 PNG/JPEG 底色、法线贴图。请把外部贴图随模型一起放好。缺失贴图时使用材质参数。暂不还原动画、骨骼、专有材质图或 D5A 容器。

## 添加 HDR 和环境照明

打开模型后，窗口左上角常驻「＋ 添加 HDR」「在线天球 · Poly Haven」「环境参数 H」。第一项选择本地 HDR/EXR，也可以直接拖入；在线目录按需联网。H 控制参数窗口，截图不包含工具栏。

Alpha 8 保留间接光时空复用，在每帧交错更新约 1/16 的像素历史，并修正 1 spp 下可见性复查的帧序号。长时间测试可用 开发工具 trace_glb 的静置模式（输出目录必须是新目录）：

```powershell
cargo run --release --locked --bin trace_glb -- model.glb target/still-test --still
```

工具在 4、16、64、128、512、2048 帧保存图片并统计孤立亮像素，不启用窗口的静止暂停策略。真实高光也可能触发阈值，需结合图像判断。

## 贴图预览与基准

### 光照查找表预计算

Alpha 36 在启动图形后端时并行预计算 ThreeRT 的玻璃和镜面能量积分表，沿用原有精度和进程内 OnceLock，工作线程不可用时按原路径计算。设置 RAYWEFT_LAZY_LUT=1 可对照惰性路径；THREERT_GPU_TIMING=1 同时记录积分与建场分段。upload_ms 包含加速结构构建，不能直接累加。

### 区分资产缓存与 GPU 管线缓存

使用带贴图的 SKP，输出文件须不存在。每轮四个独立进程，默认一轮，下面的命令运行两轮并交错中间两项：

```powershell
python tools/measure-open.py 'D:/Models/house.skp' target/matrix.jsonl --cache-matrix --runs 2 --gpu-timing
```

每轮在输出目录旁新建临时缓存，仅在子进程内指定路径。先两者均空，再分别只复用一种，最后同时复用；检查 SKP 读取状态、管线校验与写入字节数。退出时清理本次临时缓存，不清空系统文件缓存或显卡驱动缓存。pipeline_hit 表示应用读到已验证数据，不代表每条管线都被驱动命中。

Alpha 35、RTX 4070、161712 逻辑三角形住宅，外部启动至 GPU 完成，两轮原始值（毫秒，非分位数）：

| 资产缓存 | 管线缓存 | 贴图首帧 | 光追首帧 |
|---|---|---:|---:|
| 空 | 空 | 1365 / 1370 | 2106 / 2082 |
| 空 | 命中 | 1357 / 1487 | 1853 / 1996 |
| 命中 | 空 | 628 / 666 | 1618 / 1619 |
| 命中 | 命中 | 684 / 637 | 1361 / 1324 |

### 版本与测量说明

Alpha 34 起，原生场景的底色预览和 ThreeRT 通过同一内容键复用 RGBA 像素，不将展开后的像素复制进 ECS。Alpha 35 起，同一内容键的并发请求只由一名后台消费者解码，其他线程共享结果；不同键独立执行。失败可重试。缓存按写入顺序逐项淘汰，1536 MiB 仅约束缓存保留的像素，超预算单图仍可加载；不限制模型大小或正在使用的图像。原始编码数据保留用于材质编辑和标准导出。

Alpha 33 起，导入线程先交付场景，再派发底色解码任务，不再等待窗口线程完成绘制或处理加载消息；按代次丢弃旧贴图。--stress-rt 的 switch_albedo_us、switch_rt_us 都从当次打开请求开始，分别统计贴图预览和光追首次提交，不含外部进程启动；计算进程内复用时应排除首个模型。若没有独立贴图预览阶段，不记录该项。

Alpha 32 起，Windows Vulkan 层和扩展直接用预分配缓冲区查询，遇到 INCOMPLETE 仍按 ash 的动态枚举流程读取完整结果。设置 THREERT_STANDARD_ENUM=1 可对照原始枚举；--gpu-timing 中 driver_extensions 与 driver_layers 均已包含在 instance 内。

Alpha 31 起，可给下方测量脚本追加 --gpu-timing，或设置 THREERT_GPU_TIMING=1 在标准错误输出 GPU 初始化分段。duration_ 前缀是各自的宿主调用耗时（毫秒），不含外部启动偏移。Windows Vulkan 下 driver_create_instance 包含在 instance 中，不可重复求和；driver_create_device、driver_create_swapchain、driver_destroy_device 测量对应 Vulkan API 调用，可能包含加载层和驱动等待，不是 GPU 执行时间。多次配置取首次，普通启动不额外等待 GPU。

Alpha 30 起，GPU 初始化与命令提供者注册并行。SKP 缓存目录的可写性探测按导入插件生命周期复用，目录消失后重新探测。文件、读取器和 SDK 的版本键仍逐次计算；读取失败不会直接删除已有缓存，只有解码判定损坏才清理。

Alpha 29 起，退出事件先隐藏窗口，释放交换链后再释放视口的窗口引用和 GPU 设备。驱动清理可能滞后于窗口消失。Windows 下可运行以下验收（模型路径替换为本地文件）：

```powershell
rayweft-view.exe --stress-rt 'D:/Models/house.skp' 'D:/Models/chair.skp'
rayweft-view.exe --bench-rt 'D:/Models/house.skp'
```

前者初次打开后交替换模 50 次，每一代提交 4 帧光追；后者执行 30 秒轨道运动，统计呈现提交间隔。private_bytes 是进程私有提交量，working_set 和 peak_working_set 是当前与峰值工作集，均以字节计，不是显存。仅验收模式采集。

Alpha 28 起，预览绘制不再自行触发下一帧，建场进度按约 100 ms 唤醒；输入和光追采样仍独立触发。后台加速结构提交及回读期间预览尝试非阻塞获取设备许可，忙时推迟绘制。退出时分阶段释放场景、预览、交换链与设备。

Alpha 27 起，可先用同一可执行文件和导入插件打开样本预热，再执行：

```powershell
python tools/measure-open.py 'D:/Models/house.skp' target/house-open.jsonl
```

每次创建新进程，默认 30 次，按最近秩报告 P50/P95。输出路径须不存在。只接受命中资产缓存的 SKP；脚本的单次测量超时可用 --timeout 调整，不限制应用正常打开。起点在创建进程之前，window 表示原生窗口创建，model_gpu 是首次模型帧 GPU 完成，motion_gpu 是首帧后自动执行一次轨道旋转的下一次绘制完成，albedo_gpu 是贴图就绪的预览完成（无此阶段则不计），rt_gpu 是首次光追呈现工作完成。含交换链提交，不代表显示器扫描输出或真实鼠标到屏幕的延迟。仅 --measure-open 模式插入 GPU 等待，后续阶段可能受到等待扰动，不和普通日志中的 CPU 提交时间直接比较。


默认优先选择支持硬件光追的 Vulkan 设备。命令行示例：

```powershell
rayweft-view.exe --export-preview model.glb preview.png
./tools/compare.ps1 -Model model.glb -F3D C:/path/to/f3d.exe -Rounds 5
```

Alpha 7 起，单帧导出采用独立的无窗口光栅路径，GPU 初始化与 GLB 解码并行。对照从进程启动到完整 1100×720 PNG 可读，轮换顺序并排除首轮。以下是 RTX 4070、Windows x64、新进程暖缓存、每项 5 次的中位数（毫秒）。

| 模型（1K） | 光纬 Alpha 7 | F3D 4.0.1 |
|---|---:|---:|
| 扶手椅 | 418 | 826 |
| 陶瓷花瓶 | 457 | 650 |
| 沙发 | 393 | 682 |

两端采用各自默认相机和着色方式，光纬测底色预览，只衡量端到端 PNG 导出，不能代表同画质、交互窗口首帧或光追性能。

## 构建与验证

安装稳定版 Rust、Windows MSVC 构建工具和显卡驱动。在仓库根目录执行：

```sh
cargo run --release --locked -- "model.glb"
cargo test --release --locked --lib --test glb
cargo run --release --locked --bin rt_probe
cargo run --release --locked -- --bench-rt "model.glb"
```

应用在 src 中，tools 仅放开发验证入口与合成数据生成器。Cordis 管理导入服务，Bevy ECS 保存文档，wgpu 显示几何预览，ThreeRT 提供原生光追。根清单锁定与 ThreeRT 匹配的 wgpu 补丁，升级时应同步更新。

## 许可

光纬看模采用 [GNU Affero General Public License 第 3 版](LICENSE)（AGPL-3.0-only）。第三方组件遵循各自许可。渲染预设来自 [ThreeRT](https://github.com/meshy-dev/ThreeRT)，见 [原始许可](third-party/ThreeRT-LICENSE)。
