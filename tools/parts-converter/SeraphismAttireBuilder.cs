using System.Buffers.Binary;
using System.Globalization;
using System.Numerics;
using System.Text.Json;
using SoulsFormats;

namespace PartsConverter;

internal static class SeraphismAttireBuilder
{
    private const string Source = "chara/equipment/e8101";
    private const string SkinRgb = "189,148,123";
    private const string TopStem = "FFXIV_C0101E8101_TOP";
    private const string FaceStem = "FFXIV_C0101F0007_FAC";
    private const string SkinStem = "FFXIV_C0101B0001";
    private const int VirtualId = 9399;
    private static readonly string[] LegBranches = ["CalfTwist", "CalfTwist1", "Foot", "Toe0", "FootTwist"];
    private static readonly string[] Sexes = ["m", "f"];
    private static readonly string[] Suffixes = ["", "_l"];
    private static readonly (string Prefix, ArmorSlot Slot, int Donor)[] Slots =
        [("hd", ArmorSlot.Head, 1400), ("bd", ArmorSlot.Body, 1420), ("am", ArmorSlot.Arms, 1360), ("lg", ArmorSlot.Legs, 1250)];

    public static void Build(
        string stage, string output,
        string ffxivRoot,
        Action<string[]> extract,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        var source = ExtractSource(stage, ffxivRoot, extract);
        var legs = ReadDonorPair(readDonor, "lg", "m", 1250);
        var legModels = (Hi: ReadModel(BND4.Read(legs.Hi)), Lo: ReadModel(BND4.Read(legs.Lo)));
        foreach (string sex in Sexes)
            BuildBodyType(stage, output, sex, legs, legModels, source, readDonor);
        VerifyDirectory(output);
    }

    private static IntermediateBundle ExtractSource(string stage, string ffxivRoot, Action<string[]> extract)
    {
        extract([
            "--ffxiv-root", ffxivRoot, "--mdl", $"{Source}/model/c0101e8101_top.mdl",
            "--imc", $"{Source}/e8101.imc", "--imc-part", "1", "--variant", "1",
            "--keep-skin-meshes", "--skin-rgb", SkinRgb, "--out-dir", stage, "--prefix", "top",
        ]);
        extract(["--ffxiv-root", ffxivRoot, .. AppearanceAttireBuilder.WolFaceReaderArgs(stage, SkinRgb)]);
        var source = FlverBuilder.LoadManifest(Path.Combine(stage, "top_manifest.json"));
        Require(source.MatVariant == 1 && source.Meshes.Count == 4, "Unexpected c0101 e8101 source materials.");
        var skin = source.Meshes.Single(m => m.MtrlPath.EndsWith("/mt_c0101b0001_a.mtrl", StringComparison.Ordinal));
        SeraphismSkin.Split(stage, source, skin);
        foreach (char group in "abc")
        {
            var mesh = source.Meshes.Single(m => m.MtrlPath == $"{Source}/material/v0001/mt_c0101e8101_top_{group}.mtrl");
            var spec = MaterialSpec(group);
            Require(mesh.VertexCount == spec.Vertices && mesh.IndexCount == spec.Triangles * 3 && mesh.DoubleSided && mesh.AlphaCutout
                && (mesh.TexWidth, mesh.TexHeight) == spec.TextureSize, $"Source geometry or material flags drifted for top_{group}.");
            // The hood's shoulder cloth follows Neck; the rest follows Head.
            var bones = group == 'c' ? source.Bones.Select(bone => bone is "j_kubi" or "j_sebo_c" or "j_sako_l" or "j_sako_r"
                ? "j_kubi" : "j_kao").ToArray() : source.Bones;
            File.WriteAllText(Path.Combine(stage, $"top_{group}_manifest.json"),
                JsonSerializer.Serialize(source with { Meshes = [mesh], Bones = bones }));
        }
        return source;
    }

