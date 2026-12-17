using System.Buffers.Binary;
using System.Numerics;
using SoulsFormats;
using static PartsConverter.ScholarEducationBuilder;

namespace PartsConverter;

internal static class ScholarEducationReadback
{
    internal static void VerifyLocal(string root, bool required = false)
    {
        string output = Path.Combine(root, "mod-assets", "parts");
        if (required || Names().Any(name => File.Exists(Path.Combine(output, name))))
            Verify(output, output);
    }

    internal static void Verify(string root, string directory)
    {
        foreach (string sex in Sexes)
        {
            foreach (var (prefix, _, _) in Slots)
            {
                string hi = Path.Combine(directory, PartName(prefix, sex, ""));
                string lo = Path.Combine(directory, PartName(prefix, sex, "_l"));
                AppearanceAttireBuilder.VerifyLodPair(hi, lo);
            }
            foreach (string lod in Lods)
                VerifySet(root, directory, sex, lod);
        }
        Console.WriteLine("[PASS] e0780 16 packages: binder names, LOD, materials, skin and active skeleton readback.");
    }

    private static void VerifySet(string root, string directory, string sex, string lod)
    {
        string Name(string prefix) => PartName(prefix, sex, lod);
        var (head, headTextures) = Read(directory, Name("hd"));
        var (body, bodyTextures) = Read(directory, Name("bd"));
        var (hands, handTextures) = Read(directory, Name("am"));
        var (legs, legTextures) = Read(directory, Name("lg"));

        var hat = CheckMesh(head, HatStem, 689, 676);
        var hair = CheckMesh(head, HairStem, 1154, 857);
        var outside = ScholarEducationFit.HairOutside(hair, ScholarEducationFit.InnerCrown(hat));
        Require(outside == (0, 0f) && Weights(head, hair).Keys.SequenceEqual(["Head"]), "Crown or hair fit drifted");
        Console.WriteLine($"{Name("hd")} crown exterior: {outside.Count}v/{outside.Max * 1000:F3} mm, rigid Head");
        VerifyGlass(Name("hd"), head, headTextures, LensStem, 86, 96);
        VerifyGlass(Name("bd"), body, bodyTextures, BottleStem, 32, 36);

        var jacket = CheckMesh(body, JacketStem, 4538, 4090);
        var jacketWeights = Weights(body, jacket);
        string[] anchors = ["Pelvis", "L_Thigh", "R_Thigh", "L_Clavicle", "R_Clavicle", "Spine2"];
        Require(anchors.All(bone => jacketWeights.GetValueOrDefault(bone) > 0f), "Jacket lost skirt or shoulder anchors");
        Console.WriteLine(FormattableString.Invariant($"{Name("bd")} jacket 4538v/4090t, anchor weight sums {string.Join(", ", anchors.Select(n => $"{n}={jacketWeights[n]:F2}"))}"));
        VerifySchoolNeck(root, sex, lod, head, headTextures, body, bodyTextures, jacket);

        var bareHands = CheckMesh(hands, GlovesStem + "_0", 460, 542);
        var glove = CheckMesh(hands, GlovesStem + "_1", 972, 930);
        var handWeights = Weights(hands, bareHands);
        var gloveWeights = Weights(hands, glove);
        foreach (string side in new[] { "L", "R" })
        {
            Require(handWeights.GetValueOrDefault($"{side}_Hand") + gloveWeights.GetValueOrDefault($"{side}_Hand") > 0f,
                $"{Name("am")} missing {side} wrist influence");
            for (int i = 0; i < 5; i++)
                Require(handWeights.GetValueOrDefault($"{side}_Finger{i}") + handWeights.GetValueOrDefault($"{side}_Finger{i}1") > 0f,
                    $"{Name("am")} missing {side} bare finger {i}");
        }
        var shorts = CheckMesh(legs, ShortsStem + "_0", 710, 652);
        var shins = CheckMesh(legs, ShortsStem + "_1", 36, 32);
        var boots = CheckMesh(legs, BootsStem, 2602, 2260);
        var bootWeights = Weights(legs, boots);
        Require(bootWeights.GetValueOrDefault("L_Toe0") > 0f && bootWeights.GetValueOrDefault("R_Toe0") > 0f,
            "Boots lost toe influences");
        CompareTextures(handTextures, GlovesStem + "_0", legTextures, ShortsStem + "_1");
        ScholarEducationLegSeams.Verify(Name("lg"), shorts, shins, boots);
        Console.WriteLine($"{Name("am")} bare fingers 460v/542t, glove 972v/930t, {handWeights.Count} bare-hand weighted bones; hands and legs share b0001 texture bytes");
    }

