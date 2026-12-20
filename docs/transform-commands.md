# 视口实体变换命令

界面：在视口或实体树选中节点后，可在独立原生窗口「实体属性」编辑属性，填写局部绝对位置（米）、旋转增量（度）和缩放倍率，点击「应用变换」。一次撤销恢复整组参数。面板和 MCP 共用文档历史。

窗口 MCP：`viewer_panels {}` 枚举 Cordis 注册的独立工具窗。`{"key":"properties","open":true}` 请求开窗，`false` 关闭。`requested` 是意图，`open` 是事件线程已建窗，`frames` 是本次开窗提交帧数，首次展示需等它大于零。默认键为 `tree` 实体树、`properties` 实体属性、`material` 材质、`photo` 摄像出图、`tools` 查看工具、`browser` 在线天球、`plugins` 导入插件、`environment` 环境、`shortcuts` 快捷键与鼠标。主窗口仍负责视口操纵器和材质吸管。

## Alpha 103：选区七视图与帧率

### 怎样导出一张矢量稿

1. 在模型上点选，或在「实体树」选择组合。若「实体属性 → 世界多选」已有成员，以整个多选集为准。父子同时选中只计算一次。
2. 在「查看工具」调整最小折角（默认 35°），点「导出选区七视图 SVG…」，选一个尚不存在的文件名。屏幕线宽、强度、FPS 及当前镜头不写进矢量稿，关掉屏幕描边仍可导出。
3. 等待查看工具显示保存路径和实际线段数。导出只读取点击时的世界矩阵和共享网格，计算期间可以继续看模型。每个进程同一时间只展开一份选区；没有网格、不完整的三角形、无效坐标、重名或写入失败都会报错。

图纸以 Y 为上，前视图从 +Z 看向原点，顶视图上方为 −Z。中排从左到右是左、前、右、后；顶、底对齐前视图，等轴测在右视图上方。七个 `<g>` 分别以 `left / front / right / back / top / bottom / iso` 命名。图形是可编辑的 `<path>`，无嵌入位图。各视图等比例，按几何包围盒排版，不带真实纸张比例、标注或尺寸。薄片正对边缘时可退化为一条线。

- **线从哪里来**：按世界位置焊接同一点，跨材质和 UV 断缝消除共面三角线，保留开边、折棱及投影轮廓。每个视图用包围盒树筛选可能遮挡的三角形，在线段参数上裁切三个投影半平面和一个深度半空间；合并被遮区间，再输出剩下的可见段。仅在最终图纸精度下合并重叠共线段。
- **适用范围**：静态三角网格及节点变换。非选中物体不挡线；不读材质、透明贴图、骨骼形变或渲染特效。相交实体不做布尔求交，不自动生成缺失的交线。未焊接的细缝、非流形或 T 接点可能留下接缝。密集重叠和大量重复实例会增加 CPU 时间和内存，宜分组选取。

自动化先从 `viewer_snapshot {}` 获取文档号，用 `entity_tree` 选择目标。示例（替换为实际文档号和可写的新路径）：

```json
{"name":"viewer_export_selection_svg","arguments":{"document":1,"path":"D:/drawings/零件.svg"}}
```

命令在同目录临时写入，成功发布后才返回 `document / path / views / triangles / segments`，不覆盖旧文件，不改变相机和光追历史。`viewer_status_overlay {"enabled":false}` 关闭帧率，换为 `true` 恢复。`viewer_snapshot` 还返回：

- `status_overlay.enabled / fps / presented / settled`：从开启起主视口的呈现提交数及对应速率。只计场景帧，不计加载画面、子面板、截图或离线出图次数；不是显示器扫描、渲染器内部采样率或 GPU 计时器。按需绘制时标记「按需」，光追收敛时显示「末次」。首个完整统计窗之前为 `null`，关闭清零。
- `outline_texture_bytes`：实际分配的描边附件尺寸乘逻辑格式字节数，不含驱动对齐、分配池和其它渲染资源。`rt_parked` 表示已收缩光追工作集，不代表驱动立即释放同等显存。

### 插件与工作集

`rayweft-outline` 独立持有批次分区、包围盒投影、描边管线、逐视口缓存、参数及 CPU 矢量稿。预览只适配 ECS 选区和共享绘制，顶点布局和几何着色约定来自 `rayweft-render-device-api`。`rayweft-status-overlay` 每窗独立，`present` 后更新计数和时间，每满 250 ms 更新读数；复用排版，不接管鼠标，不开定时器，不回读 GPU，不主动请求帧。

- 视口保持光栅原点和插值，按投影裁去附件右侧和下侧、用剪裁矩形排除左上空白，留余量防止拖动逐帧分配。空工作组跳过交点求解，全选不建独立遮挡深度，关掉两层或清空选区时释放。位置越靠右下或选区越大，节省越少。
- 普通和神经增强设备都请求 `MemoryUsage`，减小每进程私有分配池。切光栅或最小化时缩减非出图光追历史，保留模型和加速结构；回到光追需重新积累样本。仅失焦或被另一窗口盖住不收缩。

### 实测与边界

Windows x64、RTX 4070、Vulkan。沿用下节 10 万实例（120 万三角形）的独立描边基准，102、103、103、102 交错运行三轮，每次每项 4 帧预热、5 批各 8 帧取中位数，再取各版 6 次运行的中位数。数值是**选择层毫秒/帧**，不是整机帧率。

| 视口 | 版本 | 单选静止 | 单选拖动 | 单选转镜头 | 全选转镜头 | 中央单选 / 全选附件 MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1920×1080 | 102 | 0.080 | 0.158 | 0.489 | 2.776 | 102.83 / 102.83 |
| 1920×1080 | 103 | 0.061 | 0.130 | 0.301 | 2.758 | 36.56 / 71.19 |
| 3840×2160 | 102 | 0.075 | 0.141 | 1.155 | 8.812 | 411.33 / 411.33 |
| 3840×2160 | 103 | 0.060 | 0.120 | 0.312 | 10.116 | 134.06 / 284.77 |

4K 小选区转镜头约少 73%，但本轮全选中位数反而增加 1.30 ms，不能说大选区更快（两版分别为 8.46–16.41、8.65–12.44 ms）。36 帧对照全屏重算，5,584,650 个描边像素逐字节相同，线宽复测轮廓约 2.10 px、折棱约 1.25 px。

**整窗**：固定 1920×1080、1600 个共享立方体实例。相机旋转、推拉和实体旋转、缩放各测小选区与全选，交替开关描边和帧率，共 32 组，各预热 16 帧、测 96 帧。16 对 FPS 开减关的组内中位帧时差再取中位数为 −0.005 ms。桌面存在其它显卡负载，单对变化 −3.14 至 +9.62 ms；没有证据表明读数是稳定瓶颈，也不能用同步帧时证明零开销。单选运镜双关时仍出现 141.84 ms 长帧，不能把卡顿都归给描边。静止 0.8 秒计数不增；开关前后无界面截图相同。

**双开**：同一测试模型、两个 1100×720 进程，外部读取 Windows GPU 进程专用内存。A 光追 → 光栅 → 恢复光追为 1022 → 495 → 1022 MiB；B 始终 1054 MiB，保持 128 样本和独立 FPS 开关。这是特定驱动和场景的实测，不是任意模型的显存承诺。

### 复测命令

```powershell
cargo test --release --locked -p rayweft-outline
cargo test --release --locked -p rayweft-status-overlay
cargo test --release --locked --lib outline_gpu_cost -- --ignored --nocapture --test-threads=1
cargo test --release --locked --bin rayweft-view outline_ -- --ignored --nocapture --test-threads=1
cargo build --release --locked --bin rayweft-view
$env:PYTHONPATH='tools'  # 测试客户端另需 Pillow
python -B tests/unit/automation/selection_svg.py
python -B tests/unit/automation/status_overlay.py --multi
python -B tests/unit/automation/selection_motion.py target/motion-demo
target/release/rayweft-view.exe --bench-selection target/motion-demo/scene.gltf
```

## Alpha 102：小选区局部描边

拖动小零件时，屏幕上大部分像素根本画不到选中线。现在只在选区投影附近求轮廓和折棱的交点、混合线条。原有的线宽、采样位置和前后遮挡判断不变。

### 哪些工作可以省掉

