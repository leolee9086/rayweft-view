# 视口实体变换命令

界面：在光追视口顶部点击「实体变换」，选择网格或灯具，填写局部绝对位置（米）、旋转增量（度）和缩放倍率，点击「应用变换」。一次撤销恢复整组参数。面板和 MCP 共用文档历史。

`transform_pose` 示例：`{"document":1,"entity":"4294967286","edit":{"position":[1,2,3],"rotate_deg":[0,0,90],"scale_by":[2,3,4]}}`。edit 中各字段均可省略。以节点原点为枢轴，局部线性部分变为 `Rz Ry Rx A S`，旋转沿父坐标轴，正倍率沿本地轴；保留已有剪切。`transform_list` 的 `local_matrix` 是列主序。灯具配光只取刚性坐标架，保留 Z 轴和 X 在垂直平面的投影，缩放不会拉伸角度表；暂拒绝镜像配光。

启动方式：`rayweft-view --light-rig <灯组.json> <配光目录> --mcp <模型>`。无额外灯组时可省略灯组参数。使用窗口版 MCP；无窗口出图服务是另一套命令。

等待 `viewer_snapshot` 返回 `rt:true`，使用 Cordis 注册的以下命令：

1. `transform_list` 参数 `{}`，每页最多 128 个已绑定的网格或灯具。若 `next` 非空，用 `{"offset":128}` 等返回偏移继续。
2. `transform_translate` 示例 `{"document":1,"entity":"4294967286","position":[1,2,3]}`。替换成当前文档和实体句柄。位置是父空间绝对坐标，单位米；保留原有线性变换。
3. `transform_history` 参数 `{"document":1,"redo":false}` 撤销，改为 `true` 重做。返回 `updated` 为变更的渲染对象数，`rebuilt` 表示 ThreeRT 报告结构重建。

句柄是带代次的十进制字符串，仅在当前文档有效。修改限光追就绪且没有进行出图时使用，成功后重置视口采样。编辑仅在本次会话生效。直接交给 ThreeRT 加载的 glTF 模型内部网格尚无 ECS 实例映射；额外灯组仍可编辑。平移方向光只改节点位置，物理上不会改变其平行光照。

硬件验收：`cargo test --release --locked --lib photometric_receiver_motion -- --ignored --nocapture`。测试非对称 IES 在漫反射墙上的平移、撤销与绕轴旋转，检查每次只更新一个对象且无结构重建。
