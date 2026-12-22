"""Keep AnimationApp's baked IK poses when Unreal compresses selected Animation Sequences."""

import unreal


PRESET = "/Engine/Animation/DefaultRecorderBoneCompression.DefaultRecorderBoneCompression"


def apply_to_sequences(sequences):
    if not sequences or not all(isinstance(seq, unreal.AnimSequence) for seq in sequences):
        raise ValueError("Select one or more imported Animation Sequences in the Content Browser.")
    settings = unreal.load_asset(PRESET)
    if not isinstance(settings, unreal.AnimBoneCompressionSettings):
        raise RuntimeError(f"Unreal's Recorder Bone Compression settings were not found: {PRESET}")
    with unreal.ScopedEditorTransaction("Preserve AnimationApp baked IK poses"):
        for sequence in sequences:
            if sequence.get_editor_property("bone_compression_settings") != settings:
                sequence.set_editor_property("bone_compression_settings", settings)
    unreal.log(f"AnimationApp applied Recorder Bone Compression to {len(sequences)} sequence(s).")
    return settings


if __name__ == "__main__":
    selected = [
        asset for asset in unreal.EditorUtilityLibrary.get_selected_assets()
        if isinstance(asset, unreal.AnimSequence)
    ]
    apply_to_sequences(selected)