- 拾取与描边共用文档内的网格局部包围盒，弱引用不延长顶点数据的寿命。实例移动后取新的 `Node.global`，用当前相机投影包围盒八角，不用重新扫描顶点。
- 按浮点误差放宽投影边界，再向外留 3 px 给笔触、邻点和抗锯齿。合并可见范围，向外对齐原来的 8×8 工作组。着色器仍使用整屏坐标，合成时只画这个矩形。
- 选区完全移出画面后跳过求交和合成。此时若前景移开，遮挡深度仍然更新，选区回到画面时就能露出原来被挡住的线。
- 选中的网格实例超过 256 个、变换尚未同步、缺少有效包围盒，或投影跨过相机眼平面时，按整屏计算。多个选区相距很远时，合并矩形也可能接近整屏。深度图仍覆盖整个视口，转镜头还要更新遮挡层；显存占用没有因此降低。

### 同机对照

Windows x64、RTX 4070、Vulkan，发布构建。一个立方体网格、10 万个实例（120 万三角形），单选只选其中一个小立方体。两版按 101、102、102、101 的顺序交错运行三轮。每项预热 4 帧，再测 5 批，每批提交 8 帧并排空 GPU 队列；先取各批每帧均值的中位数，再取每版 6 次运行的中位数。下方 101 为本次重测。

单位为**选择层毫秒/帧**，包括命令编码、提交和拖动时的实例更新，不含首次建管线、切换选择、主场景渲染、光追、界面和显示同步。

| 视口 | Alpha | 单选静止 | 拖动单个实例 | 单选转镜头 | 全选转镜头 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1920×1080 | 101 | 0.071 | 0.325 | 0.670 | 2.605 |
| 1920×1080 | 102 | 0.060 | 0.123 | 0.439 | 2.598 |
| 3840×2160 | 101 | 0.084 | 1.139 | 2.132 | 8.513 |
| 3840×2160 | 102 | 0.074 | 0.125 | 1.142 | 8.460 |

4K 下，单拖节省约 1.01 ms（89%），单选转镜头节省约 0.99 ms（46%）。静止和全选转镜头的差异按测量波动看待。结果跟选区面积、遮挡和几何密度有关，不能换算成整机帧率；未与 ModelPort 或 D5 同机比较。

### 画面核对

- GPU 回读对照局部描边与每帧强制全屏重算。36 帧、5,584,650 个描边层像素逐字节相同，覆盖非整工作组尺寸、调线宽、镜像旋转、离屏期间移动遮挡物、重返画面、切换选择和改变窗口大小。
- 独立窗口的 8 张光栅画面与 101 完全相同。跨进程的光追底图有色差，按橙线阈值比较没有差异；在 102 内切换选择前后均为 128 样本，无界面截图逐字节相同。
- 复测两档分辨率，轮廓覆盖宽度约 2.10 px，折棱约 1.25 px。线宽测法、适用范围及显示选项见下节。

## Alpha 101：选中模型描边

在视口或「实体树」点选普通模型。组合会选中其分支中的网格；在「实体属性 → 世界多选」加入多项后，描边跟随实际要拖动的集合，而不是当前浏览的属性行。父子同时入选不会叠亮。清空多选即回到当前项。关闭属性窗口仍可看到选区。

- **轮廓**（默认 2.10 px）：外形、开口、贴图裁孔及可见自遮挡。前方未选模型截断后面的线，不沿遮挡者切口新增线。
- **折棱**（默认 1.25 px、强度 0.88）：按可见几何面的转角画线，默认至少 35°。想保留更多倒角可调低阈值，低细分曲面太碎则调高。三角对角线、UV 分缝、着色法线和材质变化本身不触发描边。
- 在「查看工具 → 选中模型描边」分别调整宽度、强度，设为 0 即关闭对应层。「恢复描边默认值」可还原。宽度按物理屏幕像素而非米计算；这是窗口显示选项，不写入模型。
- 光栅预览与实时光追都在显示变换之后合成。只改变选择不清空光追样本。`viewer_screenshot` 指定 `ui: true` 才含描边；无界面截图、线性 EXR 和摄影输出不含选择线。

### 工作方式和限制

按文档层级版本和入选实体，把现有材质批次拆成连续的实例区间，仍共用索引、顶点、矩阵和底色纹理。选区与其他几何各保留一层反向深度。选区另存投影逆深度的相对斜率：以相邻两面预测深度差，超出连续区间才判自遮挡；连续面比较实际折角并求交点。各交点只向笔触半径内的子样本投影，逐样本检查遮挡并取覆盖率并集。静帧只混合缓存，移动选中实例不重画静止的遮挡层。

这是**可见面的屏幕描边**，不把网格还原成 CAD 拓扑，也不显示隐藏线。与预览共用底图 alpha 0.5 裁切和相机裁剪范围，不模拟光穿透玻璃或折射后的轮廓。小于采样间距的极细线、重合面和近乎平行的微台阶仍可能合并或断续。通常每像素独立采 2×2 个深度样本；超过 4096×2304 的总像素数或超出设备纹理边长限制时回到原生采样。2×2 时额外纹理按每输出像素 52 字节估算（1080p 约 103 MiB，4K 约 411 MiB，不含驱动对齐）；切换到非几何选项时释放。

### 本机测量

Windows x64、Vulkan、RTX 4070，发布构建，单个立方体网格的 10 万个实例（120 万三角形）。每项预热 4 帧，取 5 批、每批 8 帧提交并排空 GPU 队列的每帧平均值，再取中位数。下表为**选择层耗时**，含编码、提交和拖动时的实例更新，不含首次建管线、切换选择、场景主渲染、光追、界面和显示同步。

| 视口 | 单选静止 | 拖动单个实例 | 单选转镜头 | 全选转镜头 |
| --- | ---: | ---: | ---: | ---: |
| 1920×1080 | 0.077 ms | 0.351 ms | 0.775 ms | 3.003 ms |
| 3840×2160 | 0.073 ms | 1.107 ms | 2.138 ms | 8.555 ms |

单选测试只选中密集阵列里的一个小立方体。实际费用随覆盖面积、批次数和边密度变化，不代表整机帧率。没有与 ModelPort 做同机对照。

硬件回读以黑底线性红通道积分测得：将两层强度都设为 1，375×251 和 512×300 两档的轮廓约 2.10 px，折棱约 1.25 px。独立窗口检查透明裁孔、共面拼接、约一像素细杆、曲面、前景显露、共享实例、拖动取消和无界面隔离；光追收敛到 128 样本后切换选择，样本数与无界面图像保持不变。

复测（仓库根目录，Python 需 Pillow；截图目录需为新目录）：

```powershell
cargo test --release --locked --lib preview::outline::tests -- --include-ignored --nocapture
cargo test --release --locked --bin rayweft-view outline_layer_coverage -- --ignored --nocapture
cargo build --release --locked --bin rayweft-view
$env:PYTHONPATH = "tools"
python tests/unit/automation/selection_outline.py --captures target/selection-frames
```

## Alpha 100：工具窗与当前相机

- **实体树**：行底色表示选中，右侧「当前相机」标记表示实际驱动视口的实体。标记根据文档绑定显示，不依赖名称；在其他行选灯或网格不会改变它。点「定位相机」清除查找条件、展开祖先并滚动到相机。这个操作只改变选择，不移动镜头。
- **材质调节**：窗口宽度决定参数条宽度。点击顶部材质名展开可搜索的列表，选中后返回编辑。窄窗下名称会省略，悬停可看全名。表面、透射与涂层、UV 映射各页都提示共享范围，修改会同步到共用这一材质的面。
- **参数条**：左侧是名称，白线表示当前值，右侧数值可点击输入并按回车确认。拖动色带调节；色温以 10 K 为步长，未操作时不改变已有精度。窗口缩小时可滚动查看其余参数。

从仓库根目录运行以下检查。第一条包含 GPU 读回，在 `target/panel-check` 生成三档缩放的材质和树窗口原帧。最后的 Python 脚本使用独立的发布构建、硬件光追和 Pillow，检查九个原生窗口的打开、交帧、关闭及改名后选择灯具。

```powershell
cargo test --release --locked --bin rayweft-view -- --include-ignored panel::tests:: --skip transform_panel
cargo build --release --locked --bin rayweft-view
$env:PYTHONPATH = "tools"
python tests/unit/automation/panel_windows.py
```

