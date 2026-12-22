"""Convert AnimationApp's already-baked staging GLBs with Blender's FBX writer."""

import json
from pathlib import Path
import sys

import bpy


def imported(gltf, nominal_fps, metres_per_fbx_unit):
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.render.fps = nominal_fps
    scene.render.fps_base = 1.0
    scene.unit_settings.system = "METRIC"
    scene.unit_settings.scale_length = 1.0
    result = bpy.ops.import_scene.gltf(filepath=gltf)
    if result != {"FINISHED"}:
        raise RuntimeError(f"Could not import staging GLB: {gltf}")
    # glTF may create hidden custom bone shapes. Including those helper meshes
    # makes Interchange create a second skeleton unrelated to the animation.
    helpers = {
        bone.custom_shape
        for obj in scene.objects if obj.type == "ARMATURE"
        for bone in obj.pose.bones if bone.custom_shape is not None
    }
    for helper in helpers:
        if not any(mod.type == "ARMATURE" for mod in helper.modifiers):
            bpy.data.objects.remove(helper, do_unlink=True)
    # Read the GLB in metres before setting the FBX output unit.
    scene.unit_settings.scale_length = metres_per_fbx_unit
    return scene


def skeletons(scene):
    return {
        obj.name: {bone.name: (bone.parent.name if bone.parent else None) for bone in obj.data.bones}
        for obj in scene.objects
        if obj.type == "ARMATURE"
    }


def write_fbx(filename, settings, model):
    # Unreal discards Blender's default Armature node, including its metre
    # to centimetre conversion. Retain that transform in both FBX files.
    if settings["scale_options"] == "FBX_SCALE_NONE":
        for obj in bpy.context.scene.objects:
            if obj.type == "ARMATURE" and obj.name.lower() == "armature":
                obj.name = "AnimationAppRig"
    with_mesh = model or settings["include_mesh_in_clips"]
    result = bpy.ops.export_scene.fbx(
        filepath=filename,
        axis_forward=settings["forward"],
        axis_up=settings["up"],
        global_scale=1.0 / settings["metres_per_fbx_unit"],
        use_selection=False,
        object_types={"ARMATURE", "MESH", "EMPTY"} if with_mesh else {"ARMATURE", "EMPTY"},
        add_leaf_bones=False,
        use_armature_deform_only=False,
        armature_nodetype="NULL",
        apply_unit_scale=True,
        apply_scale_options=settings["scale_options"],
        mesh_smooth_type=settings["mesh_smoothing"],
        bake_anim=not model,
        bake_anim_use_all_bones=True,
        bake_anim_use_nla_strips=False,
        bake_anim_use_all_actions=False,
        bake_anim_force_startend_keying=True,
        bake_anim_step=1.0,
        bake_anim_simplify_factor=0.0,
        path_mode="COPY" if with_mesh else "STRIP",
        embed_textures=with_mesh,
    )
    if result != {"FINISHED"}:
        raise RuntimeError(f"Could not write FBX: {filename}")


def main(settings):
    if bpy.app.version < (4, 2, 0):
        raise RuntimeError("Blender 4.2 or later is required for the FBX backend")
    nominal = settings["nominal_fps"]
    metres_per_fbx_unit = settings["metres_per_fbx_unit"]
    scene = imported(settings["base"], nominal, metres_per_fbx_unit)
    reference = skeletons(scene)
    present = {bone for bones in reference.values() for bone in bones}
    missing = sorted(set(settings["expected_bones"]) - present)
    if missing:
        raise RuntimeError(f"Blender changed or omitted joint names: {', '.join(missing)}")
    if not any(
        obj.type == "MESH" and any(mod.type == "ARMATURE" for mod in obj.modifiers)
        for obj in scene.objects
    ):
        raise RuntimeError("The imported rig has no skinned mesh")
    write_fbx(settings["rig_output"], settings, model=True)

    for job in settings["jobs"]:
        scene = imported(job["input"], nominal, metres_per_fbx_unit)
        if skeletons(scene) != reference:
            raise RuntimeError(f"Staged animation has a different skeleton: {job['input']}")
        if not any(obj.animation_data and obj.animation_data.action for obj in scene.objects):
            raise RuntimeError(f"Staged animation has no active curves: {job['input']}")
        scene.frame_start = 0
        scene.frame_end = job["frame_end"]
        # Import placed staging keys on integer frames at the nominal rate.
        # The FBX writer uses fps / fps_base to turn the same frames back into seconds.
        scene.render.fps_base = nominal / job["effective_fps"]
        scene.frame_set(0)
        write_fbx(job["output"], settings, model=False)

    result = {
        "blender_version": bpy.app.version_string,
        "bone_names": {name: name for name in settings["expected_bones"]},
    }
    Path(settings["backend_result"]).write_text(json.dumps(result), encoding="utf-8")


manifest = Path(sys.argv[sys.argv.index("--") + 1])
main(json.loads(manifest.read_text(encoding="utf-8")))
