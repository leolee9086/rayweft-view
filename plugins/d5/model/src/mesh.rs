//! D5Mesh v9/v10/v11 二进制读取。只解释用户自有读取器已映射的字段，不猜测未映射内容。
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;

/// 受保护官方素材库载荷的版本标记。
const PROTECTED_MARKER: u32 = 0x206c_6c41;
const MAX_ITEMS: u32 = 100_000;
const MAX_STRING: u32 = 1_048_576;
/// 旧版交错顶点：position.xyz、uv.xy、normal.xyz。
const LEGACY_STRIDE: usize = 8;

pub(crate) struct Descriptor {
    pub key: String,
    pub material: String,
    /// 旧版 v9 描述项携带的网格名；v10/v11 为空。
    pub mesh_name: String,
    pub group: Option<usize>,
    /// 列主序，D5 的 Z 上空间。
    pub transform: [f32; 16],
}

pub(crate) struct Group {
    pub key: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

impl Group {
    fn triangles(&self) -> u64 {
        (self.indices.len() / 3) as u64
    }
}

pub(crate) struct Mesh {
    pub descriptors: Vec<Descriptor>,
    pub groups: Vec<Group>,
    pub warnings: Vec<String>,
}

/// 读取一个 D5Mesh 载荷。
pub(crate) fn parse(bytes: &[u8]) -> Result<Mesh> {
    let mut reader = Reader::new(bytes);
    let version = reader.u32("版本")?;
    if version == PROTECTED_MARKER {
        bail!("D5Mesh 使用受保护的官方素材库载荷，仅报告不解码");
    }
    ensure!(
        matches!(version, 9..=11),
        "D5Mesh 版本 {version} 尚未映射；当前支持 9、10、11"
    );
    if version == 11 {
        parse_separated(&mut reader, version)
    } else {
        parse_interleaved(&mut reader, version)
    }
}

/// v11：元数据 UTF-16、描述项（材质名与 16 浮点矩阵）在前，分组几何在后。
fn parse_separated(reader: &mut Reader<'_>, version: u32) -> Result<Mesh> {
    let metadata = reader.utf16("元数据")?;
    let declared = declared_triangles(&metadata)?;
    let mut warnings = Vec::new();
    let reserved = reader.u32("保留字段")?;
    if reserved != 0 {
        warnings.push(format!("头部保留字段为 {reserved}，预期 0"));
    }
    let descriptor_count = reader.bounded("描述项")?;
    let mut descriptors = Vec::with_capacity(descriptor_count);
    for _ in 0..descriptor_count {
        let key = reader.utf16("描述项键")?;
        let material = reader.utf16("描述项材质")?;
        let transform = reader.matrix("描述项变换")?;
        descriptors.push(Descriptor {
            key,
            material,
            mesh_name: String::new(),
            group: None,
            transform,
        });
    }
    let group_count = reader.bounded("几何组")?;
    let mut groups = Vec::with_capacity(group_count);
    for index in 0..group_count {
        let key = reader.utf16("几何组键")?;
        let positions = reader.counted_f32("几何组位置")?;
        let normals = reader.counted_f32("几何组法线")?;
        let uvs = reader.counted_f32("几何组 UV")?;
        let extra = reader.counted_f32("几何组附加属性")?;
        let indices = reader.counted_u32("几何组索引")?;
        if !extra.is_empty() {
            warnings.push(format!(
                "几何组 {index} 携带 {} 个未映射的附加浮点，未使用",
                extra.len()
            ));
        }
        groups.push(build_group(key, positions, normals, uvs, indices, index)?);
    }
    link_descriptors(&mut descriptors, &groups, version, &mut warnings);
    finish(reader, declared, descriptors, groups, warnings)
}

/// v9/v10：分组交错顶点在前，描述项在后。
fn parse_interleaved(reader: &mut Reader<'_>, version: u32) -> Result<Mesh> {
    let metadata = reader.utf8("元数据")?;
    let declared = declared_triangles(&metadata)?;
    let mut warnings = Vec::new();
    let group_count = reader.bounded("几何组")?;
    let mut groups = Vec::with_capacity(group_count);
    for index in 0..group_count {
        let key = reader.utf8("几何组键")?;
        let vertices = reader.u32("几何组顶点数")? as usize;
        let floats = vertices
            .checked_mul(LEGACY_STRIDE)
            .context("几何组顶点浮点数溢出")?;
        let raw = reader.f32s(floats, "几何组交错顶点")?;
        let mut positions = Vec::with_capacity(vertices);
        let mut normals = Vec::with_capacity(vertices);
        let mut uv = Vec::with_capacity(vertices);
        for vertex in raw.as_chunks::<LEGACY_STRIDE>().0 {
            positions.push([vertex[0], vertex[1], vertex[2]]);
            uv.push([vertex[3], vertex[4]]);
            normals.push([vertex[5], vertex[6], vertex[7]]);
        }
        let indices = reader.counted_u32("几何组索引")?;
        validate(&positions, &normals, &uv, &indices, index)?;
        groups.push(Group {
            key,
            positions,
            normals,
            uv,
            indices,
        });
    }
    let mut descriptors = Vec::new();
    if reader.remaining() > 0 {
        let count = reader.bounded("实例描述项")?;
        let first_by_key = first_group_by_key(&groups);
        for index in 0..count {
            let key = reader.utf8("描述项键")?;
            let trailing = reader.utf8("描述项名称")?;
            let (group, material, mesh_name, transform) = if version == 9 {
                let group = (index < groups.len()).then_some(index);
                let material = match group {
                    Some(group) => groups[group].key.clone(),
                    None => trailing.clone(),
                };
                (group, material, trailing, reader.matrix("描述项变换")?)
            } else {
                let transform = legacy_trs(&reader.f32s(9, "描述项变换")?)?;
                let group = first_by_key.get(key.as_str()).copied();
                (group, trailing, String::new(), transform)
            };
            descriptors.push(Descriptor {
                key,
                material,
                mesh_name,
                group,
                transform,
            });
        }
        if version == 9 && descriptors.len() != groups.len() {
            warnings.push(format!(
                "版本 9 有 {} 个描述项与 {} 个几何组不一致",
                descriptors.len(),
                groups.len()
            ));
        }
        if version == 10 && reader.remaining() >= 4 {
            let terminal = reader.u32("终止字段")?;
            if terminal != 0 {
                warnings.push(format!("版本 10 终止字段为 {terminal}，预期 0"));
            }
        }
        link_descriptors(&mut descriptors, &groups, version, &mut warnings);
    }
    finish(reader, declared, descriptors, groups, warnings)
}

fn first_group_by_key(groups: &[Group]) -> HashMap<&str, usize> {
    let mut map = HashMap::with_capacity(groups.len());
    for (index, group) in groups.iter().enumerate() {
        map.entry(group.key.as_str()).or_insert(index);
    }
    map
}

fn build_group(
    key: String,
    positions: Vec<f32>,
    normals: Vec<f32>,
    uvs: Vec<f32>,
    indices: Vec<u32>,
    index: usize,
) -> Result<Group> {
    ensure!(
        positions.len().is_multiple_of(3),
        "几何组 {index} 的位置浮点数不能被 3 整除"
    );
    ensure!(
        normals.len() == positions.len(),
        "几何组 {index} 的法线数量与位置不一致"
    );
    ensure!(
        uvs.len() == positions.len() / 3 * 2,
        "几何组 {index} 的 UV 数量与位置不一致"
    );
    let positions = positions.as_chunks::<3>().0.to_vec();
    let normals = normals.as_chunks::<3>().0.to_vec();
    let uv = uvs.as_chunks::<2>().0.to_vec();
    validate(&positions, &normals, &uv, &indices, index)?;
    Ok(Group {
        key,
        positions,
        normals,
        uv,
        indices,
    })
}

fn validate(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uv: &[[f32; 2]],
    indices: &[u32],
    index: usize,
) -> Result<()> {
    ensure!(
        positions.len() == normals.len() && positions.len() == uv.len(),
        "几何组 {index} 的顶点属性数量不一致"
    );
    ensure!(
        indices.len().is_multiple_of(3),
        "几何组 {index} 的索引数量不能被 3 整除"
    );
    for (slot, value) in indices.iter().enumerate() {
        ensure!(
            (*value as usize) < positions.len(),
            "几何组 {index} 的索引 #{slot} 值 {value} 超出顶点数 {}",
            positions.len()
        );
    }
    Ok(())
}

/// 描述项按几何组键关联几何组：同名键全部指向第一个匹配组；按组一遍统计实例。
fn link_descriptors(
    descriptors: &mut [Descriptor],
    groups: &[Group],
    version: u32,
    warnings: &mut Vec<String>,
) {
    if version != 9 {
        let first_by_key = first_group_by_key(groups);
        for descriptor in descriptors.iter_mut() {
            if descriptor.group.is_none() {
                descriptor.group = first_by_key.get(descriptor.key.as_str()).copied();
            }
        }
    }
    let mut instanced = vec![false; groups.len()];
    for (index, descriptor) in descriptors.iter().enumerate() {
        match descriptor.group {
            Some(group) if group < groups.len() => instanced[group] = true,
            _ => warnings.push(format!(
                "描述项 {index} 的键 {} 没有对应几何组",
                descriptor.key
            )),
        }
    }
    for (index, group) in groups.iter().enumerate() {
        if !instanced[index] {
            warnings.push(format!("几何组 {index}（{}）没有描述项", group.key));
        }
    }
}

fn finish(
    reader: &Reader<'_>,
    declared: Option<u64>,
    descriptors: Vec<Descriptor>,
    groups: Vec<Group>,
    mut warnings: Vec<String>,
) -> Result<Mesh> {
    if reader.remaining() != 0 {
        warnings.push(format!("{} 字节尾随数据未解析", reader.remaining()));
    }
    let mut mesh = Mesh {
        descriptors,
        groups,
        warnings,
    };
    let rendered = mesh.rendered_triangles();
    if let Some(declared) = declared
        && declared != rendered
    {
        mesh.warnings.push(format!(
            "元数据声明 {declared} 个三角面，几何实例合计 {rendered}"
        ));
    }
    Ok(mesh)
}

impl Mesh {
    /// 计入共享实例后的三角面总数：没有描述项的几何组仍按一次实例计算。
    pub(crate) fn rendered_triangles(&self) -> u64 {
        let mut instances = vec![0u64; self.groups.len()];
        for descriptor in &self.descriptors {
            if let Some(group) = descriptor.group
                && group < instances.len()
            {
                instances[group] += 1;
            }
        }
        self.groups
            .iter()
            .enumerate()
            .map(|(index, group)| group.triangles() * instances[index].max(1))
            .sum()
    }
}

fn declared_triangles(metadata: &str) -> Result<Option<u64>> {
    let value: serde_json::Value =
        serde_json::from_str(metadata).context("D5Mesh 元数据 JSON 无效")?;
    let count = value
        .get("triangleCount")
        .and_then(serde_json::Value::as_f64);
    Ok(count
        .filter(|value| value.is_finite() && value.fract() == 0.0 && *value >= 0.0)
        .map(|value| value as u64))
}

/// Unreal 的 Pitch/Yaw/Roll（度）+ 平移 + 缩放，转成列主序矩阵。
pub(crate) fn legacy_trs(values: &[f32]) -> Result<[f32; 16]> {
    ensure!(
        values.len() == 9,
        "旧版变换有 {} 个值，预期 9",
        values.len()
    );
    let (tx, ty, tz) = (values[0], values[1], values[2]);
    let (pitch, yaw, roll) = (
        values[3].to_radians(),
        values[4].to_radians(),
        values[5].to_radians(),
    );
    let (sx, sy, sz) = (values[6], values[7], values[8]);
    let (sp, cp) = pitch.sin_cos();
    let (syaw, cyaw) = yaw.sin_cos();
    let (sr, cr) = roll.sin_cos();
    Ok([
        cp * cyaw * sx,
        cp * syaw * sx,
        sp * sx,
        0.0,
        (sr * sp * cyaw - cr * syaw) * sy,
        (sr * sp * syaw + cr * cyaw) * sy,
        -sr * cp * sy,
        0.0,
        -(cr * sp * cyaw + sr * syaw) * sz,
        (cyaw * sr - cr * sp * syaw) * sz,
        cr * cp * sz,
        0.0,
        tx,
        ty,
        tz,
        1.0,
    ])
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn take(&mut self, count: usize, label: &str) -> Result<&'a [u8]> {
        ensure!(
            count <= self.remaining(),
            "读取{label}需要 {count} 字节，当前位置只剩 {} 字节 (offset 0x{:x})",
            self.remaining(),
            self.offset
        );
        let start = self.offset;
        self.offset += count;
        Ok(&self.bytes[start..self.offset])
    }