## Alpha 99：IES 灯泡与光域网

- 没在编辑的 IES 灯在世界灯位显示小灯泡，关闭「实体属性」也可见。点击灯泡选灯并打开属性，关灯时图标变灰。当前编辑的灯显示定位环，勾选「显示光域网」后显示实测配光形状。
- 相同配光的峰值半径统一画作 0.5 米，其他方向按光强比例缩放。线框跟随灯具和父级的世界姿态、相机距离及视场角；不表示实际照明距离，也不修改发光参数。灯泡与操作手柄保持屏幕可读尺寸。
- 灯泡属于编辑器叠加层，可隔着模型定位。图标相互重叠时较近的在上，操作手柄优先。线框不拦截点击。材质吸管、无界面截图和出图不使用标记。

```text
transform_pick {"document":1,"pixel":[550,360],"markers":true,"select":true}
```

`markers` 默认关闭，仍返回最近几何面。开启后优先查当前主窗已绘制的图标，命中时 `hit` 仅含 `marker:true`、`entity` 和 `editable`，不构造材质行或几何距离。未命中则照常查询几何。`select` 仍决定是否改变选择。

### 为其他组件接入标记

插件用 `Gizmos::register_markers` 按名称注册贡献，卸载时自动撤销。回调按自己的组件与 `Node` 查询，向 `Markers` 追加 `Icon`（世界锚点、逻辑点轮廓与点击半径）或 `Wireframe`（局部折线和世界变换）。`MarkerView::editing` 表示当前正在编辑的实体，`details` 按贡献名称读取显示偏好。例如发射器可以贡献一个菱形图标和一个三维范围，不需要修改摄像机、视口绘制、选择或材质逻辑。`tests/unit/gizmos.rs` 有非灯光贡献和卸载示例。

从仓库根目录设置 `PYTHONPATH=tools`，用 `python tests/unit/automation/scene_markers.py` 检查真实窗口。夹具自建白板和窄束灯，测量 2 米及 8 米处的配光、灯泡尺寸和点选，检查父级位移、取材质、删除撤销与无界面帧。

## Alpha 98：深层装配多选

在模型树里同时选中灯组、灯罩和多盏灯，依旧只对最上层的选中节点施加变换。现在「以选集中心为枢轴」、「跟随选集中心」、世界增量和拖动共用一次操作内的祖先查询结果，不再给每个选项重走整条父链。读取不会遍历未选分支，也不会把结果缓存到下一次编辑。操作方法和 MCP 参数不变。

### 层级成本对照

`cargo test --release --locked --lib nested_selection_cost -- --ignored --test-threads=1 --nocapture`，在同一台机器运行相同测试，4096 个选项。预热一次，再取七次中位数（毫秒）。查询含实体字符串解析，按下从已解析的实体创建带中心的变换快照，二者是独立测量，不相加。

| 选集结构 | 97 查询 | 98 查询 | 97 按下 | 98 按下 |
| --- | ---: | ---: | ---: | ---: |
| 独立根 | 0.394 | 0.351 | 1.071 | 0.826 |
| 兄弟节点共用 512 层未选祖先 | 98.806 | 0.473 | 95.143 | 1.086 |
| 4096 层单链全选 | 390.457 | 0.873 | 384.090 | 1.167 |

这是合成层级的 CPU 测量，不含首次建立子树索引、命令传输、绘制与光追。单次查询按选项和所经的不同祖先分配临时存储；开始拖动还需保存实际移动的后代。层级存在循环或中途缺失父级时整批拒绝。

### 深层光追复测

`$env:PYTHONPATH="tools"; python tests/unit/automation/selection_center.py --depth 64`。外部 64 层未选组合由灯组和蓝灯共享；灯组内另有 64 层选中组合，末端是红灯和灯罩。脚本分页读取节点，对照正反顺序的中心、后代局部位置、转动前后光斑和撤销重做。省略 `--depth` 保留普通层级对照。

灯具平移、转向、父级带动及撤销都会改变墙面照明，但墙面的深度和法线可能完全没变。只靠几何重投影会把旧光斑带到新画面。现在，同批实际写入一盏或多盏灯的位姿并提交成功后，统一重置下一帧的时域历史，不额外重建场景。重复提交相同矩阵、单独移动普通网格都不会触发这次重置。连续移灯会减少可复用的历史样本；这里优先保证新光位正确，不代表运动期间噪声更少。

`--diagnose rapid` 保留连续回退、平移的操作顺序，`--diagnose settled` 先等旧画面累积到 128 帧再平移。两者在 4、12、24、48、96、128 帧档观察旧灯位；查询与截图是不同请求，日志记下截图前后的实际帧数。24 帧档起每档均要求旧灯位各通道均值低于新灯位较弱主通道的 10%。可用 `--captures 新目录` 导出原帧。

本次深层连续操作中，修复前有一帧旧灯位蓝通道均值为 25.23，超过当时上限 24.70。另一次分档记录中，旧蓝光斑从第 10–12 帧的 59.89 逐渐降到第 128 帧的 1.69；修复后第 8–10 帧为 0.79，第 28–30 帧为 0.80，第 128 帧为 0.80。这里记录的是无界面截图中固定区域的 8 位颜色均值，不是照度值，也不是两次严格对齐到同一帧的测量。

硬件测试 `photometric_receiver_motion` 同时检查组合移动、撤销和配光转向后的第一帧历史标志，不依靠窗口截图恰好发生在某一帧。另查同灯重复提交及单独移动灯罩，确认历史保留。

## Alpha 97：跟随选集中心

想先把几盏灯一起挪到桌面上方，再绕它们的新中心旋转？在「实体属性 → 世界多选」逐个加入对象，勾选「跟随选集中心」。用手柄或数值条平移后松开，再旋转或缩放，无需再点一次取中心。

- 中心是**选中根节点世界原点**的各轴范围中点。组和组内灯都选中时，只算组。计算方式见下节。
- 增减选项、提交编辑、撤销和重做后重新居中。每次按下只取一次中心，预览始终相对起点；取消后恢复原位。旋转不对称的选集时，松手后各轴范围可能变化，下一次手势使用新的中点。
- 跟随时枢轴坐标只读。取消勾选保留最后显示的坐标，可以手填；点「以当前项为枢轴」或「以选集中心为枢轴」改为固定点。清空后回到单选行为。切换策略不写变换历史。
- 这里跟随的是编辑结果，不对动画逐帧重新求中心。手动变换会先退出动画预览，在恢复的编辑姿态上取值。只读命令 `transform_selection_center` 查询的则是当前世界姿态，包含预览。

窗口 MCP 在 `transform_world` 和 `transform_drag_begin` 的**顶层**按次传 `pivot_mode="selection_center"`。无需先查中心，也不改变属性窗的勾选状态。它与显式坐标（分别为 `edit.pivot`、`pivot`）互斥。省略策略或传 `"fixed"` 保留旧规则：没有坐标时世界增量绕世界原点，拖动绕首项的世界原点。

```python
batch = dict(document=doc, entities=[group, blue], pivot_mode="selection_center")
v.call("transform_world", **batch, edit=dict(translation=[-0.4, 0, 0]))
drag = v.call("transform_drag_begin", **batch, constraint="rotate_z")
print(drag["pivot"])  # 已包含上一步的位移；整个会话不变
v.call("transform_drag_preview", document=doc, session=drag["session"], offset=[0, 0, -90])
v.call("transform_drag_commit", document=doc, session=drag["session"])
```

硬件回归沿用下节的双灯脚本。灯组和独立蓝灯的中心 X 从 0.25 m 平移到 −0.15 m 后，绕新中心转 −90°，检查节点、光斑和旧灯位，并验证取消、撤销重做、冲突参数和动画退出。旧灯位的像素仅用于排查残影，不是照度测量。

多选计时：`cargo test --release --locked --lib selection_center_motion_cost -- --ignored --test-threads=1 --nocapture`。十万节点中选 100 或 10,000 个独立根，交替测固定和跟随。分别报告创建手势、连续预览及结束后从实体句柄回读中心的耗时。只计 CPU 变换，不含光追、绘制及窗口事件。

## Alpha 96：以选集中心为枢轴