    private static void BuildBodyType(
        string stage, string output, string sex, (byte[] Hi, byte[] Lo) legs, (FLVER2 Hi, FLVER2 Lo) legModels,
        IntermediateBundle source, Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        const string facePath = "/parts/fc_m_0000.partsbnd.dcx";
        BinderInput face = readDonor(facePath, "").Hi ?? throw new FileNotFoundException(facePath);
        FlverBuilder.SlotBundleInput Input(string name, string stem) =>
            new(Path.Combine(stage, $"{name}_manifest.json"), stem);
        foreach (var (prefix, slot, donorId) in Slots)
        {
            var (hi, lo) = prefix == "lg" ? legs : ReadDonorPair(readDonor, prefix, prefix == "bd" ? sex : "m", donorId);
            string outHi = Path.Combine(output, PartName(prefix, sex, VirtualId));
            string outLo = Path.Combine(output, PartName(prefix, sex, VirtualId, "_l"));
            string stem = $"{prefix.ToUpperInvariant()}_{sex.ToUpperInvariant()}_{VirtualId}";
            if (prefix == "lg")
            {
                WriteEmptyShell(hi, outHi, stem);
                WriteEmptyShell(lo, outLo, stem + "_L");
                continue;
            }

            FlverBuilder.SlotBundleInput[] inputs = slot switch
            {
                ArmorSlot.Head => [Input("top_c", TopStem + "_C"), Input("wol_face", FaceStem)],
                ArmorSlot.Body => [Input("top_a", TopStem + "_A"), Input("top_b", TopStem + "_B"), Input("b0001_torso", SkinStem)],
                ArmorSlot.Arms => [Input("b0001_hands", SkinStem)],
                _ => throw new ArgumentOutOfRangeException(nameof(slot)),
            };

            FlverBuilder.BuildSlotArmorPartsBnd(
                inputs, slot, hi, lo, face, outHi, outLo,
                customClothHook: StripDonorAccessories, renameInternalPartStem: stem,
                appendUncoveredLimbSkin: false, applyHangingSleeveFlap: false,
                preserveNativeSkin: true, fitPosition: slot == ArmorSlot.Body ? FitSole : null,
                prepareSkeleton: slot == ArmorSlot.Body ? (model, lod) => EnableLegBones(model, lod ? legModels.Lo : legModels.Hi) : null,
                applyHangingSleeveBoneSplit: false);

            char[] groups = slot == ArmorSlot.Head ? ['c'] : slot == ArmorSlot.Body ? ['a', 'b'] : [];
            if (groups.Length > 0)
            {
                CompareAlbedo(outHi, source, stage, groups);
                CompareAlbedo(outLo, source, stage, groups);
            }
        }
    }

    internal static (byte[] Hi, byte[] Lo) ReadDonorPair(
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor, string prefix, string sex, int id)
    {
        string hiName = PartName(prefix, sex, id);
        string loName = PartName(prefix, sex, id, "_l");
        var (hi, lo) = readDonor($"/parts/{hiName}", $"/parts/{loName}");
        if (hi == null || lo == null)
            throw new InvalidDataException($"Missing native donor pair {hiName}/{loName}.");
        return (hi, lo);
    }

    private static Vector3 FitSole(Vector3 position)
    {
        // Blend sole clearance into the bottom 100 mm of the full-length robe.
        if (position.Y < 0.10f)
            position.Y = 0.001f + (position.Y + 0.020f) * (0.099f / 0.120f);
        return position;
    }

    private static void EnableLegBones(FLVER2 model, FLVER2 legs)
    {
        var skeleton = model.Skeletons;
        foreach (string side in new[] { "L", "R" })
        foreach (string branch in LegBranches)
        {
            string name = $"{side}_{branch}";
            int index = model.Nodes.FindIndex(node => node.Name == name);
            var node = model.Nodes[index];
            var donor = legs.Nodes.Single(n => n.Name == name);
            Require(node.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled) && donor.Flags.HasFlag(FLVER.Node.NodeFlags.Bone),
                $"Unexpected leg bone flags for {name}.");
            string parentName = legs.Nodes[donor.ParentIndex].Name;
            int parentIndex = model.Nodes.FindIndex(candidate => candidate.Name == parentName);
            var parent = model.Nodes[parentIndex];
            Require(!parent.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled), $"Missing active base parent {parentName}.");
            var allBone = skeleton.AllSkeletons.Single(b => b.NodeIndex == index);
            Require(skeleton.AllSkeletons[allBone.ParentIndex].NodeIndex == parentIndex, $"Full hierarchy differs for {name}.");