    fn u32(&mut self, label: &str) -> Result<u32> {
        let bytes = self.take(4, label)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn bounded(&mut self, label: &str) -> Result<usize> {
        let value = self.u32(label)?;
        ensure!(
            value <= MAX_ITEMS,
            "{label}数量 {value} 超过上限 {MAX_ITEMS}"
        );
        Ok(value as usize)
    }

    fn utf8(&mut self, label: &str) -> Result<String> {
        let length = self.u32(label)?;
        ensure!(
            length <= MAX_STRING,
            "{label}的 UTF-8 长度 {length} 超过上限 {MAX_STRING}"
        );
        let bytes = self.take(length as usize, label)?;
        Ok(std::str::from_utf8(bytes)
            .with_context(|| format!("{label}不是有效 UTF-8"))?
            .to_owned())
    }

    fn utf16(&mut self, label: &str) -> Result<String> {
        let length = self.u32(label)?;
        ensure!(
            length <= MAX_STRING,
            "{label}的 UTF-16 长度 {length} 超过上限 {MAX_STRING}"
        );
        let bytes = self.take(length as usize * 2, label)?;
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        String::from_utf16(&units).with_context(|| format!("{label}不是有效 UTF-16"))
    }

    fn f32s(&mut self, count: usize, label: &str) -> Result<Vec<f32>> {
        let bytes = self.take(count.checked_mul(4).context("浮点数量溢出")?, label)?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect())
    }

    fn counted_f32(&mut self, label: &str) -> Result<Vec<f32>> {
        let count = self.u32(label)? as usize;
        self.f32s(count, label)
    }

    fn counted_u32(&mut self, label: &str) -> Result<Vec<u32>> {
        let count = self.u32(label)? as usize;
        let bytes = self.take(count.checked_mul(4).context("索引数量溢出")?, label)?;
        Ok(bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect())
    }

    fn matrix(&mut self, label: &str) -> Result<[f32; 16]> {
        let values = self.f32s(16, label)?;
        let mut matrix = [0.0; 16];
        matrix.copy_from_slice(&values);
        Ok(matrix)
    }
}
