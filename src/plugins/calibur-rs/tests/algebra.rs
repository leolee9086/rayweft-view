use calibur_rs::{ProofError, Router, Space as S};
use serde_json::{Value, json};
fn lit(v: impl Into<Value>) -> S {
    S::literal(v).unwrap()
}
#[test]
fn boolean_laws() {
    let leaf = S::object([("x", lit(1))]);
    let sets = [
        S::empty(),
        S::any(),
        lit(true),
        lit(Value::Null),
        lit(1),
        lit("a"),
        S::number(),
        S::string(),
        S::boolean(),
        leaf.clone(),
        S::object([("x", S::number()), ("y", S::string())]),
        S::object([("z", leaf)]),
        S::object([("x", lit(Value::Null))]).complement(),
    ];
    for a in &sets {
        assert_eq!(a.complement().complement(), *a);
        for b in &sets {
            let d = a.difference(b);
            let i = a.intersection(b);
            let u = a.union(b);
            assert_eq!(d, a.intersection(&b.complement()));
            assert_eq!(d.union(&i), *a);
            assert_eq!(u.complement(), a.complement().intersection(&b.complement()));
            for x in [&d, &i, &u] {
                if let Some(w) = x.witness() {
                    assert!(x.contains(&w));
                } else {
                    assert!(x.is_empty());
                }
            }
            for v in [
                json!({}),
                json!({"x":null}),
                json!({"x":1,"y":"a"}),
                json!({"z":{"x":1}}),
                json!([]),
                json!(null),
                json!(2),
                json!("b"),
                json!(false),
            ] {
                assert_eq!(d.contains(&v), a.contains(&v) && !b.contains(&v));
                assert_eq!(i.contains(&v), a.contains(&v) && b.contains(&v));
                assert_eq!(u.contains(&v), a.contains(&v) || b.contains(&v));
            }
        }
    }
}
#[test]
fn correlated_product_and_joint_coverage() {
    let point = |x, y| S::object([("ctrl", x), ("alt", y)]);
    let u = point(S::boolean(), S::boolean());
    let diag = point(lit(true), lit(true)).union(&point(lit(false), lit(false)));
    let gap = u.difference(&diag);
    let w = gap.witness().unwrap();
    assert_ne!(w["ctrl"], w["alt"]);
    assert!(!u.covers([&diag]));
    assert!(u.covers([&diag, &gap]));
    assert!(!diag.overlaps(&gap));
    let mut router = Router::new(u.clone());
    router.split(diag.clone(), 1).unwrap();
    assert!(matches!(router.split(u, 3), Err(ProofError::Overlap(_))));
    assert_eq!(*router.remaining(), gap);
    router.remain(2).unwrap();
    router.exhaustive().unwrap();
    assert_eq!(router.resolve(&w).unwrap(), &2);
}
#[test]
fn infinite_and_missing() {
    let mut rest = S::string();
    for i in 0..40 {
        rest = rest.difference(&lit("_".repeat(i)));
    }
    assert_eq!(rest.witness(), Some(json!("_".repeat(40))));
    assert_eq!(lit(1), lit(1.0));
    assert_ne!(lit(-0.0), lit(0));
    assert_ne!(lit(9007199254740992u64), lit(9007199254740993u64));
    let obj=S::from_schema(&json!({"type":"object","properties":{"key":{"anyOf":[{"enum":["a","b"]},{"type":"null"}]}}})).unwrap();
    assert!(obj.contains(&json!({})));
    assert!(obj.contains(&json!({"key":null})));
    assert!(!obj.contains(&json!({"key":false})));
    assert!(S::from_schema(&json!({"type":"number","minimum":1})).is_err());
}
#[test]
fn nested() {
    let mut parent = Router::new(S::any());
    let mut child = Router::new(lit("x"));
    child.remain(1).unwrap();
    assert!(parent.nested(S::number(), child.clone(), Some(3)).is_err());
    assert!(parent.nested(S::string(), child.clone(), None).is_err());
    parent.nested(S::string(), child, Some(2)).unwrap();
    parent.remain(3).unwrap();
    for (v, t) in [(json!("x"), 1), (json!("y"), 2), (json!(true), 3)] {
        assert_eq!(*parent.resolve(&v).unwrap(), t);
    }
}
