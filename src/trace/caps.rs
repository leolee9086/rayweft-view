//! 派生对象只属于当前渲染世界。几何槽按实区复用，材质槽按响应类型复用；
//! 同一源配方的多块截面共享一组通道。旧涂层释放贴图，不修改文档材质或历史。
use super::{Kind, Trace, World, mesh_data};
use crate::{clipping::section::Caps, materials};
use anyhow::{Context, Result, ensure};
use rayweft_material_api::{Recipe, generation::Response};
use std::collections::HashMap;
use threert_render::live::{LiveCore, SurfaceFactors, SurfaceId, SurfaceState};

#[derive(Default)]
pub(super) struct Pool {
    source: Caps,
    physical: bool,
    meshes: Vec<(u32, u32, usize)>,
    channels: Vec<Channel>,
    ready: bool,
}

struct Channel {
    material: u32,
    response: Response,
    state: Option<SurfaceState>,
    recipe: Option<Recipe>,
}

struct Layout {
    meshes: Vec<(u32, u32, usize)>,
    // 独立编号，不得把文档的材质索引当成 ThreeRT 原生槽。
    channels: Vec<(u32, Response, Option<Recipe>)>,
}

fn next(last: &mut u32) -> Result<u32> {
    *last = last.checked_add(1).context("派生渲染资源编号耗尽")?;
    Ok(*last)
}

impl Pool {
    /// 生成器只更新配方时复用原有对象、BLAS 和材质编号；共享槽若出现分歧，
    /// 交给结构同步拆槽。先验证全部引用，再改变当前池。
    fn refresh(&mut self, caps: &Caps, physical: bool) -> bool {
        if self.physical != physical || caps.0.len() != self.source.0.len() {
            return false;
        }
        let mut recipes: Vec<Option<&Recipe>> = vec![None; self.channels.len()];
        for ((a, b), &(_, _, slot)) in self.source.0.iter().zip(caps.0.iter()).zip(&self.meshes) {
            if !std::sync::Arc::ptr_eq(&a.geometry.0, &b.geometry.0)
                || a.transform != b.transform
                || a.generated.response != b.generated.response
            {
                return false;
            }
            let r = &b.generated.recipe;
            if let Some(previous) = recipes[slot]
                && !materials::same(previous, r)
            {
                return false;
            }
            recipes[slot] = Some(r);
        }
        for (c, r) in self.channels.iter_mut().zip(recipes) {
            c.recipe = r.cloned();
        }
        self.source = caps.clone();
        self.ready = false;
        true
    }

    fn stage(&self, w: &mut World, caps: &Caps, physical: bool) -> Result<Layout> {
        let mut object = w.objects.keys().next_back().copied().unwrap_or(0).max(3);
        let mut geometry = w.geometries.keys().copied().max().unwrap_or(0);
        let mut material = w.materials.keys().copied().max().unwrap_or(0);
        let mut meshes = Vec::with_capacity(caps.0.len());
        let mut channels: Vec<_> = self
            .channels
            .iter()
            .map(|c| (c.material, c.response, None))
            .collect();
        let mut available = [vec![], vec![]];
        for (i, c) in self.channels.iter().enumerate().rev() {
            available[usize::from(c.response == Response::Graphic)].push(i);
        }
        let mut shared: HashMap<_, Vec<(&Recipe, usize)>> = HashMap::new();
        for (i, cap) in caps.0.iter().enumerate() {
            let response = cap.generated.response;
            let graphic = response == Response::Graphic;
            let recipe = &cap.generated.recipe;
            let mesh = &cap.geometry;
            // 图像身份用于缩小范围，比较全部着色参数才允许共用。映射已经写入各自网格。
            let key = (
                recipe
                    .maps
                    .each_ref()
                    .map(|img| img.as_ref().map(std::sync::Arc::as_ptr)),
                graphic,
            );
            let bucket = shared.entry(key).or_default();
            let channel = if let Some((_, id)) =
                bucket.iter().find(|(old, _)| materials::same(old, recipe))
            {
                *id
            } else {
                let slot = if let Some(j) = available[usize::from(graphic)].pop() {
                    channels[j].2 = Some(recipe.clone());
                    j
                } else {
                    let id = next(&mut material)?;
                    // 这里只注册着色类别；全部通道和参数均由标准涂层管线管理。
                    w.set_material(id,serde_json::from_value(serde_json::json!({
                            "name":"截面", "color":[1.,1.,1.], "opacity":1., "metalness":0., "roughness":0.6,
                            "emissive":[0.,0.,0.], "emissiveIntensity":0., "doubleSided":true,
                            "unlit":graphic, "toneMapped":!graphic
                        }))?);
                    channels.push((id, response, Some(recipe.clone())));
                    channels.len() - 1
                };
                bucket.push((recipe, slot));
                slot
            };
            let mat = channels[channel].0;
            let (obj, geo) = match self.meshes.get(i) {
                Some(&(obj, geo, _)) => (obj, geo),
                None => (next(&mut object)?, next(&mut geometry)?),
            };
            let (data, materials) = mesh_data(mesh, |_| Ok(mat))?;
            w.set_geometry(geo, data)?;
            w.set_object(
                obj,
                "截面".into(),
                None,
                Kind::Mesh {
                    geometry: geo,
                    material: mat,
                    materials,
                    own_blas: true,
                },
                physical,
                false,
            )?;
            w.set_camera_only(obj, !physical)?;
            w.set_matrix(obj, cap.transform)?;
            meshes.push((obj, geo, channel));
        }
        for &(obj, geo, _) in self.meshes.iter().skip(meshes.len()) {
            ensure!(w.remove(obj) == [obj], "派生封口意外包含子节点");
            w.geometries.remove(&geo);
        }
        Ok(Layout { meshes, channels })
    }

