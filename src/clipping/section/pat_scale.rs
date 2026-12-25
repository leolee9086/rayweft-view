//! 单项、多项和已放置的 PAT 都生成一份待确认编辑。后台只读这份几何和绑定，
//! 逐笔检查结束后交回已验证的候选；确认时复核身份，不在界面线程再次排线。
use super::*;
use crate::{
    clipping::section::{
        binding::NoInk,
        pattern::{Content, PADDING, PERIOD_PX, TEXTURE_EDGE},
        plot::Dense,
    },
    transforms::drawings::{self, Binding},
};
use glam::DVec2;

pub struct PatEdit {
    scene: DropScene,
    cut: Section,
    id: RegionId,
    owner: Entity,
    before: Arc<[Binding<Entity>]>,
    after: Vec<Binding<Entity>>,
    index: usize,
    offset: DVec2,
}

pub struct CheckedPat {
    edit: Arc<PatEdit>,
    pattern: Arc<Pattern>,
}

pub enum PatReview {
    Ready(CheckedPat),
    Manual(Arc<PatEdit>),
    Ask {
        suggested: CheckedPat,
        original: Option<CheckedPat>,
    },
}

impl Target {
    /// None 表示调整落点已有图案，不重设相位，也不依赖磁盘原件。
    pub fn pat_edit(
        self,
        mut scene: DropScene,
        doc: &mut Document,
        input: Option<Arc<Pattern>>,
    ) -> Result<Arc<PatEdit>> {
        let (at, id) = (self.at, self.id);
        let cut = self.take_cut(&mut scene, doc)?;
        let owner = cut.owner.context("请选择文档中的独立裁剪框")?;
        let before = drawings::snapshot(&doc.world, owner)
            .context("没有截面图示层")?
            .clone();
        let current = cut.fills.get(&id);
        let pattern = input
            .or_else(|| current.map(|r| r.pattern.clone()))
            .context("请点已有 PAT 填充的截面")?;
        ensure!(
            matches!(pattern.content, Content::Pat { .. }),
            "该区域不是 PAT 填充"
        );
        let index = current.map_or(before.len(), |r| r.index);
        let mut after = before.to_vec();
        let part = &cut.instances[cut
            .instances
            .binary_search_by_key(&id.entity, |p| p.entity)
            .unwrap()];
        let offset = cut.place(&doc.world, part, id.index, Some(at), &pattern, &mut after)?;
        Ok(Arc::new(PatEdit {
            scene,
            cut,
            id,
            owner,
            before,
            after,
            index,
            offset,
        }))
    }
}

impl PatEdit {
    pub fn pattern(&self) -> &Pattern {
        &self.after[self.index].pattern
    }

    /// 单位是米/图案单位。重新编译同一个源条目，原点、行错位、点划周期随间距一同缩放。
    pub fn check(self: &Arc<Self>, unit: f64) -> Result<CheckedPat> {
        let current = &self.after[self.index].pattern;
        let pattern = if unit == current.unit_m() {
            current.clone()
        } else {
            let Content::Pat { source, .. } = &current.content else {
                unreachable!()
            };
            Arc::new(Pattern::parse(source, None, Some(unit))?)
        };
        self.cut.check_fill(self.id, &pattern, self.offset)?;
        Ok(CheckedPat {
            edit: self.clone(),
            pattern,
        })
    }

    pub fn review(self: &Arc<Self>) -> Result<PatReview> {
        let current = self.pattern();
        let Content::Pat { families, .. } = &current.content else {
            unreachable!()
        };
        let part = &self.cut.instances[self
            .cut
            .instances
            .binary_search_by_key(&self.id.entity, |p| p.entity)
            .unwrap()];
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = -lo;
        for &p in &part.regions[self.id.index][0] {
            lo = lo.min(p.into());
            hi = hi.max(p.into());
        }
        // 相同线距的多族会叠加；同时考虑很短的点划周期。各族按单位长度的行数累计，
        // 让密集交叉线与低频单线不共用一个按文件大小猜出的比例。
        let span = (hi - lo).max_element();
        let pitch = span / f64::from(TEXTURE_EDGE - PADDING);
        let rows = families.iter().map(|f| pitch / f.spacing).sum::<f64>();
        let repeats = families
            .iter()
            .filter(|f| !f.marks.is_empty())
            .map(|f| pitch / f.period)
            .fold(0., f64::max);
        let density = rows.max(repeats);
        let original = match self.check(current.unit_m()) {
            Ok(p) if density <= 0.25 => return Ok(PatReview::Ready(p)),
            Ok(p) => Some(p),
            Err(e) if e.is::<Dense>() || (density > 0.25 && e.is::<NoInk>()) => None,
            Err(e) => return Err(e),
        };
        // 至少四个纹素才能分开笔画。建议回到生成器的目标周期；实区很窄或原点偏移
        // 时可能一笔都落不下，逐步回退，绝不拿空白或超预算的图案冒充建议成功。
        let mut ratio = (density * PERIOD_PX).max(2.);
        let mut empty = false;
        for _ in 0..16 {
            if !ratio.is_finite() || ratio <= 1. || density / ratio > 0.25 {
                break;
            }
            match self.check(current.unit_m() * ratio) {
                Ok(suggested) => {
                    return Ok(PatReview::Ask {
                        suggested,
                        original,
                    });
                }
                Err(e) if e.is::<Dense>() => {
                    if empty {
                        break;
                    }
                    ratio *= 2.;
                }
                Err(e) if e.is::<NoInk>() => {
                    empty = true;
                    ratio *= 0.5;
                }
                Err(e) => return Err(e),
            }
        }
        // 原图可能尚能落笔，但不能因为建议值不适合狭长区域就跳过询问。
        Ok(PatReview::Manual(self.clone()))
    }
}

impl CheckedPat {
    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }
    pub fn apply(self, doc: &mut Document) -> Result<bool> {
        let e = self.edit;
        ensure!(
            Transforms.editing_idle(&doc.world) && e.scene.current(doc),
            "剖面已变化，请重新选取"
        );
        ensure!(
            drawings::snapshot(&doc.world, e.owner).is_some_and(|old| Arc::ptr_eq(old, &e.before)),
            "填充已被修改，请重新选取"
        );
        let mut next = e.after.clone();
        next[e.index].pattern = self.pattern;
        Ok(drawings::commit(&mut doc.world, e.owner, next, |_, _| Ok(()))?.is_some())
    }
}