在实体树或视口选中对象，展开「实体属性 → 世界多选」，用「加入 / 移出当前项」逐个加入。点「以选集中心为枢轴」，主视口的手柄立即移到该点。此后拖视口彩环、拖数值条「Z °」或填写角度再点「应用世界增量」，都绕同一个世界坐标转动。点「清空选择」回到当前项。

- 这是点击时取到的固定坐标。增删选项、平移或动画播放后要重新居中，再点一次即可。改枢轴本身不移动对象，不增加撤销记录。
- 先去重并排除已有选中祖先的节点。剩余各节点用当前世界原点，分别在 X、Y、Z 上取最小值和最大值的中点。它与实体的顶点范围、质量和数量权重无关。组合原点如果偏离模型，手柄也会偏离几何中心，可改用「以当前项为枢轴」或手填。
- 例如灯组原点 X = −0.5 m，组内灯 X = −0.75 m，独立灯 X = 1 m。三者一起选时中心 X = 0.25 m。只选两盏灯而不选组时，中心 X = 0.125 m。

窗口 MCP `transform_selection_center` 只读当前文档，返回 `document` 和 `pivot`（世界坐标，米）。空选集、过期文档或无效句柄会报错。不会改变主选择或拖动会话。以下为 Python 示例，`v` 为已连接的窗口客户端，实体句柄从 `transform_list` 取得：

```python
selection = dict(document=doc, entities=[group, lamp, other])
pivot = v.call("transform_selection_center", **selection)["pivot"]
v.call("transform_world", **selection, edit=dict(pivot=pivot, rotate_deg=[0, 0, 90]))
```

交互拖动时将同一个 `pivot` 传给 `transform_drag_begin`，然后按原协议预览并提交或取消。不传 `pivot_mode` 和 `pivot` 时仍按原规则：`transform_world` 使用世界原点，`transform_drag_begin` 使用首项世界原点。

硬件回归：仓库根目录执行 `$env:PYTHONPATH="tools"; python tests/unit/automation/selection_center.py`，依赖 Pillow 与发布构建。脚本自建白板、灯罩和红蓝两盏 IES，固定镜头，分别对 0°、90°、180°、撤销、重做、世界增量及回退的光追帧取样。验证新位置出现相应颜色、正交对照位置变暗，并核对每次位姿更新只同步两个灯和灯罩，无场景重建。加 `--captures 新目录` 可保存无界面帧。

## Alpha 95：实时调灯

选中灯具后，在「实体属性」拖动数值或键入有效数值即可更新灯光。开关、投射阴影、颜色、色温预设和灯具支持的半径、范围、角直径同样直接生效。光追就绪后可在主视口看实际照明。出图期间不能改灯，提交失败时面板提示原因，保留上次成功的值。

- 一次连续拖动合为一步撤销，松手后再拖是新的一步。调档、点击预设和 `light_edit` 命令各自独立。
- 「显示光域网」只控制当前 IES 配光线框，不重置光照或写入历史。
- 灯光与位姿共用撤销历史；调灯不会应用或清空尚未提交的局部变换。

## Alpha 94：同一像素的实体和材质

`transform_pick` 查询当前文档最近的几何面，不必打开材质窗。`hit.material_row` 对应 `material_list.items[].index`，从 0 开始，不是模型文件里的材质编号。两个实例可以有不同的 `entity`，但共用同一行。

```text
transform_pick   {"document":1,"pixel":[831,273]}
material_panel   {"open":true,"picking":true}
material_pointer {"x":831,"y":273,"sample":true}
```

用当前文档号和主视口截图上的物理像素替换示例值。相机、视口和场景不变时，`material_pointer.target` 与上面的 `hit.material_row` 一致。

- 画面内未命中：`hit` 为 `null`。超出画面：返回错误，右边界和下边界不属于视口。
- 命中几何但没有对应行（例如禁用材质服务）：保留实体信息，`material_row` 为 `null`。不会越过它去修改后面的材质。
- 吸管、涂刷和图片拖放都按几何最近交点取材，不按合成后的颜色选面。透明贴图的空洞也可能选到前景。

实现：主窗把物理像素交给 Cordis 注入的 `Picking.pixel`，由镜头旋转和垂直视场构造射线。材质层只把这次命中的文档槽号映射到清单行，避免将像素反投影到近裁面再减去相机世界坐标。

实窗复现：从仓库根目录运行 `python tests/unit/automation/surface_pick.py`，让 `PYTHONPATH` 包含 `tools`，依赖 Pillow、NumPy 和 OpenEXR。用双材质三实例、60° 垂直视场、相机距面 2 米，同步横移模型与相机。在 1100 × 720 视口中，旧版每组 6 个表面点，在 1024 米和 2048 米处分别漏取 4 个和 6 个；修复后两组都能取到对应行。脚本还检查空白、遮挡、撤销重做、共用槽涂刷及禁用材质时的几何选择。

## Alpha 93：无检查器时回放材质历史

`viewer_panels {}` 只列出已挂载的窗口。运行前设置环境变量即可选择组件；恢复默认请移除变量。

| 启动配置 | 材质操作 | 检查器 |
| --- | --- | --- |
| 默认 | `material_list`、`material_emission`、`material_history` | `material` 窗口、`material_panel`、`material_pointer` 和本地吸管、涂刷操作 |
| `RAYWEFT_NO_MATERIAL_PANEL=1` | 三个编辑命令和图片拖放保留 | 不注册窗口、取材或涂刷；`viewer_snapshot.panel` 为 `null` |
| `RAYWEFT_NO_MATERIALS=1` | 全部 `material_*` 命令及图片拖放停用 | 不注册检查器，其他工具窗仍可使用 |

`material_panel {"open":true,"picking":true}` 可从关窗状态直接进入吸管。辅助窗口首次显示不抢视口焦点。关闭材质窗会退出吸管，保留材质和历史，仍可通过清单重新打开。

禁用检查器后，请求 `viewer_panels {"key":"material","open":true}` 会返回“面板未注册”。单独禁用图片拖放用 `RAYWEFT_NO_ALBEDO_DROP=1`。

示例：在窗口 MCP 中改发光并撤销、重做，无需打开检查器。等待 `viewer_snapshot.rt` 为 `true`，从 `material_list` 读取当前 `document` 和目标材质 `index`，替换示例中的 1 与 0。

```text
material_list     {}
material_emission {"document":1,"index":0,"color":[0,1,0],"intensity":6}
material_list     {}
material_history  {"document":1,"redo":false}
material_history  {"document":1,"redo":true}
```

`material_emission` 返回 `queued:true` 只表示已入队。等 `material_list` 读回目标色和强度后再撤销。`material_history` 成功返回时文档已更新，画面在后续帧重绘。旧文档编号或没有更多记录时返回错误。该历史与实体变换、灯光历史分开。

## Alpha 92：相对调光

在「实体属性」里选中一盏灯，点「+1 档」加倍，点「−1 档」减半。可以接着刚改好的颜色或色温直接调档。「还原初始」恢复导入时的整组灯光参数。

窗口 MCP 的 `light_edit` 仍接受 `set` 和 `reset`。新增的 `exposure` 用执行时的灯具强度乘以 `2^stops`。`stops` 可以是小数，例如 `0.5` 乘以 √2。这里调的是光源，不是镜头曝光；屏幕像素经过色调映射，不会按同一倍率变化。

```text
light_edit {"document":1,"entity":"41","edit":{"action":"exposure","stops":1}}
light_edit {"document":1,"entity":"41","edit":{"action":"exposure","stops":-0.5}}
transform_history {"document":1,"redo":false}
```

- 不改变开关、光色、原始配光表和位姿；关灯时可以调整下次开灯的强度。零强度乘任何有限倍率仍为零，请用 `set` 设为正值后再调档。
- 没有数值变化时 `updated` 为 0，不增加历史。数值溢出或非零强度下溢到零时拒绝操作。成功修改一盏灯通常返回 `updated:1`、`rebuilt:false`，无需重建场景。
- 调档、位移和撤销按实际提交顺序排列。先加一档，再移动灯，最后减一档；前两次撤销依次恢复加亮状态和原位置。拖动中请先提交或取消，出图时请等待结束。
- 提交失败会恢复原值；若返回 `warning` 并提示材质恢复失败，灯光已生效，检查材质或撤销，不要直接重发相对调档。

