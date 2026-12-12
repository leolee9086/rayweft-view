//! 只解释可证明的结构子集。不认识的断言一律报错，不能悄悄丢掉约束。
use crate::Space;
use serde_json::Value;
impl Space {
    pub fn from_schema(s: &Value) -> Result<Self, String> {
        let obj = s.as_object().ok_or("需要结构化 schema")?;
        let mut space = match s.get("type") {
            Some(t) => match t.as_str() {
                Some("string") => Self::string(),
                Some("number") => Self::number(),
                Some("boolean") => Self::boolean(),
                Some("null") => Self::literal(Value::Null)?,
                Some("object") => Self::object(Vec::<(String, Self)>::new()),
                _ => return Err(format!("不支持类型 {t}")),
            },
            None => Self::any(),
        };
        for (key, v) in obj {
            let constraint = match key.as_str() {
                "type" | "title" | "description" | "$comment" | "$id" | "$schema" | "examples" => {
                    continue;
                }
                "const" => Self::literal(v.clone())?,
                "enum" | "anyOf" | "allOf" => {
                    let values = v
                        .as_array()
                        .filter(|xs| !xs.is_empty())
                        .ok_or("需要非空数组")?;
                    let all = key == "allOf";
                    let mut out = if all { Self::any() } else { Self::empty() };
                    for x in values {
                        let part = if key == "enum" {
                            Self::literal(x.clone())?
                        } else {
                            Self::from_schema(x)?
                        };
                        out = if all {
                            out.intersection(&part)
                        } else {
                            out.union(&part)
                        };
                    }
                    out
                }
                "not" => Self::from_schema(v)?.complement(),
                "required" | "properties" | "additionalProperties" if s["type"] == "object" => {
                    continue;
                }
                _ => return Err(format!("无法证明关键字 {key}")),
            };
            space = space.intersection(&constraint);
        }
        if s["type"] == "object" {
            // 对齐 Calibur 的结构投影，additionalProperties 不参与状态分类。
            if s.get("additionalProperties")
                .is_some_and(|x| !x.is_boolean())
            {
                return Err("额外字段约束必须为布尔值".into());
            }
            let mut fields = std::collections::BTreeMap::new();
            if let Some(props) = s.get("properties") {
                for (k, value) in props.as_object().ok_or("properties 必须为对象")? {
                    fields.insert(
                        k.clone(),
                        Self::from_schema(value).map_err(|e| format!("{k}: {e}"))?,
                    );
                }
            }
            if let Some(required) = s.get("required") {
                for k in required.as_array().ok_or("required 必须为数组")? {
                    let k = k.as_str().ok_or("缺少字段名")?;
                    space = space.intersection(&Self::object([(
                        k,
                        fields.remove(k).unwrap_or_else(Self::any),
                    )]));
                }
            }
            for (key, values) in fields {
                space = space.difference(&Self::object([(key, values.complement())]));
            }
        }
        Ok(space)
    }
}
