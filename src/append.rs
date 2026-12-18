//! 组合已解码的资产。所有可能失败的检查和预览准备均在改动目标 World 之前完成。
use crate::{
    archive::Contents,
    materials::Names,
    mesh_library::{Libraries, MeshRef},
    native::{Label, Palette},
    scene::{Document, Geometry, Node, Primitive},
};
use anyhow::{Context, Result, ensure};
use bevy_ecs::prelude::{Entity, Resource};
use std::{collections::HashMap, sync::Arc};

#[derive(Resource)]
pub(crate) struct MaterialCount(pub usize);

impl Document {
    /// 输入是导入器刚刚交付的文档。保留当前世界的资源、选择、撤销栈和所有旧句柄。
    /// 局部编号只在该来源内有效，网格引用与材质需要同时调整。
    pub fn append(&mut self, mut src: Document) -> Result<HashMap<Entity, Entity>> {
        let world = &mut self.world;
        ensure!(
            self.render_asset.is_none() && src.render_asset.is_none(),
            "蒙皮模型暂不支持组合，请用打开新文件"
        );
        let base = world
            .get_resource::<MaterialCount>()
            .context("当前模型没有独立材质表")?
            .0;
        let count = src
            .world
            .get_resource::<MaterialCount>()
            .context("新模型没有独立材质表")?
            .0;
        let end = base.checked_add(count).context("材质数量溢出")?;
        u32::try_from(end)?;
        let next = self
            .images
            .keys()
            .max()
            .map_or(Some(0), |i| i.checked_add(1))
            .context("贴图编号溢出")?;
        let image_ids: HashMap<_, _> = src
            .images
            .keys()
            .copied()
            .enumerate()
            .map(|(n, id)| (id, next + n))
            .collect();
        u32::try_from(next + image_ids.len())?;
        let image = |i: usize| image_ids.get(&i).copied().context("新模型引用了缺失的贴图");
        let material = |i: usize| -> Result<usize> {
            ensure!(i < count, "新模型材质越界");
            Ok(base + i)
        };
        let library_base = world.get_resource::<Libraries>().map_or(0, |l| l.0.len());
        let mut libraries = src.world.remove_resource::<Libraries>().unwrap_or_default();
        for lib in &mut libraries.0 {
            let lib = Arc::get_mut(lib).context("请在建立渲染快照之前追加模型")?;
            lib.material_base = material(lib.material_base)?;
        }
        let mut palette = src.world.remove_resource::<Palette>().unwrap_or_default();
        let mut native = Vec::new();
        for (i, mut m) in std::mem::take(Arc::make_mut(&mut palette.0)) {
            m.image = m.image.map(image).transpose()?;
            native.push((material(i)?, m));
        }
        let mut originals=src.world.remove_resource::<crate::materials::Originals>().unwrap_or_default();
        let originals=std::mem::take(&mut originals.0).into_iter().map(|(id,r)|Ok((material(id)?,r))).collect::<Result<Vec<_>>>()?;
        let mut contents = src.world.remove_resource::<Contents>();
        if let Some(c) = &mut contents {
            for (i, _, _) in &mut c.items {
                *i = material(*i)?;
            }
        }
        let names = src.world.remove_resource::<Names>().unwrap_or_default();
        let mut nodes = Vec::new();
        let mut indices = HashMap::new();
        for (id, n, label, mesh) in src
            .world
            .query::<(Entity, &Node, Option<&Label>, Option<&MeshRef>)>()
            .iter(&src.world)
        {
            let mut mesh = mesh.copied();
            if let Some(m) = &mut mesh {
                ensure!(m.library < libraries.0.len(), "无效的实例网格库");
                m.library += library_base;
            }
            indices.insert(id, nodes.len());
            nodes.push((
                id,
                Node {
                    source_index: n.source_index,
                    local: n.local,
                    global: n.global,
                    parent: n.parent,
                },
                Label(label.map(|l| l.0.clone()).unwrap_or_default()),
                mesh,
            ));
        }
        ensure!(
            nodes
                .iter()
                .all(|(_, n, _, _)| n.parent.is_none_or(|e| indices.contains_key(&e))),
            "追加的模型缺少父节点"
        );
        // 先收回源世界持有的所有 Arc，再按唯一网格改写一次。正常导入无需复制顶点数组。
        let mut unique = HashMap::new();
        let mut parts = HashMap::new();
        for (id, ..) in &nodes {
            if let Some(g) = src.world.entity_mut(*id).take::<Geometry>() {
                let key = Arc::as_ptr(&g.0) as *const Primitive;
                unique.entry(key).or_insert(g);
                parts.insert(*id, key);
            }
        }
        for g in unique.values_mut() {
            for p in Arc::make_mut(&mut g.0) {
                p.image = p.image.map(image).transpose()?;
                p.material = Some(material(p.material.context("缺失文档材质编号")?)?);
            }
        }
        // 以下只发布已检查的数据。先分配句柄，父节点不必出现在子节点之前。
        let ids: HashMap<_, _> = indices
            .into_keys()
            .map(|id| (id, world.spawn_empty().id()))
            .collect();
        for (id, mut n, label, mesh) in nodes {
            n.parent = n.parent.map(|p| ids[&p]);
            let mut e = world.entity_mut(ids[&id]);
            e.insert((n, label));
            if let Some(k) = parts.get(&id) {
                e.insert(unique[k].clone());
            }
            if let Some(mesh) = mesh {
                e.insert(mesh);
            }
        }
        world.insert_resource(MaterialCount(end));
        world.get_resource_or_init::<crate::materials::Originals>().0.extend(originals);
        world
            .get_resource_or_init::<Names>()
            .0
            .extend(names.0.into_iter().map(|(i, n)| (base + i, n)));
        world
            .get_resource_or_init::<Libraries>()
            .0
            .extend(libraries.0);
        if !native.is_empty() {
            Arc::make_mut(&mut world.get_resource_or_init::<Palette>().0).extend(native);
        }
        if let Some(c) = contents {
            if let Some(mut old) = world.get_resource_mut::<Contents>() {
                old.items.extend(c.items);
            } else {
                world.insert_resource(c);
            }
        }
        self.images
            .extend(src.images.into_iter().map(|(id, t)| (image_ids[&id], t)));
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;
    use serde_json::json;
    fn glb() -> Result<Document> {
        let bytes = bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]).to_vec();
        let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":36}],"bufferViews":[{"buffer":0,"byteLength":36}],
"accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"nodes":[{"mesh":0,"children":[1]},{"mesh":0}],"scenes":[{"nodes":[0]}]});
        Document::parse(&crate::fbx::pack(desc, bytes)?)
    }
    fn native() -> Result<Document> {
        let h = serde_json::to_vec(
            &json!({"nodes":[{"name":"native","matrix":Mat4::IDENTITY.to_cols_array(),"mesh":0}],"materials":[{"name":"white","double":true,"color":[1,1,1,1]}],"images":0,"meshes":1}),
        )?;
        let mut data = b"RWAS0001".to_vec();
        data.extend((h.len() as u64).to_le_bytes());
        data.extend(h);
        data.extend(bytemuck::cast_slice::<u32, u8>(&[1, 0, 3, 3]));
        data.extend(bytemuck::cast_slice::<f32, u8>(&[
            0., 0., 0., 1., 0., 0., 0., 1., 0.,
        ]));
        data.extend([0u8; 60]);
        data.extend(bytemuck::cast_slice::<u32, u8>(&[0, 1, 2]));
        crate::native::from_parts(&data, vec![])
    }
    #[test]
    fn save_without_renderer_preserves_mixed_materials() -> Result<()> {
        use crate::{
            archive::{Contents, Usd},
            import::ModelFormat,
        };
        let mut bin =
            bytemuck::cast_slice::<f32, u8>(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]).to_vec();
        let mut png = std::io::Cursor::new(Vec::new());
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 28, 57, 255]));
        image.write_to(&mut png, image::ImageFormat::Png)?;
        bin.extend(png.into_inner());
        let desc = json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":bin.len()-36}],
            "images":[{"bufferView":1,"mimeType":"image/png"}],"textures":[{"source":0}],
            "materials":[{"name":"玻璃样板","doubleSided":true,"emissiveFactor":[0.2,0.5,1.0],"emissiveTexture":{"index":0},
                "pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0.25,"roughnessFactor":0.7}}],
            "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],"nodes":[{"mesh":0}],"scenes":[{"nodes":[0]}]});
        let mut doc = Document::parse(&crate::fbx::pack(desc, bin)?)?;
        doc.append(native()?)?;
        doc.append(glb()?)?;
        assert!(!doc.world.contains_resource::<crate::materials::Layer>());
        let dir = tempfile::tempdir()?;
        for i in 0..2 {
            let path = dir.path().join(format!("无光追-{i}.usdc"));
            doc.export_snapshot(None)?.save(&path)?;
            doc = Usd.open(&path)?;
            let looks = &doc.world.resource::<Contents>().items;
            assert_eq!(looks.len(), 3);
            let r = &looks.iter().find(|(_, n, _)| n == "玻璃样板").unwrap().2;
            assert_eq!(r.settings.emission, [0.2, 0.5, 1.]);
            assert_eq!(r.settings.intensity, 1.);
            assert_eq!(r.settings.metal, 0.25);
            assert_eq!(r.settings.rough, 0.7);
            assert!(r.settings.double);
            assert_eq!(r.maps[0].as_deref(), Some(&image));
            assert_eq!(r.maps[4], r.maps[0]);
            assert!(
                looks
                    .iter()
                    .any(|(_, n, r)| n == "white" && r.settings.rough == 0.8)
            );
            assert_eq!(doc.extract()?.transforms.len(), 4);
        }
        Ok(())
    }
    #[test]
    fn mixed_assets_preserve_defaults_and_instances() -> Result<()> {
        let mut doc = glb()?;
        let world = doc.world.id();
        let old = doc.extract()?.entities[0];
        doc.append(native()?)?;
        let ids = doc.append(glb()?)?;
        doc.append(native()?)?;
        assert_eq!(world, doc.world.id());
        assert_eq!(
            doc.world.get::<Geometry>(old).unwrap().0[0].material,
            Some(0)
        );
        let child = *ids
            .values()
            .find(|&&e| doc.world.get::<Node>(e).unwrap().parent.is_some())
            .unwrap();
        let parent = doc.world.get::<Node>(child).unwrap().parent.unwrap();
        let g = &doc.world.get::<Geometry>(child).unwrap().0;
        assert!(Arc::ptr_eq(
            g,
            &doc.world.get::<Geometry>(parent).unwrap().0
        ));
        assert_eq!(g[0].material, Some(2));
        let s = doc.native_snapshot().unwrap();
        assert_eq!(s.instances.len(), 6);
        assert_eq!(s.materials.keys().copied().collect::<Vec<_>>(), [1, 3]);
        assert_eq!(s.libraries.0[1].material_base, 2);
        let mut target = threert_render::world::World::default();
        crate::trace::populate(&mut target, &s)?;
        assert_eq!(target.objects.len(), 6);
        let mut bad = glb()?;
        bad.world.resource_mut::<MaterialCount>().0 = 0;
        assert!(doc.append(bad).is_err());
        assert_eq!(doc.extract()?.triangles, 6);
        Ok(())
    }
}
