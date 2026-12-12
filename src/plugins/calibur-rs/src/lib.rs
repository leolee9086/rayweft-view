//! 结构化 JSON 状态集合。无宿主、协议或渲染依赖。
//! 表示为不交和；对象分支是字段集合的笛卡尔积。每个字段有额外的 Missing 点，
//! 所以 {x:null}、{} 和 {x:任意值} 的匹配与差集不会混淆。
mod router;
mod schema;
pub use router::{ProofError, Router};
use serde_json::{Number, Value};
use std::collections::{BTreeMap, BTreeSet};

// 不枚举无限域：有限集与余有限集对布尔运算封闭。
#[derive(Clone, Debug)]
struct Scalar<T> {
    except: bool,
    points: BTreeSet<T>,
}
impl<T: Ord + Clone> Scalar<T> {
    fn all() -> Self {
        Self {
            except: true,
            points: BTreeSet::new(),
        }
    }
    fn one(x: T) -> Self {
        Self {
            except: false,
            points: BTreeSet::from([x]),
        }
    }
    fn has(&self, x: &T) -> bool {
        self.except != self.points.contains(x)
    }
    fn combine(&self, b: &Self, subtract: bool) -> Option<Self> {
        let except = self.except && (b.except != subtract);
        let points: BTreeSet<_> = self
            .points
            .union(&b.points)
            .filter(|p| (self.has(p) && (b.has(p) != subtract)) != except)
            .cloned()
            .collect();
        (except || !points.is_empty()).then_some(Self { except, points })
    }
}
// 保持 JSON 整数精度；同值浮点数和整数归一化，负零按 Object.is 独立。
fn numeric(n: &Number) -> String {
    if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
        if f == 0. && f.is_sign_negative() {
            return "-0.0".into();
        }
        if f.fract() == 0. && (-(2f64.powi(63))..2f64.powi(64)).contains(&f) {
            return format!("{f:.0}");
        }
    }
    n.to_string()
}
#[derive(Clone, Debug)]
struct Field {
    missing: bool,
    values: Space,
}
impl Field {
    fn any() -> Self {
        Self {
            missing: true,
            values: Space::any(),
        }
    }
    fn combine(&self, b: &Self, subtract: bool) -> Option<Self> {
        let missing = self.missing && (b.missing != subtract);
        let values = if subtract {
            self.values.difference(&b.values)
        } else {
            self.values.intersection(&b.values)
        };
        (missing || !values.is_empty()).then_some(Self { missing, values })
    }
}
type Fields = BTreeMap<String, Field>;
#[derive(Clone, Debug)]
enum Atom {
    Null,
    Bool(bool),
    Number(Scalar<String>),
    Text(Scalar<String>),
    Object(Fields),
    Array,
}
#[derive(Clone, Debug, Default)]
pub struct Space(Vec<Atom>);
impl Atom {
    fn combine(&self, b: &Self, subtract: bool) -> Vec<Self> {
        use Atom::*;
        match (self, b) {
            (Number(x), Number(y)) => x.combine(y, subtract).map(Number).into_iter().collect(),
            (Text(x), Text(y)) => x.combine(y, subtract).map(Text).into_iter().collect(),
            (Object(a), Object(b)) => {
                // A \ (B1 ∩ B2 …) 按第一个不满足的字段分割；前缀保持交集，
                // 后缀保持原集合，避免对多字段嵌套对象枚举全量笛卡尔积。
                let mut prefix = a.clone();
                let mut out = vec![];
                for (key, right) in b {
                    let left = prefix.remove(key).unwrap_or_else(Field::any);
                    if subtract && let Some(diff) = left.combine(right, true) {
                        let mut piece = prefix.clone();
                        piece.insert(key.clone(), diff);
                        out.push(Object(piece));
                    }
                    let Some(common) = left.combine(right, false) else {
                        return out;
                    };
                    prefix.insert(key.clone(), common);
                }
                if !subtract {
                    out.push(Object(prefix));
                }
                out
            }
            _ => {
                let same = matches!((self, b), (Null, Null) | (Array, Array))
                    || matches!((self,b),(Bool(x),Bool(y)) if x==y);
                if same != subtract {
                    vec![self.clone()]
                } else {
                    vec![]
                }
            }
        }
    }
    fn contains(&self, v: &Value) -> bool {
        match (self, v) {
            (Self::Null, Value::Null) | (Self::Array, Value::Array(_)) => true,
            (Self::Bool(a), Value::Bool(b)) => a == b,
            (Self::Text(s), Value::String(t)) => s.has(t),
            (Self::Number(s), Value::Number(n)) => s.has(&numeric(n)),
            (Self::Object(fields), Value::Object(obj)) => fields
                .iter()
                .all(|(k, f)| obj.get(k).map_or(f.missing, |x| f.values.contains(x))),
            _ => false,
        }
    }
    fn witness(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => (*b).into(),
            Self::Array => Value::Array(vec![]),
            Self::Object(fields) => Value::Object(
                fields
                    .iter()
                    .filter(|(_, f)| !f.missing)
                    .map(|(key, f)| (key.clone(), f.values.0[0].witness()))
                    .collect(),
            ),
            Self::Text(s) => {
                let mut t = String::new();
                if s.except {
                    while !s.has(&t) {
                        t.push('_');
                    }
                } else {
                    t = s.points.first().unwrap().clone();
                }
                Value::String(t)
            }
            Self::Number(s) => {
                if !s.except {
                    return serde_json::from_str(s.points.first().unwrap()).unwrap();
                }
                let mut i = 0u64;
                while !s.has(&i.to_string()) {
                    i += 1;
                }
                i.into()
            }
        }
    }
}
impl Space {
    pub fn empty() -> Self {
        Self::default()
    }
    pub fn any() -> Self {
        Self(vec![
            Atom::Null,
            Atom::Bool(false),
            Atom::Bool(true),
            Atom::Number(Scalar::all()),
            Atom::Text(Scalar::all()),
            Atom::Object(Fields::new()),
            Atom::Array,
        ])
    }
    pub fn boolean() -> Self {
        Self(vec![Atom::Bool(false), Atom::Bool(true)])
    }
    pub fn number() -> Self {
        Self(vec![Atom::Number(Scalar::all())])
    }
    pub fn string() -> Self {
        Self(vec![Atom::Text(Scalar::all())])
    }
    pub fn literal(v: impl Into<Value>) -> Result<Self, &'static str> {
        Ok(Self(vec![match v.into() {
            Value::Null => Atom::Null,
            Value::Bool(x) => Atom::Bool(x),
            Value::Number(x) => Atom::Number(Scalar::one(numeric(&x))),
            Value::String(x) => Atom::Text(Scalar::one(x)),
            _ => return Err("literal 仅接受 JSON 标量"),
        }]))
    }
    /// 开放结构：未提及的键不受限制。重复约束取交，不允许最后一个键悄悄覆盖。
    pub fn object<K: Into<String>>(fields: impl IntoIterator<Item = (K, Self)>) -> Self {
        let mut map = Fields::new();
        for (k, mut values) in fields {
            let key = k.into();
            if let Some(prev) = map.remove(&key) {
                values = prev.values.intersection(&values);
            }
            if values.is_empty() {
                return Self::empty();
            }
            map.insert(
                key,
                Field {
                    missing: false,
                    values,
                },
            );
        }
        Self(vec![Atom::Object(map)])
    }
    pub fn contains(&self, v: &Value) -> bool {
        self.0.iter().any(|x| x.contains(v))
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn witness(&self) -> Option<Value> {
        self.0.first().map(Atom::witness)
    }
    pub fn intersection(&self, b: &Self) -> Self {
        Self(
            self.0
                .iter()
                .flat_map(|a| b.0.iter().flat_map(move |b| a.combine(b, false)))
                .collect(),
        )
    }
    pub fn difference(&self, b: &Self) -> Self {
        let mut out = self.clone();
        for right in &b.0 {
            out.0 = out
                .0
                .into_iter()
                .flat_map(|a| a.combine(right, true))
                .collect();
            if out.is_empty() {
                break;
            }
        }
        out
    }
    pub fn complement(&self) -> Self {
        Self::any().difference(self)
    }
    pub fn union(&self, b: &Self) -> Self {
        let mut out = self.clone();
        out.0.extend(b.difference(self).0);
        out
    }
    pub fn overlaps(&self, b: &Self) -> bool {
        !self.intersection(b).is_empty()
    }
    pub fn is_subset(&self, b: &Self) -> bool {
        self.difference(b).is_empty()
    }
    pub fn covers<'a>(&self, patterns: impl IntoIterator<Item = &'a Self>) -> bool {
        patterns
            .into_iter()
            .fold(self.clone(), |left, p| left.difference(p))
            .is_empty()
    }
}
impl PartialEq for Space {
    fn eq(&self, b: &Self) -> bool {
        self.is_subset(b) && b.is_subset(self)
    }
}
impl Eq for Space {}