面板与命令共用灯光快照和实体操作。命令只在文档线程读取或提交，面板直接提交，不再向所在的窗口线程排队等待。历史只存修改前后的灯具数据；卸载命令后仍能回放，重新挂载不会重复注册。

## Alpha 86：灯光、输入与文档保存

### 灯具属性与配光

示例中的 `document` 用 `viewer_snapshot` 返回的文档号，`entity` 用实体树或 `ies_add` 返回的字符串句柄。

```text
light_get  {"document":1,"entity":"41"}
light_edit {"document":1,"entity":"41","edit":{"action":"set","intensity":3,"kelvin":3200}}
light_edit {"document":1,"entity":"41","edit":{"action":"set","enabled":false}}
light_edit {"document":1,"entity":"41","edit":{"action":"reset"}}
```

`light_get` 返回 `kind`、`unit`、当前 `values`、初始 `initial`、有效线性光色 `emission_color`、配光曲线数 `profile_curves` 和配光峰值 `peak_cd`。独立 IES 强度为原光强的倍率，方向光用 lx，点光和聚光用 cd，矩形光用 cd/m²。以返回的单位为准。

`set` 只改给出的字段。`kelvin`（1000–15000 K）和 `color`（线性 RGB）不能同时设置。`enabled:false` 让灯停止发光但保留原强度。`cast_shadow` 控制投影；`radius`、`range`、`angular_diameter`（度）仅用于支持该参数的灯种。`reset` 恢复初始值。调灯和变换共用 `transform_history`，与材质撤销栈分开。

选中有配光数据的灯具时，视口按实际角表和聚光遮罩绘制峰值归一的光强分布。线框跟随灯的刚性坐标架，不受节点非均匀缩放扭曲，不参与手柄拾取，也不表示光照半径。

### 操作查询与导航

- `viewer_shortcuts {}` 返回数组，行内有 `name`、`title`、`scope`、`trigger`、`editable`、`keys` 和 `default`。`viewer_panels {"key":"shortcuts","open":true}` 打开配置窗。改键保存为用户差异；设置 `RAYWEFT_CONFIG_DIR` 可指定 `shortcuts.json` 所在目录，Windows 默认使用 `%APPDATA%/Rayweft`。
- 临时加载插件时，个人设置优先于默认键。同一作用域内冲突的键会显示提示，其他键继续生效；释放占用或卸载插件后会重新计算。手动改键不能制造新冲突。
- `camera_navigation {}` 查询 `mode`、基础 `speed`（m/s）和 `eye`。例如 `camera_navigation {"mode":"fly","speed":3.5}`。模式为 `orbit`、`fly`、`walk`；速度为 0.01–1000，切换模式不移动眼位。行走保持世界高度，不做地形或碰撞求解。
- 插件通过 `rayweft_view::binding::Binding` 声明作用域、触发方式、默认键和回调，用 `mount` 注册到现有 `cordis_commands::Commands`。已有 JSON 命令可通过 `register_local` 附带本地绑定。键鼠分发、提示和配置查询读取本地路由。仅本地输入的端点不在 MCP 中公开。示例：[独立输入插件的测试用例](../tests/unit/input/probe.rs)。

### 取材、涂刷与历史

```text
material_panel   {"open":true,"picking":true}
material_pointer {"x":306,"y":359,"sample":true}
material_pointer {"x":739,"y":301,"sample":false,"paint":true}
material_history {"document":1,"redo":false}
material_history {"document":1,"redo":true}
material_panel   {"open":false,"picking":false}
```

坐标以视口左上角为原点，单位为物理像素，请按当前截图选点。`sample` 与 `paint` 不能同时为真。返回 `selected` 是源材质行，`target` 是命中行或 `null`。取材或涂刷后继续处于工具状态。涂刷要求启用材质覆盖，复制源配方至整个目标槽，保持源选择；仅共用贴图的其他槽不变。`material_history` 返回时操作已提交，可立即查询 `material_list`。

### 保存和验证

主窗口「保存模型…」直接使用 `Document::export_snapshot`。导入时保留共享的 CPU 材质和纹理，保存时合并追加模型、原生材质、USD 配方和已提交的编辑。无需为保存建立光追场景。这是模型归档，不是包含编辑历史、灯具参数和动画时间轴的工程文件。

- `python tools/check_interaction.py --screens target/interaction86`：窗口命令、双槽三实例涂刷与撤销重做、取材和配光截图。
- `python tools/check_model_append.py`：跨追加保留灯具句柄和参数，依次撤销移动、调灯和插灯，再重做。
- `python tools/check_native_panels.py <模型路径>`：打开九个原生工具窗，检查帧数、空闲和重开。上述脚本均可通过 `--exe` 指定发行程序，不注入系统键鼠。
- `cargo test --release --locked --lib save_without_renderer_preserves_mixed_materials`：无光追设备、无材质桥的混合模型两次 USDC 往返。

## Alpha 85：中文实体树、旋转与缩放、修改器

### 实体树

在「查找」中输入名称片段或完整实体编号，点「清除」返回层级。使用「名称」输入中文，点「改名」提交。新组默认名为「新建组合」。同名节点依靠实体编号区分。选择「移动」后再选目标父节点，点击「挂到所选节点」，也可「移到根层」。重挂保持世界位姿。界面删除整枝需确认，MCP 的 `delete` 直接执行，调用前先用 `entity_tree` 核实范围。活动相机不能作为父级或随所在分支一起删除。

命令中的文档和实体编号请替换为实际返回值。`document` 为数字，`entity`、`parent` 是十进制字符串。

| 命令 | 参数示例 | 结果 |
| --- | --- | --- |
| `entity_edit` | `{"document":1,"edit":{"action":"create","name":"一楼"}}` | 新建根组，返回 `entity`；加 `parent` 可创建子组 |
| `entity_edit` | `{"document":1,"edit":{"action":"rename","entity":"41","name":"书房 · 吊灯"}}` | 修改当前节点的名称 |
| `entity_tree` | `{"document":1,"search":"书房","offset":0}` | 递归查找，传 `parent` 可限定范围；省略 `search` 则列直接子级 |
| `entity_edit` | `{"document":1,"edit":{"action":"reparent","entity":"42","parent":"41"}}` | 移动到另一父级；这里 `parent:null` 表示根层 |
| `entity_edit` | `{"document":1,"edit":{"action":"delete","entity":"41"}}` | 同时移除后代。用 `transform_history` 撤销，恢复原句柄、几何、配光和挂载参数 |

### 视口与手势

在「实体属性」选择模式。红、绿、蓝对应世界 X、Y、Z。抓住彩环绕轴旋转，沿方头柄拖动可单轴缩放，拖白色中心等比缩放。单选以节点世界位置为枢轴，多选可取选集中心、当前项或手填坐标。父子同时选中时只对最上层选中项施加一次增量。

`transform_drag_begin` 可传世界坐标 `pivot`，也可传 `pivot_mode="selection_center"`。两者都省略时取首个实体的世界位置。例如 `{"document":1,"entities":["41","42"],"constraint":"rotate_z","pivot":[0,0,0]}`。把返回的 `session` 交给 `transform_drag_preview`，使用 `offset:[0,0,90]` 绕 Z 转 90°。`transform_drag_commit` 提交为一条历史，或用 `transform_drag_cancel` 取消。`offset` 始终是相对按下时的总量。

| 约束 | `offset` 的含义 |
| --- | --- |
| `x`、`y`、`z`、`xy`、`xz`、`yz`、`free` | 世界位移（米） |
| `rotate_x`、`rotate_y`、`rotate_z` | 取对应分量的角度（度） |
| `scale_x`、`scale_y`、`scale_z` | 取对应分量的正倍率，其余轴保持 1 |
| `scale` | 用第一项等比缩放，例如 `[1.5,1.5,1.5]` |

### 手动变换和插件动画

`TransformModifier` 随首次手动变换挂载，保存完整局部仿射矩阵。`modifier_list` 的 `transform.input` 和 `transform.output` 是列主序数组；没有手动层时 `transform` 为 `null`。`reset` 恢复首次输入的**局部**矩阵，保留当前父级和动画。它与撤销不同：撤销会按操作的先后顺序恢复文档状态。

