//! 主窗口只向场景服务发起一次像素查询。材质行是命中的可选属性，
//! 不能因为材质还没就绪，就让选择或涂刷穿过前景。
use crate::{ActiveModel, App};
use anyhow::{Context, Result, ensure};
use rayweft_view::{
    materials,
    picking::{Hit, Picking},
};
use winit::dpi::PhysicalSize;

pub(crate) struct SurfaceHit {
    pub geometry: Hit,
    pub material_row: Option<usize>,
}

impl ActiveModel {
    pub(crate) fn pick_surface(
        &mut self,
        picking: &Picking,
        size: PhysicalSize<u32>,
        pixel: [f32; 2],
    ) -> Result<Option<SurfaceHit>> {
        let world = &mut self._document.world;
        let hit = picking.pixel(world, self.camera, [size.width, size.height], pixel)?;
        Ok(hit.map(|geometry| SurfaceHit {
            material_row: materials::row_for_hit(world, &geometry),
            geometry,
        }))
    }
}

impl App {
    pub(crate) fn pick_node(
        &mut self,
        document: u64,
        pixel: [f32; 2],
        select: bool,
    ) -> Result<Option<(SurfaceHit, bool)>> {
        let model = self.active.as_mut().context("等待场景")?;
        ensure!(model.id == document && !self.loading, "文档已切换");
        let view = self.view.as_ref().context("等待视口")?;
        let size = view.window.inner_size();
        let Some(hit) = model.pick_surface(&self.picking, size, pixel)? else {
            return Ok(None);
        };
        let entity = hit.geometry.entity;
        let editable = if select {
            self.select_node(entity)?
        } else {
            self.transforms
                .transform_row(&mut model._document.world, entity)
                .is_some()
        };
        Ok(Some((hit, editable)))
    }
}
