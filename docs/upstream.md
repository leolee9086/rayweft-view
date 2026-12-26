# 渲染依赖的增量来源

主程序、轮廓、渲染设备和 OpenDLSS-NR 插件必须共用一个 wgpu 设备契约。主工程锁定 [ThreeRT 分叉](https://github.com/leolee9086/ThreeRT/commit/125eaffb4ad2fe07650b11fa3ce7ea3ff11f5eb8)，同时从这份源码解析 wgpu、wgpu-core、wgpu-hal、glamx、parry3d，不能只换其中一个。

## 只看新增的上游更改

```powershell
./tools/upstream.ps1 -Engine ../ThreeRT | Format-Table Area,Title,Commit
```

在有 Git 的 PowerShell 7 中执行。默认只把官方上游 HEAD 取进本地对象库并更新 FETCH_HEAD，不动工作区、分支、标签、Cargo 锁或构建缓存。`-Through` 指定已有的上游提交则不联网。`-After` 和 `-Through` 均为完整提交号。脚本只标出原生渲染器及内嵌库相关候选，不替人决定合入。原有清单未处理完时，按下面的来源链接继续，不要靠把扫描起点退回去重扫。

每次准备引擎变更前看上次筛选之后的增量。优先处理正在使用的路径中有对照可复现的正确性或阻塞问题。用独立场景保留问题输入，再验证光纬实际使用的渲染路径。按来源记录采用范围和暂留原因后，才将脚本的 `After` 向前推进；没有新提交就结束。

## 同一份源码，两条历史

上游从 [#268](https://github.com/meshy-dev/ThreeRT/pull/268) 重新建立历史。原始 #347 在分叉中为 `a413ff60f6a47bf140e307dac4d78fab34e59741`，在新上游中为 `733b8a931e37f726a2feade0d286227af779d76a`，两者根目录树均为 `034d3a50e79ebff526d4cd9080a609794f10d01a`。基线按这对提交对应，不混接无共同祖先的整条历史。当前增量起点为 [#584](https://github.com/meshy-dev/ThreeRT/commit/7d5a8ed1ebefab6d7986550204d2d4bed346f0ba)；这是观察位置，不代表已把这之前的更改全部合入。

从 #577 到 #584 这次新增 7 项（含先合入的 #585）。#579、#582 是网页网格处理；#580、#581、#584 处理网页混合管线的探针边缘、动态重照和可选效果；#583 涉及运行时分页；#585 为 npm 打包。这一组没有改动光纬使用的原生渲染器或内嵌依赖，不移植。探针和动态重照可供后续间接光复用设计参考，不能把网页效果当成光纬路径追踪验证。

| 来源 | 当前分叉中的处理 |
| --- | --- |
| [#384 失效遮罩](https://github.com/meshy-dev/ThreeRT/pull/384) | [按当前材质判断未知格](https://github.com/leolee9086/ThreeRT/commit/9335c51a1e9b91b6409d77af68c0f44e140b27d2)。沿用本地相机裁剪、光路掩码及有序推进；没有引入额外材质函数系统。旋转底图退出不支持旋转的快表。 |
| [#488 Windows Vulkan 等待](https://github.com/meshy-dev/ThreeRT/pull/488) | [适配 30.0.1 的原生交换链](https://github.com/leolee9086/ThreeRT/commit/125eaffb4ad2fe07650b11fa3ce7ea3ff11f5eb8)。主视口和工具窗每次配置后重设 4 毫秒共享等待预算。已取未就绪的图留到下次调用，未采用上游示例的锁屏检测与事件循环。 |
| [#394 wgpu 31](https://github.com/meshy-dev/ThreeRT/pull/394) | 属于跨接口更新。当前光纬固定路径只支持三角形，不能用程序盒问题要求直接替换设备栈。迁移要保留 Vulkan 堆预算、管线计时、实例枚举和定时呈现，连同三个插件和引擎一起验证。 |
| [#458 混合渲染](https://github.com/meshy-dev/ThreeRT/pull/458) | 独立混合渲染管线，不直接搬进路径追踪器。 |

内嵌 wgpu 系列当前为 30.0.1，glamx 0.3.1、parry3d 0.31.1 跟随引擎。另行构建的 [OpenDLSS-NR 和模型转换工具](../src/plugins/open-dlss-nr/README.md) 是固定来源，更新时要保持模型格式和插件设备契约。
