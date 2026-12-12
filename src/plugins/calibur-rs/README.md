# calibur-rs

独立 Rust 库，无 Cordis 或 MCP 依赖。参考 [CalibURRouter](https://github.com/leolee9086/calibur-router) 的 FormalStateSpace 和 StateSpaceBackend 契约；不是 ArkType 绑定。

## 可证明的状态空间

- JSON 标量 literal（含 null），字符串、数值、布尔域，嵌套的开放对象，任意有限联合；数组只作为整个域参与补集，不支持逐元素模式。
- 数字和字符串按有限集或余有限集表示。例如 number − {1,2} 不枚举数轴；相等的整数与浮点数合并，保留 JSON 整数精度，负零单独处理。
- 对象的字段域额外包含 Missing；未声明的字段不受约束。对象差按第一个失败的约束分解为互斥分支：前缀满足右侧，当前字段取差，其余保留左侧。不会把相关字段的联合误认为各字段联合的乘积。
- 对 U 依次减去 P₁ … Pₙ 得到精确剩余集。若非空，witness 给出具体 JSON 反例。交、并、差、补、包含、语义相等、重叠和联合覆盖都是该表示上的运算，不使用抽样。复杂联合的展开最坏可能指数增长；模式来自可信插件而不是远端请求。
- from_schema 读取用于分类的结构投影，不替代完整的 JSON Schema 验证。支持 const、enum、anyOf、allOf、not、对象 properties / required。additionalProperties 布尔值按原项目开放结构投影处理，不约束额外键；未知断言拒绝。调用参数仍需按实际类型反序列化。

## 路由

Router::new(U) 定义合法输入。split 在注册时证明模式非空、属于 U 且不与已注册分支相交；remain 接管精确剩余；exhaustive 给出缺口；nested 要求子全集属于父模式且子分发器已穷尽，父级 fallback 只能接管子全集之外的部分。retain 删除分支并恢复剩余集合。resolve 不在全集内和未覆盖分别报错。T 可为函数、动作、插件路由描述符等。

证明在运行时构建路由时执行；没有复刻 TypeScript 的条件类型推导。cargo test 可独立运行。