            node.Translation = donor.Translation;
            node.Rotation = donor.Rotation;
            node.Scale = donor.Scale;
            node.Flags = FLVER.Node.NodeFlags.Bone;
            node.ParentIndex = (short)parentIndex;
            node.NextSiblingIndex = parent.FirstChildIndex;
            node.PreviousSiblingIndex = -1;
            if (node.NextSiblingIndex >= 0)
                model.Nodes[node.NextSiblingIndex].PreviousSiblingIndex = (short)index;
            parent.FirstChildIndex = (short)index;

            var baseBones = skeleton.BaseSkeleton;
            int baseIndex = baseBones.FindIndex(b => b.NodeIndex == index);
            int baseParentIndex = baseBones.FindIndex(b => b.NodeIndex == parentIndex);
            var baseBone = baseBones[baseIndex];
            var baseParent = baseBones[baseParentIndex];
            // The inactive bone may already be in the base root chain.
            if (baseBone.PreviousSiblingIndex >= 0)
                baseBones[baseBone.PreviousSiblingIndex].NextSiblingIndex = baseBone.NextSiblingIndex;
            if (baseBone.NextSiblingIndex >= 0)
                baseBones[baseBone.NextSiblingIndex].PreviousSiblingIndex = baseBone.PreviousSiblingIndex;
            baseBone.ParentIndex = (short)baseParentIndex;
            baseBone.PreviousSiblingIndex = -1;
            baseBone.NextSiblingIndex = baseParent.FirstChildIndex;
            if (baseBone.NextSiblingIndex >= 0)
                baseBones[baseBone.NextSiblingIndex].PreviousSiblingIndex = (short)baseIndex;
            baseParent.FirstChildIndex = (short)baseIndex;
        }
    }

    private static void StripDonorAccessories(BND4 binder, FLVER2 model, ArmorSlot _, bool __)
    {
        binder.Files.RemoveAll(file => file.ID is not (100 or 200));
        model.Dummies.Clear();
        SeraphismSkeleton.Compact(model);
    }

    private static void WriteEmptyShell(byte[] donor, string output, string stem)
    {
        BND4 binder = BND4.Read(donor);
        FLVER2 model = ReadModel(binder);
        model.Meshes.Clear();
        model.Materials.Clear();
        model.BufferLayouts.Clear();
        model.GXLists.Clear();
        model.Dummies.Clear();
        SeraphismSkeleton.Compact(model);
        binder.Files.RemoveAll(file => file.ID != 200);
        var entry = binder.Files.Single();
        entry.Bytes = model.Write();
        entry.Name = $@"N:\GR\data\INTERROOT_win64\parts\FullBody\{stem}\{stem}.flver";
        binder.Write(output, binder.Compression);
    }

    public static void VerifyLocal(string repoRoot, bool required = false)
    {
        string output = Path.Combine(repoRoot, "mod-assets", "parts");
        if (required || OutputNames().Any(name => File.Exists(Path.Combine(output, name))))
            VerifyDirectory(output);
    }

    internal static IEnumerable<string> OutputNames() =>
        from sex in Sexes from slot in Slots from suffix in Suffixes select PartName(slot.Prefix, sex, VirtualId, suffix);

    private static string PartName(string prefix, string sex, int id, string suffix = "") =>
        $"{prefix}_{sex}_{id:D4}{suffix}.partsbnd.dcx";

    internal static FLVER2 ReadModel(BND4 binder) => FLVER2.Read(binder.Files.Single(file => file.ID == 200).Bytes);

    private static (int Vertices, int Triangles, (int Width, int Height) TextureSize) MaterialSpec(char group) => group switch
    {
        'a' => (8392, 9450, (2048, 2048)),
        'b' => (4146, 4018, (1024, 2048)),
        'c' => (1797, 2050, (512, 512)),
        _ => throw new ArgumentOutOfRangeException(nameof(group)),
    };

    private static void VerifyDirectory(string directory)
    {
        foreach (string name in OutputNames())
            VerifyPart(Path.Combine(directory, name));
        foreach (string sex in Sexes)
        foreach (string prefix in new[] { "hd", "bd", "am" })
        {
            string hiPath = Path.Combine(directory, PartName(prefix, sex, VirtualId));
            string loPath = Path.Combine(directory, PartName(prefix, sex, VirtualId, "_l"));
            AppearanceAttireBuilder.VerifyLodPair(hiPath, loPath);
            var hi = ReadModel(BND4.Read(hiPath));
            var lo = ReadModel(BND4.Read(loPath));
            foreach (var (full, low) in hi.Meshes.Zip(lo.Meshes))
            {
                Require(full.FaceSets.Count == low.FaceSets.Count && full.Vertices.Count == low.Vertices.Count
                    && full.FaceSets.Zip(low.FaceSets).All(pair => pair.First.Indices.SequenceEqual(pair.Second.Indices))
                    && full.Vertices.Zip(low.Vertices).All(pair => VertexMatches(pair.First, pair.Second)),
                    $"{loPath} LOD mesh diverges from Hi geometry or skinning.");
            }
        }
        foreach (string sex in Sexes)
        foreach (string suffix in Suffixes)
        {
            string name = PartName("hd", sex, VirtualId, suffix);
            var head = ReadModel(BND4.Read(Path.Combine(directory, name)));
            var bodyBinder = BND4.Read(Path.Combine(directory, PartName("bd", sex, VirtualId, suffix)));
            var armsBinder = BND4.Read(Path.Combine(directory, PartName("am", sex, VirtualId, suffix)));
            SeraphismSeams.Verify(name, head, ReadModel(bodyBinder));
            var bodyMaps = TPF.Read(bodyBinder.Files.Single(f => f.ID == 100).Bytes);
            var handMaps = TPF.Read(armsBinder.Files.Single(f => f.ID == 100).Bytes);
            Require(handMaps.Textures.All(hand => bodyMaps.Textures.Single(map => map.Name == hand.Name)
                .Bytes.AsSpan().SequenceEqual(hand.Bytes)), $"{name} torso and hands differ in b0001 texture bytes.");
        }
        Console.WriteLine("[PASS] e8101: all 16 native armor archives passed FLVER2/TPF readback and LOD alignment.");
    }

    private static bool VertexMatches(FLVER.Vertex a, FLVER.Vertex b) =>
        a.Position == b.Position && a.Normal == b.Normal && a.UVs.SequenceEqual(b.UVs)
        && Enumerable.Range(0, 4).All(i => a.BoneIndices[i] == b.BoneIndices[i] && a.BoneWeights[i] == b.BoneWeights[i]);

    private static void VerifyPart(string path)
    {
        string name = Path.GetFileName(path);
        string stem = name.Split('.')[0];
        byte[] data = File.ReadAllBytes(path);
        Require(data.AsSpan(0, 4).SequenceEqual("DCX\0"u8), $"{name} is missing its DCX envelope.");
        BND4 binder = BND4.Read(data);
        bool empty = stem.StartsWith("lg_", StringComparison.Ordinal);
        Require(binder.Files.Select(file => file.ID).SequenceEqual(empty ? [200] : new[] { 100, 200 }), $"{name} has unexpected members.");
        Require(binder.Files.All(file => file.Name.Contains(stem, StringComparison.OrdinalIgnoreCase)), $"{name} has incorrect binder paths.");
        FLVER2 model = ReadModel(binder);
        Require(model.Dummies.Count == 0, $"{name} has donor dummies.");
        int active = SeraphismSkeleton.Verify(name, model);
        if (empty)
        {
            Require(model.Meshes.Count == 0 && model.Materials.Count == 0, $"{name} is not an empty shell.");
            Console.WriteLine($"{name} empty shell, 0 vertices");
            return;
        }

        bool head = stem.StartsWith("hd_", StringComparison.Ordinal);
        bool body = stem.StartsWith("bd_", StringComparison.Ordinal);
        char[] groups = head ? ['c'] : body ? ['a', 'b'] : [];
        string[] materials = head ? [TopStem + "_C", FaceStem + "_0", FaceStem + "_1", FaceStem + "_2"]
            : body ? [TopStem + "_A", TopStem + "_B", SkinStem] : [SkinStem];
        TPF tpf = TPF.Read(binder.Files.Single(file => file.ID == 100).Bytes);
        Require(model.Meshes.Count == materials.Length && model.Materials.Select(m => m.Name).SequenceEqual(materials)
            && tpf.Textures.Count == 3 * materials.Length,
            $"{name} material count drifted.");
        foreach (char group in groups)
        {
            var material = model.Materials.Single(m => m.Name.EndsWith($"_{char.ToUpperInvariant(group)}", StringComparison.Ordinal));
            var mesh = model.Meshes.Single(m => m.MaterialIndex == model.Materials.IndexOf(material));
            var spec = MaterialSpec(group);
            var baseFace = mesh.FaceSets.Single(face => face.Flags == 0);
            Require(mesh.Vertices.Count == spec.Vertices && baseFace.Indices.Count == spec.Triangles * 3,
                $"{name} top_{group} vertex/triangle count differs from source.");
            Require(mesh.FaceSets.All(face => !face.CullBackfaces) && material.MTD == FlverBuilder.ErCamsnAlphaEdgeMtd,
                $"{name} top_{group} lost double-sided alpha cutout rendering.");
            VerifyTextures(name, material, tpf, spec.TextureSize, stem.EndsWith("_l"), cutout: true);
            var weights = VerifyMesh(name, model, mesh);
            if (group == 'b')
            {
                double armWeight = weights.Where(bone => bone.Key.Contains("Arm", StringComparison.OrdinalIgnoreCase)
                    || bone.Key.Contains("Hand") || bone.Key.Contains("Finger")).Sum(bone => bone.Value);
                Require(armWeight == 0 && weights.Keys.SequenceEqual(["Spine2"]), $"{name} wing is not bound only to Spine2.");
                Console.WriteLine($"{name} wing arm weight={armWeight:F3}, Spine2={weights["Spine2"]:F3}");
            }
            if (group == 'c')
                Require(weights.Count == 2 && weights.ContainsKey("Head") && weights.ContainsKey("Neck"), $"{name} crown/veil weights drifted.");
            if (group == 'a')
                VerifyRobe(name, model, mesh, weights);
            Console.WriteLine(FormattableString.Invariant($"{name} top_{group} {spec.Vertices}v/{spec.Triangles}t, Y={mesh.BoundingBox.Min.Y:F4}..{mesh.BoundingBox.Max.Y:F4} m, 0 NaN/Inf"));
        }
        if (head)
        {
            VerifyLayer(name, model, tpf, FaceStem + "_0", 4936, 3014, (512, 1024), cutout: false);
            VerifyLayer(name, model, tpf, FaceStem + "_1", 258, 320, (128, 128), cutout: false);
            VerifyLayer(name, model, tpf, FaceStem + "_2", 2030, 708, (512, 512), cutout: true);
        }
        else if (body)
        {
            var skin = VerifyLayer(name, model, tpf, SkinStem, 131, 132, (1024, 2048), cutout: false);
            // Z is reflected by the FFXIV-to-ER basis change.
            Require(skin.Vertices.All(v => MathF.Abs(v.Position.X) < 0.25f)
                && skin.Vertices.Count(v => v.Position.Z < 0.010f) == 68, $"{name} lost the 68/63 chest/back partition.");
            Console.WriteLine(FormattableString.Invariant($"{name} torso front=68 back=63, upper front={skin.Vertices.Where(v => v.Position.Z < 0.010f).Max(v => v.Position.Y):F6} m, upper back={skin.BoundingBox.Max.Y:F6} m"));
        }
        else
        {
            var hands = VerifyLayer(name, model, tpf, SkinStem, 634, 848, (1024, 2048), cutout: false);
            var weights = VerifyMesh(name, model, hands);
            // am_m_1360 has 40 bones plus two Mesh nodes. Strip those virtual nodes.
            Require(active == 40 && hands.Vertices.All(v => MathF.Abs(v.Position.X) > 0.25f)
                && new[] { "L", "R" }.All(side => weights.GetValueOrDefault($"{side}_Hand") > 0f
                    && Enumerable.Range(0, 5).All(finger => weights.GetValueOrDefault($"{side}_Finger{finger}") > 0f)),
                $"{name} missing active wrist or finger weights.");
            Console.WriteLine($"{name} hands 634v/848t, active donor bones={active}, weighted bones={weights.Count}");
        }
    }

    private static FLVER2.Mesh VerifyLayer(string name, FLVER2 model, TPF tpf, string stem, int vertices, int triangles,
        (int Width, int Height) textureSize, bool cutout)
    {
        int index = model.Materials.FindIndex(material => material.Name == stem);
        var material = model.Materials[index];
        var mesh = model.Meshes.Single(candidate => candidate.MaterialIndex == index);
        Require(mesh.Vertices.Count == vertices && mesh.FaceSets.Single(face => face.Flags == 0).Indices.Count == triangles * 3
            && mesh.FaceSets.All(face => !face.CullBackfaces)
            && material.MTD == (cutout ? FlverBuilder.ErCamsnAlphaEdgeMtd : FlverBuilder.ErCamsnOpaqueMtd),
            $"{name} unexpected geometry or material for {stem}.");
        VerifyTextures(name, material, tpf, textureSize, name.EndsWith("_l.partsbnd.dcx"), cutout);
        VerifyMesh(name, model, mesh);
        return mesh;
    }

    private static void VerifyTextures(string name, FLVER2.Material material, TPF tpf,
        (int Width, int Height) size, bool lod, bool cutout)
    {
        foreach (var (suffix, dxgi) in new[] { ("_a", 72u), ("_m", 80u), ("_n", 98u) })
        {
            string mapName = material.Name + suffix;
            TPF.Texture map = tpf.Textures.Single(texture => texture.Name == mapName);
            ReadOnlySpan<byte> dds = map.Bytes;
            int scale = lod ? 2 : 1;
            Require(dds.Length > 148 && dds[..4].SequenceEqual("DDS "u8)
                && BinaryPrimitives.ReadUInt32LittleEndian(dds[128..]) == dxgi
                && BinaryPrimitives.ReadInt32LittleEndian(dds[16..]) == size.Width / scale
                && BinaryPrimitives.ReadInt32LittleEndian(dds[12..]) == size.Height / scale
                && material.Textures.Any(texture => Path.GetFileNameWithoutExtension(texture.Path) == map.Name),
                $"{name} invalid {mapName} material dependency.");
            if (suffix == "_a" && cutout)
                Require(map.Format == DdsEncoder.TpfFormatDxt1Alpha, $"{name} {mapName} lost TPF punch-through alpha.");
        }
    }

    private static Dictionary<string, double> VerifyMesh(string name, FLVER2 model, FLVER2.Mesh mesh)
    {
        Require(mesh.FaceSets.Count == FlverBuilder.StandardWeaponArmorFaceSetFlags.Length
            && mesh.FaceSets.All(face => face.Indices.All(index => index >= 0 && index < mesh.Vertices.Count)),
            $"{name} has invalid face sets or indices.");
        var weights = new Dictionary<string, double>();
        foreach (FLVER.Vertex vertex in mesh.Vertices)
        {
            Require(Finite(vertex.Position) && Finite(vertex.Normal) && vertex.UVs.Count == 2
                && vertex.UVs.All(Finite) && vertex.Tangents.Count == 1
                && vertex.Tangents.All(t => Finite(new Vector3(t.X, t.Y, t.Z)) && float.IsFinite(t.W)),
                $"{name} has missing or nonfinite vertex channels.");
            float sum = 0f;
            for (int i = 0; i < 4; i++)
            {
                float weight = vertex.BoneWeights[i];
                int bone = vertex.BoneIndices[i];
                Require(weight is >= 0f and <= 1f && bone >= 0 && bone < model.Nodes.Count
                    && (weight != 0f || bone == 0),
                    $"{name} has an invalid bone index or weight.");
                if (weight > 0f)
                {
                    var node = model.Nodes[bone];
                    Require(!node.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled), $"{name} weights disabled {node.Name}.");
                    weights[node.Name] = weights.GetValueOrDefault(node.Name) + weight;
                }
                sum += weight;
            }
            Require(Math.Abs(sum - 1f) <= 1f / 255f + 0.0001f, $"{name} has an unnormalized weight.");
        }
        return weights;
    }

    private static void VerifyRobe(string name, FLVER2 model, FLVER2.Mesh mesh, Dictionary<string, double> weights)
    {
        float floor = mesh.Vertices.Min(v => v.Position.Y);
        Require(floor is >= 0f and <= 0.035f && mesh.Vertices.Max(v => v.Position.Y) is > 1.65f and < 1.95f,
            $"{name} robe/sole height is outside the bind-pose clearance.");
        Require(weights.GetValueOrDefault("Pelvis") > 0, $"{name} lost the Pelvis weights.");
        var footwear = mesh.Vertices.Where(vertex => Enumerable.Range(0, 4).Any(lane => vertex.BoneWeights[lane] > 0
            && model.Nodes[vertex.BoneIndices[lane]].Name is "L_Foot" or "R_Foot" or "L_Toe0" or "R_Toe0")).ToArray();
        Require(footwear.Length == 306, $"{name} unexpected number of vertices weighted to Foot/Toe ({footwear.Length}).");
        var skeleton = model.Skeletons.BaseSkeleton;
        foreach (string side in new[] { "L", "R" })
        foreach (var (child, parent) in new[] { ("Thigh", "Pelvis"), ("Calf", $"{side}_Thigh"),
            ("Foot", $"{side}_Calf"), ("Toe0", $"{side}_Foot") })
        {
            string boneName = $"{side}_{child}";
            int nodeIndex = model.Nodes.FindIndex(n => n.Name == boneName);
            var node = model.Nodes[nodeIndex];
            int baseIndex = skeleton.FindIndex(b => b.NodeIndex == nodeIndex);
            var parentNode = model.Nodes[node.ParentIndex];
            Require(weights.GetValueOrDefault(boneName) > 0 && parentNode.Name == parent
                && skeleton[skeleton[baseIndex].ParentIndex].NodeIndex == node.ParentIndex,
                $"{name} missing weighted {parent}->{boneName} in the native hierarchy.");
            int childIndex = parentNode.FirstChildIndex;
            while (childIndex >= 0 && childIndex != nodeIndex)
                childIndex = model.Nodes[childIndex].NextSiblingIndex;
            Require(childIndex == nodeIndex, $"{name} {parent} cannot traverse to {boneName}.");
        }
        int distinctPositions = footwear.Select(v => v.Position).Distinct().Count();
        Console.WriteLine(FormattableString.Invariant($"{name} PelvisWeight={weights["Pelvis"]:F3}, Foot/Toe={footwear.Length}v ({distinctPositions} positions)"));
    }

    private static void CompareAlbedo(string output, IntermediateBundle manifest, string sourceDir, char[] groups)
    {
        var binder = BND4.Read(output);
        var tpf = TPF.Read(binder.Files.Single(file => file.ID == 100).Bytes);
        foreach (char group in groups)
        {
            var mesh = manifest.Meshes.Single(m => m.MtrlPath == $"{Source}/material/v0001/mt_c0101e8101_top_{group}.mtrl");
            byte[] before = File.ReadAllBytes(Path.Combine(sourceDir, mesh.AlbedoFile));
            if (output.EndsWith("_l.partsbnd.dcx"))
                (before, _, _) = DdsEncoder.DownsampleRgba2x(before, mesh.TexWidth, mesh.TexHeight, isNormal: false);
            byte[] after = DdsEncoder.DecodeBc1Dxt1ToRgba8(
                tpf.Textures.Single(t => t.Name.EndsWith($"_{char.ToUpperInvariant(group)}_a")).Bytes,
                preserveCutoutAlpha: true).rgba;
            Require(before.Length == after.Length, "Packaged albedo dimensions changed.");
            long error = 0;
            var sourceRgb = new long[3];
            var resultRgb = new long[3];
            int solid = 0;
            for (int i = 0; i < before.Length; i += 4)
            {
                if ((before[i + 3] >= 128) != (after[i + 3] >= 128))
                    throw new InvalidDataException($"{output} top_{group} lost cutout coverage at texel {i / 4}.");
                if (before[i + 3] < 128)
                    continue;
                solid++;
                for (int c = 0; c < 3; c++)
                {
                    sourceRgb[c] += before[i + c];
                    resultRgb[c] += after[i + c];
                    error += Math.Abs(before[i + c] - after[i + c]);
                }
            }
            double mae = error / (solid * 3.0);
            Require(solid > 0 && solid < before.Length / 4 && mae < 12.0, $"{output} top_{group} albedo does not match source colors.");
            string Mean(long[] rgb) => string.Join(",", rgb.Select(c => (c / (double)solid).ToString("F2", CultureInfo.InvariantCulture)));
            Console.WriteLine(FormattableString.Invariant($"{Path.GetFileName(output)} top_{group} albedo RGB ({Mean(sourceRgb)}) -> ({Mean(resultRgb)}), MAE={mae:F2}/255, cutout solid={solid}/{before.Length / 4}"));
        }
    }

    private static bool Finite(Vector3 v) => float.IsFinite(v.X) && float.IsFinite(v.Y) && float.IsFinite(v.Z);

    private static void Require(bool condition, string message)
    {
        if (!condition)
            throw new InvalidDataException(message);
    }
}
