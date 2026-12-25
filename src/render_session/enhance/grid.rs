//! 后期与积分独立选窗。首尾固定贴边，内部均分行程并量化原点。
use super::*;
use crate::render_session::windows::Span;

#[derive(Clone, Copy, Debug)]
pub(super) struct Axis {
    pub work: u32,
    pub count: u32,
    full: u32,
    alignment: u32,
    blend: u32,
}

impl Axis {
    fn new(full: u32, limit: u32, spec: TileSpec) -> Result<Self> {
        let TileSpec {
            alignment,
            halo,
            blend,
            ..
        } = spec;
        ensure!(
            (1..=32768).contains(&full)
                && (1..=4096).contains(&limit)
                && (1..=limit).contains(&alignment)
                && halo <= limit
                && blend <= limit,
            "分块后期尺寸或对齐无效"
        );
        // 仅原点有相位要求；奇数尾部保持原尺寸，绝不复制边缘像素或拉伸。
        let travel = full.saturating_sub(limit).div_ceil(alignment) * alignment;
        let work = full - travel;
        let count = if travel == 0 {
            1
        } else {
            let guard = 2 * halo + blend;
            let stride = work.saturating_sub(guard) / alignment * alignment;
            ensure!(
                stride >= alignment && stride >= 2 * blend + alignment.saturating_sub(1),
                "插件工作窗不足以同时容纳邻域和过渡"
            );
            1 + travel.div_ceil(stride)
        };
        Ok(Self {
            full,
            work,
            count,
            alignment,
            blend,
        })
    }

    fn origin(self, i: u32) -> u32 {
        if self.count == 1 {
            return 0;
        }
        let units = (self.full - self.work) / self.alignment;
        i * units / (self.count - 1) * self.alignment
    }

    // 在重叠中点处划分唯一核心。向左右各伸出半条过渡，仍保有声明的真实邻域。
    fn boundary(self, i: u32) -> u32 {
        if i == 0 {
            return 0;
        }
        if i == self.count {
            return self.full;
        }
        (self.origin(i - 1) + self.work + self.origin(i) - self.blend) / 2 + self.blend / 2
    }

    pub fn span(self, i: u32) -> Span {
        Span {
            start: self.boundary(i),
            end: self.boundary(i + 1),
            origin: self.origin(i),
        }
    }

    pub fn output(self, i: u32) -> std::ops::Range<u32> {
        let span = self.span(i);
        let lo = if i == 0 {
            0
        } else {
            span.start - self.blend / 2
        };
        let hi = if i + 1 == self.count {
            self.full
        } else {
            span.end + self.blend.div_ceil(2)
        };
        lo..hi
    }
}

#[derive(Clone, Copy)]
pub(super) struct Grid {
    pub axes: [Axis; 2],
    pub spec: TileSpec,
}

impl Grid {
    pub fn new(full: [u32; 2], spec: TileSpec) -> Result<Self> {
        let axes = [
            Axis::new(full[0], spec.limit[0], spec)?,
            Axis::new(full[1], spec.limit[1], spec)?,
        ];
        Ok(Self { axes, spec })
    }
    pub fn work(self) -> [u32; 2] {
        self.axes.map(|a| a.work)
    }
    pub fn full(self) -> [u32; 2] {
        self.axes.map(|a| a.full)
    }
    pub fn count(self) -> [u32; 2] {
        self.axes.map(|a| a.count)
    }
    pub fn indices(self, index: u32) -> [u32; 2] {
        [index % self.axes[0].count, index / self.axes[0].count]
    }
    pub fn spans(self, index: u32) -> [Span; 2] {
        let ids = self.indices(index);
        std::array::from_fn(|i| self.axes[i].span(ids[i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aligned_origins_cover_odd_tails_with_real_neighbours() -> Result<()> {
        let spec = TileSpec {
            limit: [960; 2],
            alignment: 8,
            halo: 64,
            blend: 64,
            guide: TileGuide::FirstDistance,
        };
        for length in [1, 64, 959, 960, 961, 1727, 1728, 1729, 20481, 32768] {
            let a = Axis::new(length, 960, spec)?;
            let mut end = 0;
            for i in 0..a.count {
                let p = a.span(i);
                let band = a.output(i);
                assert_eq!(p.start, end);
                assert!(p.end > p.start);
                assert_eq!(p.origin % 8, 0);
                assert!(p.origin + a.work <= length);
                if i > 0 {
                    assert_eq!(a.output(i - 1).end - band.start, 64);
                    assert!(p.origin + 64 <= band.start);
                }
                if i + 1 < a.count {
                    assert!(band.end + 64 <= p.origin + a.work);
                }
                end = p.end;
            }
            assert_eq!(end, length);
        }
        assert!(Axis::new(961, 160, spec).is_err());
        assert!(
            Axis::new(
                961,
                960,
                TileSpec {
                    alignment: 0,
                    ..spec
                }
            )
            .is_err()
        );
        Ok(())
    }
}
