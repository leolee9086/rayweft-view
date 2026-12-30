"""Bistro44 controlled physical benchmark rendered with Blender 5.2 Cycles (background CLI only).

Scope: writes only to the requested --output directory (a new directory) and never modifies the GLB.
Controlled configuration matches rayweft `--uniform-sky 0.05` (constant RGB 0.05, no directional light),
8 path bounces, linear 32-bit EXR without denoising.  The glTF camera eye/target are given in glTF
+Y-up coordinates and converted to Blender +Z-up by (x, y, z) -> (x, -z, y).

Usage:
  blender --background --factory-startup --disable-autoexec --python-exit-code 1 -P tools/indoor-cycles.py -- \
    --glb target/bistro44/bistro44.glb --output target/indoor163/cycles/128spp \
    --eye -12.44308 2.45917 11.47251 --target -11.48802 2.38949 11.18442 \
    --vertical-fov 45 --width 960 --height 505 --samples 128 --seed 24301 \
    --uniform-sky 0.05 --bounces 8 --device OPTIX \
    --reference target/indoor163/uniformRef/sample-mean.exr
"""
import argparse
import hashlib
import json
import math
import struct
import sys
import time
from pathlib import Path

import bpy
import numpy as np
from mathutils import Vector


def log(*parts):
    print("[indoor-cycles]", *parts, flush=True)


def read_glb_json(path):
    with open(path, "rb") as f:
        magic, version, total = struct.unpack("<4sII", f.read(12))
        if magic != b"glTF" or version != 2:
            raise ValueError("not a glTF 2.0 binary")
        length, ctype = struct.unpack("<I4s", f.read(8))
        if ctype != b"JSON":
            raise ValueError("first GLB chunk is not JSON")
        return json.loads(f.read(length))


def gltf_to_blender(p):
    # glTF +Y up, +Z toward viewer -> Blender +Z up, -Y forward.
    return Vector((p[0], -p[2], p[1]))


def upstream_images(sock, depth=4):
    out = []
    seen = set()

    def walk(s, d):
        if d < 0 or not s.is_linked:
            return
        node = s.links[0].from_node
        if node.name in seen:
            return
        seen.add(node.name)
        if node.type == "TEX_IMAGE" and node.image is not None:
            out.append((node.image.name, node.image.colorspace_settings.name, list(node.image.size)))
        for inp in node.inputs:
            for link in inp.links:
                walk(link.from_socket, d - 1)

    walk(sock, depth)
    return out


def summ(sock):
    d = {"linked": bool(sock.is_linked)}
    if not sock.is_linked:
        v = sock.default_value
        try:
            d["value"] = [round(float(x), 6) for x in v]
        except TypeError:
            d["value"] = round(float(v), 6)
        return d
    link = sock.links[0]
    node = link.from_node
    d["node"] = node.type
    if node.type == "MATH":
        d["op"] = node.operation
        vals = []
        for i in node.inputs[:2]:
            if i.is_linked:
                src = i.links[0].from_node
                vals.append("<-" + src.type + ":" + i.links[0].from_socket.name)
            else:
                vals.append(round(float(i.default_value), 6))
        d["inputs"] = vals
    elif node.type in ("MIX", "MIX_RGB"):
        d["blend"] = node.blend_type
        d["data_type"] = getattr(node, "data_type", "RGBA")
        fac = node.inputs[0]
        d["factor"] = round(float(fac.default_value), 6) if not fac.is_linked else "linked"
        if node.type == "MIX":
            for i in (6, 7):
                if not node.inputs[i].is_linked:
                    d.setdefault("colors", []).append([round(float(x), 6) for x in node.inputs[i].default_value])
        else:
            if not node.inputs[2].is_linked:
                d["colors"] = [[round(float(x), 6) for x in node.inputs[2].default_value]]
    elif node.type == "TEX_IMAGE":
        d["image"] = node.image.name if node.image else None
    d["images"] = [{"name": n, "colorspace": c, "size": s} for n, c, s in upstream_images(sock)]
    return d


def close(a, b, tol=1e-4):
    if isinstance(a, (list, tuple)):
        return len(a) == len(b) and all(abs(float(x) - float(y)) <= tol for x, y in zip(a, b))
    return abs(float(a) - float(b)) <= tol