1. `modifier_list {"document":1,"entity":"41"}` 返回已注册 `types`、实体挂载列表 `layers`、手动层 `transform` 和文档时钟 `playback`。省略 `entity` 可查询类型和时钟。
2. `modifier_edit {"document":1,"entity":"41","edit":{"action":"set","layer":{"kind":"oscillation","enabled":true,"values":[1,0,0,4]}}}` 挂载「往返动画」。前三项是父空间 X、Y、Z 振幅（米），第四项是周期（秒）。更新同类型保留顺序；将 `enabled` 设为 `false` 可停用。界面改完数值点「应用参数」。
3. `modifier_playback {"document":1,"control":{"action":"seek","seconds":1}}` 定位并暂停。上例 1 秒位于创作姿态右侧 1 米，3 秒位于相反方向。将 `control` 改为 `{"action":"play"}`、`{"action":"pause"}` 或 `{"action":"stop"}` 可继续、暂停或停止。暂停保留采样姿态，停止恢复创作姿态。需积累多次光追采样的截图应先暂停或定位。
4. `modifier_edit {"document":1,"entity":"41","edit":{"action":"remove","kind":"oscillation"}}` 移除插件层。`edit:{"action":"reset"}` 只重置手动变换。配置、移除、重置均可撤销。手动编辑先退出预览；动画帧不写历史。

插件入口见 `src/animation.rs`。Rust Cordis 插件取得 `rayweft/scene/modifiers` 服务，用 `register` 贡献类型、中文参数说明和求值函数。每个节点按挂载顺序从 `Node.local` 求值，再沿父子关系传播到 `Node.global`。每个文档共享一个播放时钟。卸载贡献者保留参数，下次调度恢复创作姿态。通过 `transform_list` 比较 `position`（手动局部）和 `world_position`（含预览）。仅在当前文档内生效。

验证：`tools/check_scene_edit.py` 使用同一对并排网格，比较光追和光栅的左右色条面积，同时验证中文树、父子手势和追加后恢复。`tools/check_ies_insert.py` 使用接收面灰度检查动画确实改变照明；它测的是截图亮度，不能当作照度读数。

拖入 `.ies` 到主视口：在鼠标射线命中位置上方 1 米创建灯具，未命中时用相机观察目标上方 1 米。局部 -Z 朝世界 -Y，使用文件坎德拉表，倍率 1。窗口 MCP `ies_add` 接受 `document`、绝对路径 `path`、世界位置 `position`（米，不加高度偏移）。返回新实体字符串 `entity` 和光追绑定状态 `bound`。未绑定时可以先编辑，后续挂接读取最新世界矩阵；光栅预览不计算 IES 光照。

**Alpha 83 新增灯具的历史。** 拖入和 `ies_add` 每次成功创建一条记录，和位姿、重挂、相机导航按发生顺序排列。假设新增灯后执行一次 `transform_translate`，连续两次 `transform_history {"document":1,"redo":false}` 先还原位置，再移除该灯；将 `redo` 设为 `true` 依次恢复。`document` 换成当前文档编号。撤销时实体从列表和树消失，原句柄暂时失效。重做使用保留的配光表和原句柄，无需再读取磁盘文件；渲染器对象编号由当前场景分配。面板在空选择时同样提供撤销和重做。

成功提交另一项变换或新建后释放被撤销的灯具。导入失败、取消拖动和零位移保留重做分支。光追尚在准备时可以直接撤销创建，最终只绑定活动灯具。追加模型保留这条历史，另开文档重新开始。范围限于运行时新增的独立配光灯，启动灯组和模型导入沿用原有规则。