    fn install(&mut self, layout: Layout, source: &Caps, physical: bool, rebuilt: bool) {
        self.meshes = layout.meshes;
        self.source = source.clone();
        self.physical = physical;
        self.ready = false;
        for (i, (material, response, recipe)) in layout.channels.into_iter().enumerate() {
            if i == self.channels.len() {
                self.channels.push(Channel {
                    material,
                    response,
                    state: None,
                    recipe,
                });
            } else {
                let c = &mut self.channels[i];
                if rebuilt {
                    c.state = None;
                }
                c.recipe = recipe;
            }
        }
    }

    fn bind(&mut self, world: &World, core: &mut LiveCore) -> Result<()> {
        for channel in &mut self.channels {
            if channel.recipe.is_none() && channel.state.is_none() {
                continue;
            }
            let state = match &mut channel.state {
                Some(state) => state,
                None => channel
                    .state
                    .insert(core.surface_state(&SurfaceId::World(channel.material))?),
            };
            let next = channel
                .recipe
                .as_ref()
                .map_or_else(|| state.source.clone(), materials::coating);
            core.set_coating(world, state, &next)?;
            if channel.recipe.is_none() {
                channel.state = None;
            }
        }
        self.ready = true;
        Ok(())
    }
}

impl Trace {
    pub(crate) fn document_surfaces(&self) -> Vec<(SurfaceId, SurfaceFactors)> {
        let mut items = self.core.surface_factors();
        // 材质池只从原生表末尾分配，重开文档时同世界一起释放。
        if let Some(first) = self.caps.channels.first() {
            items.retain(|(id, _)| !matches!(id,SurfaceId::World(n) if *n>=first.material));
        }
        items
    }

    pub(crate) fn rebind_caps(&mut self) -> Result<()> {
        self.caps.ready = false;
        for c in &mut self.caps.channels {
            c.state = None;
        }
        self.caps.bind(&self.world, &mut self.core)
    }

    /// 返回值仅表示编辑世界需要重放文档级涂层。相机绕转和累积帧只比较快照身份。
    pub fn sync_caps(
        &mut self,
        world: bevy_ecs::world::WorldId,
        caps: &Caps,
        physical: bool,
    ) -> Result<bool> {
        if let Some(b) = &self.bindings {
            ensure!(b.world == world, "截面和光追场景来自不同文档");
        }
        if self.caps.source == *caps && (caps.0.is_empty() || self.caps.physical == physical) {
            if !self.caps.ready {
                self.caps.bind(&self.world, &mut self.core)?;
            }
            return Ok(false);
        }
        if self.caps.refresh(caps, physical) {
            self.caps.bind(&self.world, &mut self.core)?;
            self.core.reset_history();
            return Ok(false);
        }
        let mut w = self.world.clone();
        let layout = self.caps.stage(&mut w, caps, physical)?;
        let rebuilt = self.core.commit(&mut w)?;
        self.world = w;
        self.camera_clips = None;
        self.caps.install(layout, caps, physical, rebuilt);
        self.caps.bind(&self.world, &mut self.core)?;
        self.core.reset_history();
        Ok(rebuilt)
    }
}