def patch_blend_cutoff(mat, cutoff=0.5):
    tree = mat.node_tree
    bsdf = next((n for n in tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
    if bsdf is None:
        return False
    alpha = bsdf.inputs["Alpha"]
    prev = None
    if alpha.is_linked:
        src = alpha.links[0].from_socket
        tree.links.remove(alpha.links[0])
    else:
        src = None
        prev = float(alpha.default_value)
    node = tree.nodes.new("ShaderNodeMath")
    node.name = "rayweft_blend_cutoff"
    node.label = "rayweft BLEND -> alpha cutout 0.5"
    node.operation = "GREATER_THAN"
    node.inputs[1].default_value = cutoff
    if src is not None:
        tree.links.new(src, node.inputs[0])
    else:
        node.inputs[0].default_value = prev
    tree.links.new(node.outputs[0], alpha)
    return True


def verify_materials(gltf, mats_by_name):
    records = []
    issues = []
    counts = {
        "total": 0, "principled_found": 0, "ior_match": 0, "spec_level_match": 0,
        "spec_tint_match": 0, "transmission_match": 0, "emission_match": 0,
        "base_color_match": 0, "metallic_roughness_match": 0, "normal_link_match": 0,
        "blend_patched": 0, "mask_nodes_present": 0,
    }
    for idx, gm in enumerate(gltf["materials"]):
        counts["total"] += 1
        name = gm.get("name") or ("Material_" + str(idx))
        mat = mats_by_name.get(name)
        rec = {"index": idx, "name": name, "found": mat is not None}
        if mat is None:
            issues.append(name + ": missing Blender material")
            records.append(rec)
            continue
        tree = mat.node_tree
        bsdf = next((n for n in tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
        if bsdf is None:
            issues.append(name + ": no Principled BSDF")
            records.append(rec)
            continue
        counts["principled_found"] += 1
        pbr = gm.get("pbrMetallicRoughness", {})
        ext = gm.get("extensions", {})
        ior = ext.get("KHR_materials_ior", {}).get("ior", 1.5)
        spec = ext.get("KHR_materials_specular")
        trans = ext.get("KHR_materials_transmission", {}).get("transmissionFactor", 0.0)
        rec.update({
            "ior_expected": ior,
            "ior_node": round(float(bsdf.inputs["IOR"].default_value), 6),
            "specular_extension": spec is not None,
            "specular_factor": None if spec is None else spec.get("specularFactor", 1.0),
            "specular_color_factor": None if spec is None else spec.get("specularColorFactor", [1, 1, 1]),
            "specular_texture": None if spec is None or "specularTexture" not in spec else spec["specularTexture"].get("index"),
            "specular_color_texture": None if spec is None or "specularColorTexture" not in spec else spec["specularColorTexture"].get("index"),
            "transmission_factor": trans,
            "emissive_factor": gm.get("emissiveFactor", [0, 0, 0]),
            "emissive_texture": None if "emissiveTexture" not in gm else gm["emissiveTexture"].get("index"),
            "base_color_factor": pbr.get("baseColorFactor", [1, 1, 1, 1]),
            "metallic_factor": pbr.get("metallicFactor", 1.0),
            "roughness_factor": pbr.get("roughnessFactor", 1.0),
            "alpha_mode": gm.get("alphaMode", "OPAQUE"),
            "alpha_cutoff": gm.get("alphaCutoff", 0.5),
            "double_sided": bool(gm.get("doubleSided", False)),
            "has_base_color_texture": "baseColorTexture" in pbr,
            "has_metallic_roughness_texture": "metallicRoughnessTexture" in pbr,
            "has_normal_texture": "normalTexture" in gm,
        })
        rec["nodes"] = {
            "specular_ior_level": summ(bsdf.inputs["Specular IOR Level"]),
            "specular_tint": summ(bsdf.inputs["Specular Tint"]),
            "transmission_weight": summ(bsdf.inputs["Transmission Weight"]),
            "emission_color": summ(bsdf.inputs["Emission Color"]),
            "emission_strength": summ(bsdf.inputs["Emission Strength"]),
            "base_color": summ(bsdf.inputs["Base Color"]),
            "alpha": summ(bsdf.inputs["Alpha"]),
            "metallic": summ(bsdf.inputs["Metallic"]),
            "roughness": summ(bsdf.inputs["Roughness"]),
            "normal": summ(bsdf.inputs["Normal"]),
        }
        # IOR
        if close(bsdf.inputs["IOR"].default_value, ior, 1e-3):
            counts["ior_match"] += 1
        else:
            issues.append(name + ": IOR " + str(bsdf.inputs["IOR"].default_value) + " != " + str(ior))
        # Specular IOR Level = 0.5 * specularFactor * alpha(tex)
        lvl = bsdf.inputs["Specular IOR Level"]
        exp_level = 0.5 * (1.0 if spec is None else spec.get("specularFactor", 1.0))
        ok_level = False
        if spec is not None and "specularTexture" in spec:
            if lvl.is_linked and lvl.links[0].from_node.type == "MATH":
                n = lvl.links[0].from_node
                vals = [i.default_value for i in n.inputs[:2] if not i.is_linked]
                ok_level = n.operation == "MULTIPLY" and any(close(v, exp_level) for v in vals)
        else:
            ok_level = (not lvl.is_linked) and close(lvl.default_value, exp_level)
        counts["spec_level_match"] += int(ok_level)
        if not ok_level:
            issues.append(name + ": Specular IOR Level chain unexpected")
        # Specular Tint = specularColorFactor * sRGB(specularColorTexture)
        tint = bsdf.inputs["Specular Tint"]
        exp_tint = [1, 1, 1] if spec is None else list(spec.get("specularColorFactor", [1, 1, 1]))
        ok_tint = False
        if spec is not None and "specularColorTexture" in spec:
            if tint.is_linked and tint.links[0].from_node.type == "MIX":
                n = tint.links[0].from_node
                b = n.inputs[7].default_value
                ok_tint = n.blend_type == "MULTIPLY" and close(list(b)[:3], exp_tint, 1e-4) and any(cs == "sRGB" for _, cs, _ in upstream_images(tint))
            elif tint.is_linked and tint.links[0].from_node.type == "TEX_IMAGE":
                ok_tint = close(exp_tint, [1, 1, 1], 1e-4) and any(cs == "sRGB" for _, cs, _ in upstream_images(tint))
        else:
            ok_tint = (not tint.is_linked) and close(list(tint.default_value)[:3], exp_tint, 1e-4)
        counts["spec_tint_match"] += int(ok_tint)
        if not ok_tint:
            issues.append(name + ": Specular Tint chain unexpected")
        # Transmission
        tw = bsdf.inputs["Transmission Weight"]
        ok_tr = (not tw.is_linked and close(tw.default_value, trans, 1e-5)) if "transmissionTexture" not in ext.get("KHR_materials_transmission", {}) else tw.is_linked
        counts["transmission_match"] += int(ok_tr)
        if not ok_tr:
            issues.append(name + ": Transmission Weight unexpected")
        # Emission: effective factor = strength * color factor (grayscale factors are folded into strength by the importer).
        es = float(bsdf.inputs["Emission Strength"].default_value)
        ec = bsdf.inputs["Emission Color"]
        eff = [1.0, 1.0, 1.0]
        if ec.is_linked:
            n = ec.links[0].from_node
            if n.type == "MIX":
                eff = list(n.inputs[7].default_value)[:3]
            elif n.type == "TEX_IMAGE":
                eff = [1.0, 1.0, 1.0]
        else:
            eff = list(ec.default_value)[:3]
        eff = [float(x) * es for x in eff]
        exp_e = list(gm.get("emissiveFactor", [0, 0, 0]))
        ok_e = close(eff, exp_e, 1e-3)
        counts["emission_match"] += int(ok_e)
        if not ok_e:
            issues.append(name + ": emission effective " + str(eff) + " != " + str(exp_e))
        # Base color factor
        bc = bsdf.inputs["Base Color"]
        exp_bc = list(pbr.get("baseColorFactor", [1, 1, 1, 1]))[:3]
        if bc.is_linked and bc.links[0].from_node.type == "MIX":
            ok_bc = close(list(bc.links[0].from_node.inputs[7].default_value)[:3], exp_bc, 1e-4)
        elif bc.is_linked and bc.links[0].from_node.type == "TEX_IMAGE":
            ok_bc = close(exp_bc, [1, 1, 1], 1e-4)
        elif not bc.is_linked:
            ok_bc = close(list(bc.default_value)[:3], exp_bc, 1e-4)
        else:
            ok_bc = False
        counts["base_color_match"] += int(ok_bc)
        if not ok_bc:
            issues.append(name + ": Base Color factor unexpected")
        # Metallic / roughness factors (only directly checkable without textures)
        ok_mr = True
        if "metallicRoughnessTexture" not in pbr:
            ok_mr = close(bsdf.inputs["Metallic"].default_value, pbr.get("metallicFactor", 1.0), 1e-4) and close(bsdf.inputs["Roughness"].default_value, pbr.get("roughnessFactor", 1.0), 1e-4)
        counts["metallic_roughness_match"] += int(ok_mr)
        if not ok_mr:
            issues.append(name + ": Metallic/Roughness factor unexpected")
        # Normal link
        ok_n = bool(bsdf.inputs["Normal"].is_linked) == bool("normalTexture" in gm)
        counts["normal_link_match"] += int(ok_n)
        if not ok_n:
            issues.append(name + ": Normal link unexpected")
        # Alpha handling
        am = gm.get("alphaMode", "OPAQUE")
        if am == "MASK":
            counts["mask_nodes_present"] += 1
            if not (bsdf.inputs["Alpha"].is_linked and bsdf.inputs["Alpha"].links[0].from_node.type == "MATH"):
                issues.append(name + ": MASK alpha is not a Math chain")
        if am == "BLEND":
            if patch_blend_cutoff(mat, 0.5):
                counts["blend_patched"] += 1
                rec["blend_patched_to_cutoff"] = 0.5
        records.append(rec)
    return records, counts, issues


def load_exr(path):
    img = bpy.data.images.load(str(path), check_existing=False)
    w, h = img.size
    buf = np.empty(w * h * 4, dtype=np.float32)
    img.pixels.foreach_get(buf)
    bpy.data.images.remove(img)
    return buf.reshape(h, w, 4)[..., :3].astype(np.float64)


def exr_stats(arr):
    finite = np.isfinite(arr)
    flat = arr[finite]
    return {
        "size": [int(arr.shape[1]), int(arr.shape[0])],
        "non_finite": int((~finite).sum()),
        "min": float(flat.min()), "max": float(flat.max()), "mean": float(flat.mean()),
        "p50": float(np.percentile(flat, 50)), "p90": float(np.percentile(flat, 90)),
        "p99": float(np.percentile(flat, 99)), "p99_9": float(np.percentile(flat, 99.9)),
        "mean_rgb": [float(x) for x in arr.reshape(-1, 3).mean(0)],
        "fraction_gt_1": float((flat > 1.0).mean()), "fraction_gt_10": float((flat > 10.0).mean()),
        "fraction_lt_0": float((flat < 0.0).mean()),
    }


def compare_arrays(ours, ref):
    o = ours.reshape(-1, 3)
    r = ref.reshape(-1, 3)
    lo = o @ np.array([0.2126, 0.7152, 0.0722])
    lr = r @ np.array([0.2126, 0.7152, 0.0722])
    diff = np.abs(o - r)
    mask = r > 1e-3
    rel = diff[mask] / r[mask]
    lum_diff = np.abs(lo - lr)
    corr = float(np.corrcoef(lo, lr)[0, 1]) if lo.std() > 0 and lr.std() > 0 else None
    ratio = np.where(lr > 1e-4, lo / np.maximum(lr, 1e-12), np.nan)
    ratio_valid = ratio[np.isfinite(ratio) & (ratio > 0)]
    return {
        "ours_mean_rgb": [float(x) for x in o.mean(0)],
        "ref_mean_rgb": [float(x) for x in r.mean(0)],
        "mean_ratio_ours_over_ref": [float(x) for x in (o.mean(0) / np.maximum(r.mean(0), 1e-12))],
        "ours_luma_mean": float(lo.mean()), "ref_luma_mean": float(lr.mean()),
        "luma_mean_ratio": float(lo.mean() / max(lr.mean(), 1e-12)),
        "mae_rgb": float(diff.mean()), "rmse_rgb": float(np.sqrt(((o - r) ** 2).mean())),
        "lum_abs_diff_p50": float(np.percentile(lum_diff, 50)),
        "lum_abs_diff_p90": float(np.percentile(lum_diff, 90)),
        "lum_abs_diff_p99": float(np.percentile(lum_diff, 99)),
        "lum_abs_diff_max": float(lum_diff.max()),
        "rel_abs_diff_mean_ref_gt_1e-3": float(rel.mean()),
        "rel_abs_diff_p50_ref_gt_1e-3": float(np.percentile(rel, 50)),
        "rel_abs_diff_p90_ref_gt_1e-3": float(np.percentile(rel, 90)),
        "pearson_luma": corr,
        "luma_ratio_p10": float(np.percentile(ratio_valid, 10)) if ratio_valid.size else None,
        "luma_ratio_p50": float(np.percentile(ratio_valid, 50)) if ratio_valid.size else None,
        "luma_ratio_p90": float(np.percentile(ratio_valid, 90)) if ratio_valid.size else None,
        "note": "different integrators/samplers; statistical and visual comparison only, not bit-exact",
    }


def configure_device(scene, requested):
    info = {"requested": requested, "devices": []}
    prefs = bpy.context.preferences.addons.get("cycles")
    if prefs is None:
        scene.cycles.device = "CPU"
        info["used"] = "CPU"
        info["reason"] = "cycles addon preferences unavailable"
        return info
    p = prefs.preferences
    order = [requested] + [d for d in ("OPTIX", "CUDA") if d != requested]
    for devtype in order:
        try:
            p.compute_device_type = devtype
            p.get_devices()
        except Exception as exc:
            info["devices"].append({"error": str(exc), "type": devtype})
            continue
        gpus = [d for d in p.devices if d.type == devtype]
        info["devices"].append({"type": devtype, "count": len(gpus), "names": [d.name for d in gpus]})
        if gpus:
            for d in p.devices:
                d.use = (d.type == devtype)
            scene.cycles.device = "GPU"
            info["used"] = "GPU"
            info["compute_device_type"] = devtype
            info["gpu"] = gpus[0].name
            return info
    scene.cycles.device = "CPU"
    info["used"] = "CPU"
    info["reason"] = "no requested GPU device found"
    return info


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main():
    argv = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else []
    p = argparse.ArgumentParser()
    p.add_argument("--glb", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--eye", nargs=3, type=float, required=True)
    p.add_argument("--target", nargs=3, type=float, required=True)
    p.add_argument("--vertical-fov", type=float, default=45.0)
    p.add_argument("--width", type=int, default=960)
    p.add_argument("--height", type=int, default=505)
    p.add_argument("--samples", type=int, default=128)
    p.add_argument("--seed", type=int, default=24301)
    p.add_argument("--uniform-sky", type=float, default=0.05)
    p.add_argument("--bounces", type=int, default=8)
    p.add_argument("--device", default="OPTIX")
    p.add_argument("--reference", type=Path, default=None)
    args = p.parse_args(argv)
    if not (5.0 <= args.vertical_fov <= 120.0):
        raise ValueError("vertical fov out of range")
    if not (1 <= args.samples <= 4096):
        raise ValueError("samples out of range")
    args.output.mkdir(parents=True, exist_ok=False)
    t_start = time.time()
    gltf = read_glb_json(args.glb)
    log("glb parsed: materials", len(gltf.get("materials", [])), "nodes", len(gltf.get("nodes", [])), "meshes", len(gltf.get("meshes", [])))
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.engine = "CYCLES"
    # --- import geometry + importer materials (never modify the GLB) ---
    t0 = time.time()
    kwargs = {"filepath": str(args.glb)}
    try:
        props = bpy.ops.import_scene.gltf.get_rna_type().properties.keys()
        if "import_shading" in props:
            kwargs["import_shading"] = "NORMALS"
    except Exception:
        pass
    bpy.ops.import_scene.gltf(**kwargs)
    import_seconds = time.time() - t0
    log("import done in %.1fs; objects %d materials %d images %d" % (import_seconds, len(bpy.data.objects), len(bpy.data.materials), len(bpy.data.images)))
    # --- verify / align material semantics ---
    mats_by_name = {m.name: m for m in bpy.data.materials}
    records, counts, issues = verify_materials(gltf, mats_by_name)
    log("material verification:", json.dumps(counts), "issues", len(issues))
    for it in issues[:20]:
        log("issue:", it)
    # --- camera (glTF +Y up -> Blender +Z up) ---
    eye = gltf_to_blender(args.eye)
    target = gltf_to_blender(args.target)
    cam_data = bpy.data.cameras.new("benchmark_camera")
    cam_data.sensor_fit = "VERTICAL"
    cam_data.lens = cam_data.sensor_height / (2.0 * math.tan(math.radians(args.vertical_fov) / 2.0))
    cam_data.clip_start = 0.001
    cam_data.clip_end = 5000.0
    cam = bpy.data.objects.new("benchmark_camera", cam_data)
    scene.collection.objects.link(cam)
    direction = (target - eye).normalized()
    cam.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
    cam.location = eye
    scene.camera = cam
    log("camera eye_blender", list(eye), "target_blender", list(target), "lens_mm", cam_data.lens)
    # --- world: constant uniform sky, no other lights ---
    world = bpy.data.worlds.new("UniformSky")
    world.use_nodes = True
    bg = world.node_tree.nodes.get("Background")
    if bg is None:
        bg = world.node_tree.nodes.new("ShaderNodeBackground")
        out = world.node_tree.nodes.get("World Output") or world.node_tree.nodes.new("ShaderNodeOutputWorld")
        world.node_tree.links.new(bg.outputs[0], out.inputs[0])
    bg.inputs[0].default_value = (args.uniform_sky, args.uniform_sky, args.uniform_sky, 1.0)
    bg.inputs[1].default_value = 1.0
    scene.world = world
    lights_in_scene = [o.name for o in scene.objects if o.type == "LIGHT"]
    emissive_mats = [m.get("name") for m in gltf.get("materials", []) if "emissiveFactor" in m or "emissiveTexture" in m]
    # --- Cycles sampling / transport settings ---
    c = scene.cycles
    dev_info = configure_device(scene, args.device)
    log("device", json.dumps(dev_info))
    c.samples = args.samples
    c.seed = args.seed
    c.use_animated_seed = False
    c.use_denoising = False
    c.use_adaptive_sampling = False
    c.max_bounces = args.bounces
    c.diffuse_bounces = args.bounces
    c.glossy_bounces = args.bounces
    c.transmission_bounces = args.bounces
    c.transparent_max_bounces = args.bounces
    c.volume_bounces = 0
    c.sample_clamp_direct = 0.0
    c.sample_clamp_indirect = 0.0
    c.blur_glossy = 0.0
    c.caustics_reflective = True
    c.caustics_refractive = True
    c.film_exposure = 1.0
    c.pixel_filter_type = "BLACKMAN_HARRIS"
    c.filter_width = 1.5
    r = scene.render
    r.resolution_x = args.width
    r.resolution_y = args.height
    r.resolution_percentage = 100
    r.film_transparent = False
    r.use_border = False
    r.use_compositing = False
    r.use_sequencer = False
    r.image_settings.file_format = "OPEN_EXR"
    r.image_settings.color_depth = "32"
    r.image_settings.color_mode = "RGB"
    try:
        r.image_settings.exr_codec = "ZIP"
    except Exception:
        pass
    try:
        r.image_settings.color_management = "FOLLOW_SCENE"
    except Exception:
        pass
    scene.view_settings.view_transform = "Raw"
    try:
        scene.view_settings.look = "None"
    except Exception:
        pass
    scene.view_settings.exposure = 0.0
    scene.view_settings.gamma = 1.0
    scene.display_settings.display_device = "sRGB"
    r.filepath = str((args.output / "linear.exr").resolve())
    bpy.context.view_layer.update()
    # --- render ---
    log("render start: %dx%d, %d spp, seed %d, bounces %d, sky %.4f" % (args.width, args.height, args.samples, args.seed, args.bounces, args.uniform_sky))
    t0 = time.time()
    bpy.ops.render.render(write_still=True)
    render_seconds = time.time() - t0
    log("render done in %.1fs" % render_seconds)
    # --- optional display PNG (AgX), from the same render result ---
    display_path = None
    try:
        scene.view_settings.view_transform = "AgX"
        try:
            scene.view_settings.look = "None"
        except Exception:
            pass
        r.image_settings.file_format = "PNG"
        r.image_settings.color_depth = "8"
        r.image_settings.color_mode = "RGB"
        display_path = args.output / "display-agx.png"
        bpy.data.images["Render Result"].save_render(str(display_path.resolve()), scene=scene)
        log("display saved", display_path)
    except Exception as exc:
        log("display save skipped:", exc)
    finally:
        r.image_settings.file_format = "OPEN_EXR"
        r.image_settings.color_depth = "32"
        r.image_settings.color_mode = "RGB"
        try:
            r.image_settings.exr_codec = "ZIP"
        except Exception:
            pass
        scene.view_settings.view_transform = "Raw"
    # --- verify output EXR ---
    exr_path = args.output / "linear.exr"
    stats = exr_stats(load_exr(exr_path))
    log("exr stats", json.dumps(stats))
    comparison = None
    if args.reference is not None:
        if args.reference.exists():
            ref = load_exr(args.reference)
            ours = load_exr(exr_path)
            if ref.shape == ours.shape:
                comparison = compare_arrays(ours, ref)
                comparison["reference"] = str(args.reference.resolve())
                comparison["reference_stats"] = exr_stats(ref)
                log("comparison", json.dumps({k: comparison[k] for k in ("luma_mean_ratio", "pearson_luma", "rel_abs_diff_p50_ref_gt_1e-3", "lum_abs_diff_p50")}))
            else:
                log("reference shape mismatch", ref.shape, ours.shape)
        else:
            log("reference missing", args.reference)
    # --- metadata ---
    meta = {
        "product": "cycles-controlled-benchmark",
        "generator": "rayweft-view/tools/indoor-cycles.py",
        "blender_version": bpy.app.version_string,
        "glb": str(args.glb.resolve()),
        "glb_sha256": sha256_file(args.glb),
        "camera": {
            "gltf_eye": args.eye, "gltf_target": args.target, "gltf_up": [0, 1, 0],
            "eye_blender": [float(x) for x in eye], "target_blender": [float(x) for x in target],
            "axis_conversion": "(x,y,z)_gltf -> (x,-z,y)_blender",
            "vertical_fov": args.vertical_fov, "sensor_fit": cam_data.sensor_fit,
            "sensor_height_mm": cam_data.sensor_height, "lens_mm": cam_data.lens,
            "rotation_euler_xyz_rad": [float(x) for x in cam.rotation_euler],
            "direction_blender": [float(x) for x in direction],
            "width": args.width, "height": args.height, "aspect": args.width / args.height,
        },
        "lighting": {
            "mode": "uniform-constant-sky",
            "uniform_sky": args.uniform_sky,
            "world_background_color": [args.uniform_sky, args.uniform_sky, args.uniform_sky, 1.0],
            "world_background_strength": 1.0,
            "directional_lights": 0,
            "lights_in_scene": lights_in_scene,
            "emissive_mesh_materials": len(emissive_mats),
            "emissive_materials": emissive_mats,
            "note": "only original glTF emissive meshes emit light; no lights were added",
        },
        "sampling": {
            "engine": "CYCLES", "device": dev_info,
            "samples": args.samples, "seed": args.seed, "animated_seed": False,
            "denoising": False, "adaptive_sampling": False,
            "max_bounces": args.bounces, "diffuse_bounces": args.bounces, "glossy_bounces": args.bounces,
            "transmission_bounces": args.bounces, "transparent_max_bounces": args.bounces, "volume_bounces": 0,
            "sample_clamp_direct": 0.0, "sample_clamp_indirect": 0.0, "blur_glossy": 0.0,
            "caustics_reflective": True, "caustics_refractive": True,
            "film_exposure": 1.0, "pixel_filter_type": "BLACKMAN_HARRIS", "filter_width": 1.5,
            "view_transform_for_exr": "Raw", "exposure": 0.0, "gamma": 1.0,
            "output_format": "OPEN_EXR 32-bit RGB, ZIP, linear scene-referred, no denoise",
            "display_png": "display-agx.png (AgX view transform, optional; not used for measurement)",
        },
        "material_semantics": {
            "total_materials": len(gltf.get("materials", [])),
            "khr_materials_ior": sum(1 for m in gltf["materials"] if "KHR_materials_ior" in m.get("extensions", {})),
            "khr_materials_specular": sum(1 for m in gltf["materials"] if "KHR_materials_specular" in m.get("extensions", {})),
            "khr_materials_transmission": sum(1 for m in gltf["materials"] if "KHR_materials_transmission" in m.get("extensions", {})),
            "emissive_materials": len(emissive_mats),
            "alpha_mode_counts": {k: sum(1 for m in gltf["materials"] if m.get("alphaMode", "OPAQUE") == k) for k in ("OPAQUE", "MASK", "BLEND")},
            "double_sided": sum(1 for m in gltf["materials"] if m.get("doubleSided", False)),
            "formula": {
                "specular_f0": "f0 = saturate(((ior-1)/(ior+1))^2 * specularColorFactor * sRGB(specularColorTexture.rgb)) * saturate(specularFactor * specularTexture.a)",
                "specular_note": "KHR_materials_specular is ignored by rayweft when transmission > 0; all 18 transmission materials have an empty KHR_materials_specular extension and default IOR 1.5",
                "base_color": "baseColorFactor * sRGB(baseColorTexture.rgb)",
                "metallic_roughness": "metallicFactor*B(mrTexture), roughnessFactor*G(mrTexture); texture read linear",
                "emission": "emissiveFactor * sRGB(emissiveTexture.rgb); no KHR_materials_emissive_strength in this asset",
                "texture_rgb": "sRGB", "texture_alpha": "linear intensity",
                "alpha_blend": "rayweft treats BLEND as alpha cutout 0.5; this script inserts Math GREATER_THAN 0.5 for BLEND materials",
                "transmission": "Principled Transmission Weight = transmissionFactor, IOR 1.5 (solid-interface approximation; rayweft uses thin-walled interface when no KHR_materials_volume)",
            },
            "verification": counts,
            "verification_issues": issues,
        },
        "geometry": {
            "nodes": len(gltf.get("nodes", [])), "meshes": len(gltf.get("meshes", [])),
            "materials": len(gltf.get("materials", [])), "textures": len(gltf.get("textures", [])), "images": len(gltf.get("images", [])),
            "blender_objects": len(bpy.data.objects), "blender_meshes": len(bpy.data.meshes), "blender_materials": len(bpy.data.materials),
            "root_node_scale": gltf["nodes"][0].get("scale"),
        },
        "output": {
            "linear_exr": str(exr_path.resolve()), "linear_exr_bytes": exr_path.stat().st_size,
            "linear_exr_sha256": sha256_file(exr_path),
            "display_png": None if display_path is None else str(display_path.resolve()),
            "exr_stats": stats,
        },
        "comparison_with_rayweft": comparison,
        "comparability": {
            "comparable": [
                "same camera eye/target/vertical FOV and resolution after glTF Y-up -> Blender Z-up conversion",
                "same scene geometry (bistro44.glb, unmodified) and same constant 0.05 uniform sky, no directional lights",
                "original glTF emissive meshes only (emissiveFactor up to 100), no added lights",
                "8 path bounces, no denoising, no adaptive sampling, linear EXR, no exposure",
                "KHR_materials_specular + IOR 1000 encoded F0 (verified node factors), sRGB RGB / linear alpha textures",
                "rayweft BLEND-as-cutout-0.5 approximation replicated for the 3 BLEND materials",
            ],
            "not_comparable": [
                "different integrators/BRDFs: Cycles Principled BSDF vs rayweft GGX+diffuse with f90=specular weight and multiple-scattering compensation; Cycles uses F90=1 and its own energy split",
                "Cycles Principled transmission is a solid interface (two interfaces per single-sheet pane); rayweft uses thin-walled glass when no volume extension",
                "transparent/alpha cutout steps consume Cycles transparent bounces; rayweft cutout steps do not consume its 8 explicit bounces",
                "tangent basis: Cycles computes MikkTSpace tangents from UVs; the GLB also carries authored TANGENT data",
                "pixel filter, sampling patterns, light sampling (Cycles light tree / emitter sampling) and RNG differ",
                "sample counts differ (rayweft uniformRef 1536 frames, seed 28731 vs Cycles 128 spp, seed 24301); only statistical/visual comparison is valid, not bit-exact",
                "EXR container/layout differs (Cycles scanline RGB float ZIP vs rayweft tiled BGR float)",
            ],
        },
        "timing": {"import_seconds": import_seconds, "render_seconds": render_seconds, "total_seconds": time.time() - t_start},
        "command": {"argv": sys.argv, "cwd": str(Path.cwd())},
    }
    (args.output / "metadata.json").write_text(json.dumps(meta, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    (args.output / "materials.json").write_text(json.dumps(records, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    log("metadata written")
    log("DONE", str(args.output))


if __name__ == "__main__":
    main()