实现参考 [Qt 的撤销栈与分支管理](https://doc.qt.io/qt-6/qundostack.html#push) 和 [Bevy 的实体组件移动](https://docs.rs/bevy_ecs/0.20.1/bevy_ecs/world/struct.EntityWorldMut.html#method.take)。撤销时从原实体取出 `Node` 并停用常规查询，保留重做所需组件，绑定成功后才移动历史游标。`tools/check_ies_insert.py` 用窗口亮度和句柄验收，`tools/check_model_append.py` 覆盖追加模型后的历史与材质，两者均可用 `--exe` 指定发行程序。

`transform_pose` 示例：`{"document":1,"entity":"4294967286","edit":{"position":[1,2,3],"rotate_deg":[0,0,90],"scale_by":[2,3,4]}}`。edit 中各字段均可省略。以节点原点为枢轴，局部线性部分变为 `Rz Ry Rx A S`，旋转沿父坐标轴，正倍率沿本地轴；保留已有剪切。`transform_list` 的 `local_matrix` 是列主序。灯具配光只取刚性坐标架，保留 Z 轴和 X 在垂直平面的投影，缩放不会拉伸角度表；暂拒绝镜像配光。

启动方式：`rayweft-view --light-rig <灯组.json> <配光目录> --mcp <模型>`。无额外灯组时可省略灯组参数。使用窗口版 MCP；无窗口出图服务是另一套命令。

等待 `viewer_snapshot` 返回 `rt:true`，使用 Cordis 注册的以下命令：

1. `transform_list` 参数 `{}`，每页最多 128 个已绑定的组合、网格或灯具。若 `next` 非空，用 `{"offset":128}` 等返回偏移继续。
2. `transform_translate` 示例 `{"document":1,"entity":"4294967286","position":[1,2,3]}`。替换成当前文档和实体句柄。位置是父空间绝对坐标，单位米；保留原有线性变换。
3. `transform_history` 参数 `{"document":1,"redo":false}` 撤销，改为 `true` 重做。返回 `updated` 为变更的渲染对象数，`rebuilt` 表示 ThreeRT 报告结构重建。

句柄是带代次的十进制字符串，仅在当前文档有效。文档激活即可编辑，不需要等待光追；切换文档和出图期间禁止并发写。编辑仅在本次会话生效。平移方向光只改节点位置，物理上不会改变其平行光照。

`viewer_render_mode` 示例：`{"document":1,"rt":false}`。与 R 键共用显示模式切换，关闭显示不取消后台设备准备。`viewer_snapshot.rt` 表示当前是否显示光追。原生实例在管线就绪前按实体记录变更，就绪后补交最新世界矩阵。光栅只重写对应实例槽位，连续区间合并。

Alpha 79 起，刚性 glTF 和 GLB 的每个网格节点都有独立的光追实例。实体绑定由网格库和局部网格索引确定，同名节点可共享几何、材质与纹理。光追准备期间的编辑会在设备就绪后同步，移动单个实例无需重建整场。

含蒙皮的模型仍由 ThreeRT 整模加载。修改其几何后可以继续光栅编辑，`viewer_snapshot.raster_only=true` 表示旧光追结果已隔离。恢复所有网格的初始世界矩阵后解除隔离。

## 原生层级与组合

列表中的 `kind` 为 `mesh`、`light`、`camera` 或 `group`。`parent` 是直接父节点的十进制字符串句柄，根节点为 null。组合可以跨页，按句柄关联。空组合也可编辑。自身带网格的父节点仍标为网格。

对组合执行已有位置或位姿命令即可移动整棵子树，子节点的局部矩阵保持原样，一次撤销恢复整组。

## 保持世界位姿重挂

先选组合，点击「设为待用父级」，再选外部 IES 灯具或其他节点（可跨页），点击「挂到 …」。选择「移至根级」解除挂接。请先应用数值草稿。也可以在实体树用「移动」选择新的父级。

窗口 MCP `transform_reparent` 示例：`{"document":1,"entity":"41","parent":"42"}`。使用列表实际句柄；`parent` 填字符串 `root` 表示解除挂接。局部矩阵改为新父世界矩阵的逆乘原世界矩阵，子树世界位姿保持不变，所以返回 `updated:0`。父级变化与位姿修改共用历史。拒绝循环、不可逆或精度不足的变换。只在本次会话有效。

硬件验收：`cargo test --release --locked --lib photometric_receiver_motion -- --ignored --nocapture`。测试在恒等父级下显式装配灯罩、红色发光面和非对称 IES。固定墙面左右测区绿色均值：初始 222.81/17.92，向右 1 米 34.84/222.77，撤销 222.75/18.27。移动和撤销各更新 3 个对象，无结构重建；独立旋转配光更新 1 个对象。读数用于验证墙面光斑位置，不是照度计读数。

## 世界多选

展开「世界多选」，在实体树或视口点选后用「加入 / 移出当前项」收集节点，按钮高亮表示已加入。首次加入时枢轴取该节点的世界位置。可改用选集中心、当前节点世界原点或输入世界坐标。点击「应用世界增量」整批提交。下方单项变换仍只修改当前行。

窗口 MCP `transform_world` 示例：`{"document":1,"entities":["41","42"],"edit":{"translation":[0,1,0],"pivot":[2,0,0],"rotate_deg":[0,0,90],"scale_by":[2,1,1]}}`。替换为当前文档与实际句柄。以枢轴为中心沿世界轴正倍率缩放，按世界 XYZ 依次旋转（度），最后平移（米）。字段可省略。

同一节点只处理一次，选中祖先时后代随祖先传播。不同父空间下分别求局部矩阵，统一提交并一次撤销。若需精确定位，使用数值输入；本版仍为会话内操作。

## Alpha 91：属性面板实时拖动

在「实体属性 → 变换修改器」切换模式后，拖动行和视口使用同一组已挂载手柄。视口的旋转环接近侧视、难以抓取时，可以直接在属性面板拖对应轴。

| 模式 | 轴按钮示例 | 从按下位置水平拖动 |
| --- | --- | --- |
| 移动 | ↔ X | 向右每个界面逻辑点移动 1 cm，向左反向 |
| 旋转 | Z ° | 向右每点绕世界 Z 轴正转 1°，向左反向 |
| 缩放 | X ×、等比 × | 向右 100 点变为 2 倍，向左 100 点变为 0.5 倍；单轴缩放不改变另外两轴 |

有多选时操作整批，按下时固定世界枢轴和选集；否则围绕当前项的世界原点。比如先把两个模型加入多选，设置共同枢轴，拖「Z °」向右 90 点，两者一起绕该点转 90°。每次预览都从按下时的姿态算总量，不叠乘上一帧。松开提交一条历史，默认按 Esc、关闭面板或失焦可取消。要输入精确角度或倍率，仍可使用「世界多选」内的数值框和「应用世界增量」。

平面和自由移动保留在视口。同轴的不同插件手柄用约束名区分。已开始的拖动保留按下时的约束；插件卸载后不能再开始该插件的新手势。面板输入与 `transform_drag_preview` 共用约束和历史，MCP 仍直接传米、角度或正倍率，不传鼠标点数。

## Alpha 68：层级传播计时

Windows x64 Release，同机先测 Alpha 67 传播实现，再测按父队列下标读取连续矩阵的版本。两棵独立 16 叉树，一棵移动，一棵静止。预热 1 轮，计 6 轮，每轮 20 次不同位移。表中为微秒，建立包括祖先筛选和子树索引；预览只计 ECS（同步回调只取变动数量）。

|总节点 / 移动|建立中位数 旧→新|逐帧中位数 旧→新|逐帧 P95 旧→新|
|---|---:|---:|---:|
|1000 / 100|91→72|13→4|28→7|
|100000 / 100|7937→8144|9→4|36→14|
|100000 / 10000|11334→9391|3724→781|5618→1784|
|100000 / 100000|21685→21820|31941→8848|37349→10840|

另测优化前硬件夹具（128²，灯罩、发光面、IES，预热 12 帧后 120 帧）：拖动到光追提交返回中位数/P95 为 243/430 µs，随后单次渲染含同步读回 670/1005 µs。提交是 CPU 时间，GPU 执行可能延迟到读回。优化后硬件联动回归每次更新 3 对象，无结构重建。以上是单机分项实验，不是十万光追实例的窗口帧率；建立索引仍扫描全场。

```powershell
cargo test --release --locked --lib motion_cost -- --ignored --nocapture
$env:RAYWEFT_MOTION_COST="1"
cargo test --release --locked --lib photometric_receiver_motion -- --ignored --nocapture
```

## Alpha 69：跨操作复用文档层级索引

沿用上一节的 16 叉树和 Release 基准。首次列是独立新 World 的第一次操作；重复列是随后六轮建立拖动会话的中位数，均为微秒。

|总节点 / 移动|Alpha 68 重复|Alpha 69 首次|Alpha 69 重复|
|---|---:|---:|---:|
|1000 / 100|72|223|10|
|100000 / 100|8144|6172|9|
|100000 / 10000|9391|9450|1759|
|100000 / 100000|21820|19584|12238|

文档 World 首次使用时构建父到子邻接表，额外常驻内存随父边数增长。插入、替换、移除 Node 或通过服务重挂（含历史回放）会让下次查询重建；局部位姿更新保持索引有效。运行时请通过 Transforms::reparent 改父级，避免原地直接修改 Node.parent；结构变化应放在两次拖动之间。

每次仍遍历选中子树建立传播队列。十万节点全动时，本轮逐帧传播中位数 9.731 ms、P95 14.154 ms，高于上轮 8.848/10.840 ms；本次收益是重复开始拖动的延迟，不表示持续帧率提升。

## Alpha 70：固定机位保留绕光轴滚转

原来的 `--eye` + `--target` 仍表示无滚转机位。需要完整方向时改用 `--eye 0 0 2 --orientation 0 0 1 0 --orbit-distance 2 --vertical-fov 53.13`。四元数顺序为 x y z w，表示从相机局部到世界，局部 −Z 向前、+Y 向上。示例绕 Z 旋转 180°。轨道距离以米计，决定轨道中心及裁剪范围，并非焦距。

无窗口请求对应字段为 `"eye":[0,0,2],"orientation":[0,0,1,0],"orbit_distance":2`，省略 target。输出记录同时列出目标点和方向供分析，回放时只选择一种参数组合。窗口相机实体见下节，完整机位读写见 Alpha 90。

硬件回归 photometric_receiver_motion：固定眼点、灯具及墙面，仅翻转镜头 180°，128² 图左右测区绿通道均值从 222.81 / 17.92 变为 17.14 / 222.67。另测极点方向、平移、缩放、复制参数解析和旧镜头行为。

## Alpha 71：活动相机实体

文档激活后，在实体变换面板或窗口 MCP 的 `transform_list` 查找 `kind: "camera"`。可用已有的位姿、世界多选、轴向拖动及重挂命令。相机作为叶节点，可跟随已绑定组合，不能用作其他节点的父级。相机局部 −Z 朝前，+Y 朝上；只取右手刚性基用于镜头，正倍率不改变焦距。

导航变换回写当前父空间，相邻导航更新合并为一条位姿历史，其他编辑或历史回放会结束合并。Alpha 90 起，导航和取回机位的撤销同时恢复焦距和轨道距离。视口下一次绘制时提交镜头；命令返回的 updated 包含发生世界矩阵变化的活动相机，不是 GPU 完成信号。编辑仍限当前会话，暂不提供多相机切换。

硬件夹具：相机实体绕 Z 旋转 180° 后左右测区绿通道为 17.11 / 222.67；挂到组合后跟随右移 0.4 m，连续五次平移一次撤销，撤销组合移动和重挂后恢复眼点。真实窗口 MCP 位置、旋转、分轴缩放及撤销→重做→撤销返回 updated=1，rebuilt=false。

## Alpha 90：完整机位的取回、撤销和无头复用

打开「摄像出图」，可以拖动焦距、更换预设焦段，或点已记住的机位。一次连续焦距拖动合并为一步；点击焦段、取回机位分别记一步。用变换检查器的撤销/重做，或 `transform_history`，同时恢复机位、滚转、轨道距离和垂直视角。只调焦距不动实体，也不会把动画预览时的运动写入创作姿态。连续漫游仍按原来的相邻导航合并规则处理。

### 窗口 MCP：`camera_view`

`document` 是 `viewer_snapshot` 的当前文档编号，下例假设为 1。只传编号即查询，不写历史、不打断动画。编辑要求场景已就绪，且不在出图或实体拖动中。

```json
{"document":1}
```

只换成 36 mm，保留位置、方向和轨道距离。按 24 mm 片高换算；也可改传 `vertical_fov`（5–120°），两种参数不要一起给。

```json
{"document":1,"focal_mm":36}
```

设置完整机位：世界眼点（米）、相机局部到世界的单位四元数 xyzw、轨道距离（米），可同时换焦距。示例绕光轴滚转 180°。无滚转时可改用 `eye` 和 `target`，此时不传 `orientation`、`orbit_distance`。

```json
{"document":1,"eye":[0,0,3.5],"orientation":[0,0,1,0],"orbit_distance":3,"focal_mm":21}
```

每次返回 `view`、`focal_mm` 和文档编号；写入另返回 `updated` 和 `rebuilt`，表示文档提交结果，不是画面已完成的信号。失败的机位参数不会丢弃重做记录。

### 传给无窗口 MCP

取返回对象内的 `view` 字段，直接展开到同一模型的 `render_frame` 参数中。它只有 `eye`、`orientation`、`orbit_distance`、`vertical_fov` 四个字段。不要展开整份返回值。下面的 `window` 和 `headless` 分别连接窗口和无头实例。

```python
shot = window.call("camera_view", document=1)["view"]
headless.call("render_frame", name="shot01", width=1920, height=1080, frames=32, **shot)
```

要复现水平构图请保持宽高比一致。这只传镜头，不传当前模型编辑、灯光、动画或显示处理，不是保存工程。`target` 为辅助瞄准点，不是景深对焦距离。

在仓库根用 `python tools/check_camera_view.py --exe <程序>` 可运行窗口到无头的联动验收（需要光追 GPU、Python 的 numpy、Pillow 和 OpenEXR）。脚本在同一双面板模型上抽测四处固定位置，覆盖变焦、撤销、错误输入后重做、滚转以及无头发光分量的取景。不做整图画质或耗时比较。

## Alpha 72：场景内直接拖动

在视口或实体树选中网格、组合或灯具。没有多选时操纵器位于当前项世界原点；已有世界多选时操纵器位于共同枢轴，拖动作用于整个选集。

左键抓红 X、绿 Y、蓝 Z 箭头沿轴移动；黄 XY、品红 XZ、青 YZ 色块在对应平面移动；白心在穿过原点且平行于画面的平面移动。松开提交一次；Esc、右键、失焦、离开窗口或窗口尺寸改变取消。

按下时冻结相机和约束，使用透视射线解算世界位移。近乎正对的轴或侧视的平面会隐藏。活动相机自身、原点在镜头后方的实体没有可见手柄。Alpha 85 起可直接切换旋转、缩放模式。

### Cordis 扩展与窗口 MCP

宿主挂载 GizmoPlugin，提供 `rayweft/editor/gizmos`，标准 TranslationHandles 插件贡献七个平移约束。每个 ECS World 持有独立的 Gesture 和变换历史。插件通过自己的 Context 注册世界位移规则，例如：

```rust
ctx.try_service::<rayweft_view::gizmos::Gizmos>()?.register(&ctx, "grid", |d| Ok(d.map(f32::round)))?;
```

注销后新拖动无法选择这条规则；在途手势保留开始时的规则到提交或取消。约束在每次采样时执行一次，提交复用最后一次投影。自定义名可以从 MCP 发现并调用；Alpha 73 起，插件还可声明带拾取几何的手柄。

窗口 MCP 示例（document、entity 和 session 都用实际返回值）：

1. `transform_drag_status {"document":1}` 返回 constraints 和当前 drag，本地拖动的 session 为 null。
2. `transform_drag_begin {"document":1,"entities":["4294967286"],"constraint":"xz"}` 返回 session。
3. `transform_drag_preview {"document":1,"session":"1","offset":[0.5,4,-0.5]}` 得到世界总位移 `[0.5,0,-0.5]` 米，可重复预览。`free` 直接使用三维偏移；视口白心由鼠标射线先求屏幕平行面位移。
4. `transform_drag_commit {"document":1,"session":"1"}` 或 `transform_drag_cancel {"document":1,"session":"1"}`。中断后可用 status 找到未结束的会话并取消。
5. 提交后 `transform_history {"document":1,"redo":false}` 一次撤销整次拖动。

验证：独立网格取整插件装卸测试，合成 winit 输入、透视拾取与失焦回滚测试，真实窗口 MCP 两轮约束拖动、错误会话拒绝、取消及提交后撤销。

### Alpha 73：插件贡献可见手柄

使用 `register_handle` 代替只贡献约束的 `register`。描述中的世界空间单位方向同时决定箭头投影、命中和最近点解算；平面使用两个正交单位向量。尺寸为逻辑点（箭头和平面的投影基准长度，中心为半径）。

```rust
use rayweft_view::gizmos::{Gizmos, HandleSpec, Shape3};
let axis = glam::Vec3::new(1., -1., 0.).normalize();
let spec = HandleSpec::new("diagonal", Shape3::Arrow(axis.into()), [246, 141, 28], 110.);
ctx.try_service::<Gizmos>()?.register_handle(&ctx, spec, move |raw| {
    Ok((axis * axis.dot(raw.into())).into())
})?;
```

上例是供 Rust 插件使用的示例，并非默认第八个手柄。MCP `transform_drag_status` 返回 `handles`，与 `constraints` 按名称关联。只有约束的规则仍可通过 MCP 调用。插件装卸时更新描述快照；视口在下一次绘制读取，已开始的手势继续使用原快照。支持箭头、平面和中心三种几何，尚未开放任意自绘，实体仍从列表选取。

### Alpha 74：独立实体树与场景选物

工具栏「实体树」打开独立原生窗口。按节点父子关系展开、折叠；「实体变换」保留为可编辑项的分页检查器。主窗和树窗标题共享进程编号及 Windows 11 实例色，编号用于识别同色实例。关闭树窗保留场景。

树或变换检查器打开时，左键单击场景选取最近几何，移动超过 4 个逻辑点进入相机旋转。先响应操纵器及材质拾取。选中项自动展开祖先；已绑定项同步到变换检查器。未绑定的直接加载网格可选中、查询，暂不能增量变换。拾取采用双面三角形，玻璃和透明贴图也按几何表面命中。

窗口 MCP：

- `entity_tree {"document":1,"open":true}` 申请打开并返回根节点。`open` 回传当前实际状态，下一次事件循环创建窗口；后续查询 `frames` 查看已提交的树窗帧数。
- `entity_tree {"document":1,"parent":"4294967287","offset":0}` 查询直接子节点，每次最多 128 项，`total` 为同级总数。`select` 用句柄定位节点，`open:false` 请求关闭。
- `transform_pick {"document":1,"pixel":[550,360],"select":true}` 使用主窗左上原点物理像素。默认只查询；返回 `hit` 为空或含实体、世界位置、距离、`editable` 和可为空的 `material_row`。

层级快照以 World 的拓扑版本失效；折叠和选中保存在实例侧。两窗共用事件循环和 GPU 设备，独立表面按需呈现。首次射线建立局部包围盒，后续按实例包围盒剔除，命中候选仍逐三角形求交。当前版本未测十万实体延迟和多实例并行开销。

### Alpha 75：按文档句柄检查当前对象

主选择由 ECS World 保存，树、视口和 `entity_tree.select` 共用。实体变换面板仅显示当前可编辑对象，取消重复分页。先从实体树选择，或打开检查器后在场景中单击。多选使用「世界多选 → 加入 / 移出当前项」，跨实体保留，结束后用「清空选择」回到单项拖动。`transform_list` 仍保留外部枚举分页契约。

Windows Release 单次 CPU 实测：十万节点 16 叉树首次快照 37.60 ms、展开行与反向索引 19.84 ms；可见行稳定时 10000 次切换并验证目标行共 6.01 ms，不包含 UI 绘制、首次建立或折叠后重建。复现：`cargo test --release --locked --bin rayweft-view large_selection -- --ignored --nocapture`。双进程实窗同时选灯具和相机，关闭灯具所在树窗后另一窗保持打开，两侧选中句柄保持独立。

## Alpha 79 同名实例验收

`python tools/check_mesh_instances.py` 在 Windows x64、RTX 4070 上分别运行 PNG 和 DDS 两套自生成 GLB。每套有两个名称相同、引用同一局部网格的节点。左侧实例移出画面后，左右红绿条的光栅面积从每条 20988 像素变为左 0、右 20988。光追对应数值为 21624、0、21624。光栅撤销和重做逐像素复现，光追撤销和重做各更新一个实例且未重建场景。

黑天空无窗口输出的 `emission` 和 `linear` 五个采样区依次为红、绿、黑、红、绿。该测试验证相机可见的发光表面和背景。接收面照度与间接反弹需要独立测量。