    private static (FLVER2, TPF) Read(string path, string name)
    {
        byte[] raw = File.ReadAllBytes(Path.Combine(path, name));
        Require(raw.AsSpan(0, 4).SequenceEqual("DCX\0"u8), $"{name} expected DCX envelope");
        var binder = BND4.Read(raw);
        string stem = name.Split('.')[0].ToUpperInvariant();
        string folder = stem.EndsWith("_L", StringComparison.Ordinal) ? stem[..^2] : stem;
        string member = $@"N:\GR\data\INTERROOT_win64\parts\FullBody\{folder}\{stem}";
        Require(binder.Files.Select(f => (f.ID, f.Name)).SequenceEqual([(100, member + ".tpf"), (200, member + ".flver")]),
            $"{name} incorrect binder paths or IDs");
        var model = SeraphismAttireBuilder.ReadModel(binder);
        var textures = TPF.Read(binder.Files[0].Bytes);
        SeraphismSkeleton.Verify(name, model);
        Require(model.Dummies.Count == 0 && textures.Textures.Count == model.Materials.Count * 3,
            $"{name} has unexpected accessory or texture references");
        foreach (var mesh in model.Meshes)
        {
            Require(mesh.FaceSets.Select(face => face.Flags).SequenceEqual(FlverBuilder.StandardWeaponArmorFaceSetFlags),
                $"{name} missing expected face-set flags");
            Require(mesh.Vertices.All(vertex =>
                float.IsFinite(vertex.Position.X) && float.IsFinite(vertex.Position.Y) && float.IsFinite(vertex.Position.Z)
                && MathF.Abs(Enumerable.Range(0, 4).Sum(i => vertex.BoneWeights[i]) - 1f) <= 1f / 255f + 0.0001f),
                $"{name} invalid vertex position or weight sum");
            Require(Indices(mesh).All(i => i >= 0 && i < mesh.Vertices.Count), $"{name} invalid triangle index");
        }
        foreach (var material in model.Materials)
        foreach (var texture in material.Textures)
            Require(textures.Textures.Count(t => t.Name == Path.GetFileNameWithoutExtension(texture.Path)) == 1,
                $"{name} missing texture {texture.Path}");
        return (model, textures);
    }

    private static void VerifySchoolNeck(string root, string sex, string lod, FLVER2 head, TPF headTextures,
        FLVER2 body, TPF bodyTextures, FLVER2.Mesh jacket)
    {
        string parts = root;
        var robeHead = BND4.Read(Path.Combine(parts, PartName("hd", sex, lod, 9399)));
        var oldHead = SeraphismAttireBuilder.ReadModel(robeHead);
        var oldHeadTextures = TPF.Read(robeHead.Files.Single(f => f.ID == 100).Bytes);
        for (int i = 0; i < 3; i++)
        {
            string stem = $"{FaceStem}_{i}";
            var current = Mesh(head, stem);
            var old = Mesh(oldHead, stem);
            Require(Indices(current).SequenceEqual(Indices(old)) && current.Vertices.Count == old.Vertices.Count
                && current.Vertices.Zip(old.Vertices).All(pair => pair.First.Position == pair.Second.Position
                    && pair.First.UVs.SequenceEqual(pair.Second.UVs)
                    && VertexWeights(head, pair.First).SequenceEqual(VertexWeights(oldHead, pair.Second))),
                $"{sex}{lod} face {i} drifted from 9399");
            CompareTextures(headTextures, stem, oldHeadTextures, stem);
        }
        var skin = CheckMesh(body, TorsoStem, 131, 132);
        var robeBody = BND4.Read(Path.Combine(parts, PartName("bd", sex, lod, 9399)));
        CompareTextures(bodyTextures, TorsoStem, TPF.Read(robeBody.Files.Single(f => f.ID == 100).Bytes), TorsoStem);
        var face = Mesh(head, FaceStem + "_0");
        var exposed = VisibleVertices(face).ToArray();
        var seam = VisibleVertices(skin).Select(v => (v.Position, Gap: exposed
            .Where(f => Vector3.DistanceSquared(v.Position, f.Position) <= 1e-10f
                && VertexWeights(head, f).SequenceEqual(VertexWeights(body, v)))
            .Select(f => Vector3.Distance(v.Position, f.Position)).DefaultIfEmpty(float.PositiveInfinity).Min()))
            .Where(join => float.IsFinite(join.Gap)).ToArray();
        Require(seam.Length == 12, $"{sex}{lod} neck ring: expected 12 matching position/weight joins, found {seam.Length}");
        float neckBottom = seam.Min(join => join.Position.Y);
        float neckHalfWidth = seam.Max(join => MathF.Abs(join.Position.X));
        float near = seam.Min(join => join.Position.Z) - 0.02f;
        float far = seam.Max(join => join.Position.Z) + 0.02f;
        float collarTop = VisibleVertices(jacket).Where(v => MathF.Abs(v.Position.X) <= neckHalfWidth + 0.02f
            && v.Position.Z >= near && v.Position.Z <= far).Max(v => v.Position.Y);
        float overlap = collarTop - neckBottom;
        Console.WriteLine(FormattableString.Invariant($"{sex}{lod} face 9399 delta=0.000 mm and identical DDS, neck {seam.Length} matched positions/weights, max gap={seam.Max(join => join.Gap) * 1000:F3} mm, collar to neck-ring height delta={overlap * 1000:F3} mm; b0001 bridges collar to face"));
    }

