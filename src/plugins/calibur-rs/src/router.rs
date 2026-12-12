use crate::Space;
use serde_json::Value;
#[derive(Debug, thiserror::Error)]
pub enum ProofError {
    #[error("不能注册空模式")]
    Empty,
    #[error("超出全集: {0}")]
    Outside(Value),
    #[error("模式重叠: {0}")]
    Overlap(Value),
    #[error("存在未覆盖输入: {0}")]
    Uncovered(Value),
}
/// 值可以是处理器、命令描述符或编译后的动作 ID。证明发生在修改时，分发只做匹配。
#[derive(Debug, Clone)]
pub struct Router<T> {
    universe: Space,
    remaining: Space,
    branches: Vec<(Space, T)>,
}
impl<T> Router<T> {
    pub fn new(universe: Space) -> Self {
        Self {
            remaining: universe.clone(),
            universe,
            branches: vec![],
        }
    }
    pub fn universe(&self) -> &Space {
        &self.universe
    }
    pub fn remaining(&self) -> &Space {
        &self.remaining
    }
    pub fn entries(&self) -> impl Iterator<Item = (&Space, &T)> {
        self.branches.iter().map(|(s, t)| (s, t))
    }
    pub fn check(&self, p: &Space) -> Result<(), ProofError> {
        if p.is_empty() {
            return Err(ProofError::Empty);
        }
        if let Some(v) = p.difference(&self.universe).witness() {
            return Err(ProofError::Outside(v));
        }
        if let Some(v) = p.difference(&self.remaining).witness() {
            return Err(ProofError::Overlap(v));
        }
        Ok(())
    }
    pub fn split(&mut self, p: Space, t: T) -> Result<(), ProofError> {
        self.check(&p)?;
        self.remaining = self.remaining.difference(&p);
        self.branches.push((p, t));
        Ok(())
    }
    pub fn remain(&mut self, t: T) -> Result<(), ProofError> {
        self.split(self.remaining.clone(), t)
    }
    pub fn exhaustive(&self) -> Result<(), ProofError> {
        if let Some(v) = self.remaining.witness() {
            return Err(ProofError::Uncovered(v));
        }
        Ok(())
    }
    pub fn resolve(&self, input: &Value) -> Result<&T, ProofError> {
        if !self.universe.contains(input) {
            return Err(ProofError::Outside(input.clone()));
        }
        self.entries()
            .find(|(s, _)| s.contains(input))
            .map(|(_, v)| v)
            .ok_or_else(|| ProofError::Uncovered(input.clone()))
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        self.branches.retain(|(_, v)| keep(v));
        self.remaining = self
            .branches
            .iter()
            .fold(self.universe.clone(), |r, (p, _)| r.difference(p));
    }
    /// 先证明整棵子树合法再发布。回退仅覆盖父模式中子全集之外的区域。
    pub fn nested(
        &mut self,
        parent: Space,
        child: Self,
        fallback: Option<T>,
    ) -> Result<(), ProofError> {
        self.check(&parent)?;
        child.exhaustive()?;
        if let Some(v) = child.universe.difference(&parent).witness() {
            return Err(ProofError::Outside(v));
        }
        let gap = parent.difference(&child.universe);
        if fallback.is_none()
            && let Some(v) = gap.witness()
        {
            return Err(ProofError::Uncovered(v));
        }
        self.remaining = self.remaining.difference(&parent);
        self.branches.extend(child.branches);
        if !gap.is_empty()
            && let Some(t) = fallback
        {
            self.branches.push((gap, t));
        }
        Ok(())
    }
}