    private static void VerifyGlass(string name, FLVER2 model, TPF textures, string stem, int vertices, int triangles)
    {
        var glass = CheckMesh(model, stem, vertices, triangles);
        var material = model.Materials[glass.MaterialIndex];
        Require(material.MTD == FlverBuilder.ErCamsnAlphaBlendMtd
            && material.Textures.All(t => t.ParamName.StartsWith("C_AMSN__Alpha_", StringComparison.Ordinal)),
            $"{name} glass did not bind the native alpha-blending material and samplers");
        var albedo = textures.Textures.Single(t => t.Name == stem + "_a");
        Require(albedo.Format == DdsEncoder.TpfFormatBc7Srgb
            && BinaryPrimitives.ReadUInt32LittleEndian(albedo.Bytes.AsSpan(128)) == 99,
            $"{name} glass albedo requires BC7 SRGB with multibit alpha");
        var (rgba, width, height) = DdsEncoder.DecodeBc7DdsToRgba8(albedo.Bytes);
        int opaque = 0, transparent = 0, fractional = 0;
        int low = 255, high = 0;
        var indices = Indices(glass);
        for (int i = 0; i < indices.Count; i += 3)
        {
            Vector3 a = glass.Vertices[indices[i]].UVs[0], b = glass.Vertices[indices[i + 1]].UVs[0],
                c = glass.Vertices[indices[i + 2]].UVs[0];
            for (int row = 0; row <= 8; row++)
            for (int col = 0; col <= 8 - row; col++)
            {
                Vector3 uv = a + (b - a) * (col / 8f) + (c - a) * (row / 8f);
                int x = (int)((uv.X - MathF.Floor(uv.X)) * width);
                int y = (int)((uv.Y - MathF.Floor(uv.Y)) * height);
                byte alpha = rgba[4 * (y * width + x) + 3];
                if (alpha <= 5) transparent++;
                else if (alpha >= 250) opaque++;
                else fractional++;
                low = Math.Min(low, alpha);
                high = Math.Max(high, alpha);
            }
        }
        Require(fractional > 0 && opaque < 0.35 * (opaque + transparent + fractional),
            $"{name} glass UV surface lost the translucent lens");
        Console.WriteLine($"{name} {stem}: {Path.GetFileName(material.MTD)} BC7 alpha={low}..{high}/255, UV samples clear={transparent}, fractional={fractional}, opaque={opaque}");
    }

    private static void CompareTextures(TPF a, string left, TPF b, string right)
    {
        foreach (string channel in new[] { "_a", "_m", "_n" })
            Require(a.Textures.Single(t => t.Name == left + channel).Bytes.AsSpan()
                .SequenceEqual(b.Textures.Single(t => t.Name == right + channel).Bytes),
                $"Texture difference {left}/{right} {channel}");
    }

    internal static FLVER2.Mesh Mesh(FLVER2 model, string stem) =>
        model.Meshes.Single(mesh => model.Materials[mesh.MaterialIndex].Name == stem);

    private static FLVER2.Mesh CheckMesh(FLVER2 model, string stem, int vertices, int triangles)
    {
        var mesh = Mesh(model, stem);
        Require(mesh.Vertices.Count == vertices && Indices(mesh).Count == triangles * 3, $"Geometry drift in {stem}");
        return mesh;
    }

    internal static List<int> Indices(FLVER2.Mesh mesh) => mesh.FaceSets.Single(face => face.Flags == 0).Indices;
    internal static IEnumerable<FLVER.Vertex> VisibleVertices(FLVER2.Mesh mesh) =>
        Indices(mesh).Distinct().Select(i => mesh.Vertices[i]);
    internal static IEnumerable<(Vector3 A, Vector3 B, Vector3 C)> Triangles(FLVER2.Mesh mesh) =>
        Indices(mesh).Chunk(3).Select(tri =>
            (mesh.Vertices[tri[0]].Position, mesh.Vertices[tri[1]].Position, mesh.Vertices[tri[2]].Position));

    private static IEnumerable<(string Bone, float Weight)> VertexWeights(FLVER2 model, FLVER.Vertex vertex) =>
        Enumerable.Range(0, 4).Where(i => vertex.BoneWeights[i] > 0)
            .Select(i => (model.Nodes[vertex.BoneIndices[i]].Name, vertex.BoneWeights[i])).OrderBy(pair => pair.Name);

    internal static Dictionary<string, float> Weights(FLVER2 model, FLVER2.Mesh mesh) =>
        VisibleVertices(mesh).SelectMany(v => VertexWeights(model, v)).GroupBy(lane => lane.Bone)
            .ToDictionary(group => group.Key, group => group.Sum(lane => lane.Weight));

    internal static void Require(bool condition, string message)
    {
        if (!condition)
            throw new InvalidDataException(message);
    }
}
