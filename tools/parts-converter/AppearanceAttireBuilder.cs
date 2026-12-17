using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text.Json;
using SoulsFormats;

namespace PartsConverter;

internal static class AppearanceAttireBuilder
{
    private const string Face = "FFXIV_RDM_C0101F0007_FAC";
    private const string Hair = "FFXIV_RDM_C0101H0149_HIR";
    private const string Hat = "FFXIV_RDM_C0101E0378_MET";

    internal static string[] WolFaceReaderArgs(string directory, string skinRgb) =>
    [
        "--mdl", "chara/human/c0101/obj/face/f0007/model/c0101f0007_fac.mdl",
        "--variant", "1",
        "--hide-attr", "atr_fv_a", "--hide-attr", "atr_fv_b", "--hide-attr", "atr_fv_c",
        "--hide-attr", "atr_fv_d", "--hide-attr", "atr_fv_e", "--hide-attr", "atr_fv_f",
        "--hide-attr", "atr_fv_g", "--skin-rgb", skinRgb,
        "--hair-rgb", "74,38,26", "--iris-rgb", "110,152,184",
        "--out-dir", directory, "--prefix", "wol_face",
    ];

    public static void Build(string samuraiParts, string parts, string work, BinderInput nativeFace, Action<string[]> extract,
        string? auditDirectory = null)
    {
        const string equip = "chara/equipment/e0378";
        string source = Directory.CreateDirectory(Path.Combine(work, "source")).FullName;
        void ExtractSlot(string slot, int part, string prefix, string? hide = null)
        {
            string[] filters = hide is null ? [] : ["--hide-attr", hide];
            extract(["--mdl", $"{equip}/model/c0101e0378_{slot}.mdl", "--imc", $"{equip}/e0378.imc",
                "--imc-part", part.ToString(System.Globalization.CultureInfo.InvariantCulture), "--variant", "1",
                "--prefix", prefix, "--out-dir", source, .. filters]);
        }

        ExtractSlot("met", 0, "met");
        ExtractSlot("top", 1, "top");
        ExtractSlot("glv", 2, "glv_atr_arm", "atr_arm");
        ExtractSlot("dwn", 3, "dwn");
        ExtractSlot("dwn", 3, "dwn_atr_hiz", "atr_hiz");
        ExtractSlot("dwn", 3, "dwn_atr_sne", "atr_sne");
        ExtractSlot("sho", 4, "sho");
        extract(WolFaceReaderArgs(source, "189,148,123"));
        extract(["--mdl", "chara/human/c0101/obj/hair/h0149/model/c0101h0149_hir.mdl",
            "--variant", "1", "--apply-shape", "shp_hib", "--hide-attr", "atr_kam", "--hair-rgb", "74,38,26",
            "--out-dir", source, "--prefix", "wol_hair_masked"]);

        string Pants() => CombineTrouserCuts(source, work);
        FlverBuilder.SlotBundleInput Input(string name, string stem) =>
            new(Path.Combine(source, $"{name}_manifest.json"), stem);
        (string Prefix, ArmorSlot Slot, FlverBuilder.SlotBundleInput[] Inputs)[] slots =
        [
            ("hd", ArmorSlot.Head, [Input("met", Hat), Input("wol_face", Face), Input("wol_hair_masked", Hair)]),
            ("bd", ArmorSlot.Body, [Input("top", "FFXIV_RDM_C0101E0378_TOP")]),
            ("am", ArmorSlot.Arms, [Input("glv_atr_arm", "FFXIV_RDM_C0101E0378_GLV")]),
            ("lg", ArmorSlot.Legs, [new(Pants(), "FFXIV_RDM_C0101E0378_DWN"), Input("sho", "FFXIV_RDM_C0101E0378_SHO")]),
        ];
        var audit = new List<string>
        {
            "SAM 9360  newly generated type-A 1360 payloads with renamed binder paths",
            "RDM 9378  e0378 c0101 v0001; native atr_arm glove trim, native atr_hiz and atr_sne trouser trims",
            "RDM head  met + f0007 + h0149 masked; native #04# neck kept by the render mask",
            "RDM body  baked neck collar from native #05#; no baked native hand, foot or shin skin",
            "LOD       accepted SAM geometry and textures preserved; RDM reuses rigged geometry with reduced DDS dimensions",
        };
        var outputs = new List<string>();
        foreach (var (prefix, slot, inputs) in slots)
        {
            string hiDonor = PartPath(samuraiParts, prefix, 1360, "");
            string loDonor = PartPath(samuraiParts, prefix, 1360, "_l");
            string hiRdm = PartPath(work, prefix, 9378, "");
            string loRdm = PartPath(work, prefix, 9378, "_l");
            FlverBuilder.BuildSlotArmorPartsBnd(inputs, slot, hiDonor, loDonor, nativeFace, hiRdm, loRdm,
                skinCustomizeRgb: (189, 148, 123), appendUncoveredLimbSkin: false, applyHangingSleeveFlap: false,
                allowDonorMeshNodes: slot == ArmorSlot.Body);
            foreach (string suffix in new[] { "", "_l" })
            {
                string donorPath = PartPath(samuraiParts, prefix, 1360, suffix);
                string sam = PartPath(work, prefix, 9360, suffix);
                string rdm = PartPath(work, prefix, 9378, suffix);
                string stem = prefix.ToUpperInvariant() + "_M_";
                W14aPartsReadback.Rename(donorPath, sam, stem + "1360", stem + "9360");
                W14aPartsReadback.Rename(rdm, rdm, stem + "1360", stem + "9378");
                VerifyPart(donorPath, sam, prefix, 9360, slot, audit);
                VerifyPart(donorPath, rdm, prefix, 9378, slot, audit);
                outputs.AddRange([sam, rdm]);
            }
            VerifyLodPair(hiRdm, loRdm);
        }

        Directory.CreateDirectory(parts);
        foreach (string path in outputs)
            File.Move(path, Path.Combine(parts, Path.GetFileName(path)), overwrite: true);
        foreach (string line in audit) Console.WriteLine(line);
        if (auditDirectory is not null)
        {
            File.WriteAllLines(Path.Combine(auditDirectory, "attire.sha256"), outputs.Select(path =>
                $"{Hash(File.ReadAllBytes(Path.Combine(parts, Path.GetFileName(path))))}  parts/{Path.GetFileName(path)}"));
            File.WriteAllLines(Path.Combine(auditDirectory, "attire-readback.log"), audit);
        }
        Console.WriteLine($"Verified {outputs.Count} attire parts in {parts}");
    }

    private static string PartPath(string dir, string prefix, int id, string suffix) =>
        Path.Combine(dir, $"{prefix}_m_{id}{suffix}.partsbnd.dcx");

    internal static string CombineTrouserCuts(string source, string work)
    {
        IntermediateBundle Load(string name) => FlverBuilder.LoadManifest(Path.Combine(source, $"{name}_manifest.json"));
        var trousers = Load("dwn");
        var cuts = new[] { Load("dwn_atr_hiz"), Load("dwn_atr_sne") };
        var meshes = trousers.Meshes.Select(mesh => CombineMeshCuts(mesh, cuts, source, work)).ToArray();
        Require(meshes.Zip(trousers.Meshes).Any(pair => pair.First.IndexCount < pair.Second.IndexCount),
            "Native trouser trims did not remove any faces");
        string manifest = Path.Combine(work, "dwn_with_boots_manifest.json");
        File.WriteAllText(manifest, JsonSerializer.Serialize(trousers with { Meshes = meshes }));
        return manifest;
    }

    private static IntermediateMesh CombineMeshCuts(IntermediateMesh mesh, IntermediateBundle[] cuts, string source, string work)
    {
        string Geometry(IntermediateMesh m) => Path.Combine(source, m.GeomFile);
        byte[] original = File.ReadAllBytes(Geometry(mesh));
        int position = 8 + 120 * mesh.VertexCount;

        IEnumerable<(ushort A, ushort B, ushort C)> Triangles(byte[] geometry)
        {
            Require((geometry.Length - position) % 6 == 0, "Trouser index stream is not a triangle list");
            for (int i = position; i < geometry.Length; i += 6)
            {
                yield return (BinaryPrimitives.ReadUInt16LittleEndian(geometry.AsSpan(i)),
                    BinaryPrimitives.ReadUInt16LittleEndian(geometry.AsSpan(i + 2)),
                    BinaryPrimitives.ReadUInt16LittleEndian(geometry.AsSpan(i + 4)));
            }
        }

        var allowed = cuts.Select(bundle =>
        {
            var cutMesh = bundle.Meshes.Single(candidate => candidate.MeshIndex == mesh.MeshIndex
                && candidate.MtrlPath == mesh.MtrlPath);
            byte[] cut = File.ReadAllBytes(Geometry(cutMesh));
            Require(cut.AsSpan(8, position - 8).SequenceEqual(original.AsSpan(8, position - 8)),
                $"Trouser attribute trim changes vertex order in mesh {mesh.MeshIndex}");
            return Triangles(cut).CountBy(triangle => triangle).ToDictionary();
        }).ToArray();

        string geom = Path.Combine(work, $"dwn_with_boots_m{mesh.MeshIndex}_geom.bin");
        int indices = 0;
        using (var writer = new BinaryWriter(File.Create(geom)))
        {
            writer.Write(original, 0, position);
            foreach (var tri in Triangles(original))
            {
                bool keep = true;
                foreach (var mask in allowed)
                {
                    int remaining = mask.GetValueOrDefault(tri);
                    if (remaining == 0) keep = false;
                    else mask[tri] = remaining - 1;
                }
                if (!keep) continue;
                writer.Write(tri.A);
                writer.Write(tri.B);
                writer.Write(tri.C);
                indices += 3;
            }
            writer.BaseStream.Position = 4;
            writer.Write(indices);
        }
        Require(allowed.All(mask => mask.Values.All(remaining => remaining == 0)), "Native trouser trims are not subsets of the baseline");
        Require(indices > 0 && indices <= mesh.IndexCount, "Native trouser trim removed a full mesh");
        Console.WriteLine($"dwn mesh {mesh.MeshIndex}: {mesh.IndexCount / 3} -> {indices / 3} triangles");
        return mesh with
        {
            GeomFile = geom,
            IndexCount = indices,
            AlbedoFile = Path.Combine(source, mesh.AlbedoFile),
            MetallicFile = Path.Combine(source, mesh.MetallicFile),
            NormalFile = Path.Combine(source, mesh.NormalFile),
        };
    }

    private static void VerifyPart(string donorPath, string path, string prefix, int id, ArmorSlot slot, List<string> audit)
    {
        SelfTests.VerifyArmorPartsBndReadBack(donorPath, path, expectCollarSkin: slot == ArmorSlot.Body);
        var donor = BND4.Read(donorPath);
        var binder = BND4.Read(path);
        var flver = FLVER2.Read(binder.Files.Single(file => file.ID == 200).Bytes);
        var tpf = TPF.Read(binder.Files.Single(file => file.ID == 100).Bytes);
        bool samurai = id == 9360;
        string memberStem = $"{prefix.ToUpperInvariant()}_M_{id}";
        Require(binder.Files.Select(file => file.ID).SequenceEqual(donor.Files.Select(file => file.ID)), $"Member IDs changed in {path}");
        audit.Add("");
        audit.Add($"{Path.GetFileName(path)}  sha256={Hash(File.ReadAllBytes(path))}  compression={binder.Compression}");
        foreach (var (entry, baseline) in binder.Files.Zip(donor.Files))
        {
            Require(entry.Name.Contains(memberStem, StringComparison.OrdinalIgnoreCase), $"Wrong member path {entry.Name}");
            if (samurai || (!entry.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase) && entry.ID is not (100 or 200)))
                Require(entry.Bytes.Span.SequenceEqual(baseline.Bytes.Span), $"Donor payload changed for {entry.Name}");
            audit.Add($"  member {entry.ID}  {entry.Name}  {entry.Bytes.Length} bytes  sha256={Hash(entry.Bytes.Span)}");
        }

        var names = tpf.Textures.Select(tex => tex.Name).ToHashSet(StringComparer.OrdinalIgnoreCase);
        foreach (var tex in tpf.Textures)
        {
            Require(tex.Bytes.AsSpan(0, 4).SequenceEqual("DDS "u8), $"Invalid TPF DDS {tex.Name}");
            var (w, h) = Dimensions(tex.Bytes);
            audit.Add($"  texture {tex.Name}  {w}x{h}  mips={tex.Mipmaps}  tpfFormat={tex.Format}");
        }
        foreach (var mat in flver.Materials)
        {
            Require(mat.Textures.All(tex => names.Contains(Path.GetFileNameWithoutExtension(tex.Path))),
                $"Missing TPF material dependency for {mat.Name} in {path}");
        }
        audit.Add($"  flver 0x{flver.Header.Version:X}  {flver.Nodes.Count} bones  {flver.Dummies.Count} dummies");
        foreach (var mesh in flver.Meshes)
        {
            var mat = flver.Materials[mesh.MaterialIndex];
            Require(mesh.FaceSets.Any(fs => fs.Flags == FLVER2.FaceSet.FSFlags.None), $"Missing primary face set in {path} {mat.Name}");
            var drawn = mesh.FaceSets.First(fs => fs.Flags == FLVER2.FaceSet.FSFlags.None).Triangulate(true);
            foreach (var fs in mesh.FaceSets)
                Require(fs.Triangulate(true).All(index => index >= 0 && index < mesh.Vertices.Count),
                    $"Invalid face index in {path} {mat.Name}");
            int disabledWeights = 0;
            float maxWeightError = 0;
            foreach (var vertex in mesh.Vertices)
            {
                float sum = 0f;
                for (int i = 0; i < 4; i++)
                {
                    float weight = vertex.BoneWeights[i];
                    sum += weight;
                    if (weight > 0.001f && flver.Nodes[vertex.BoneIndices[i]].Flags.HasFlag(FLVER.Node.NodeFlags.Disabled))
                        disabledWeights++;
                }
                maxWeightError = MathF.Max(maxWeightError, MathF.Abs(sum - 1f));
            }
            if (!samurai)
                Require(disabledWeights == 0, $"{mat.Name} has weights on Disabled nodes");
            audit.Add(FormattableString.Invariant($"  mesh {mat.Name}  verts={mesh.Vertices.Count} renderedVerts={drawn.Distinct().Count()} tris={drawn.Count / 3} faceSets={mesh.FaceSets.Count} maxWeightError={maxWeightError:F6} disabledWeights={disabledWeights}"));
        }
        if (!samurai && slot == ArmorSlot.Head)
            VerifyRedMageHead(flver, audit);
    }

    private static void VerifyRedMageHead(FLVER2 flver, List<string> audit)
    {
        string[] required = [$"{Hat}_0", $"{Hat}_1", $"{Face}_0", $"{Face}_1", $"{Face}_2", Hair];
        Require(flver.Materials.Select(mat => mat.Name).SequenceEqual(required), "RDM head does not contain the intended hat, face and clipped hair");
        var face = flver.Meshes.Single(mesh => flver.Materials[mesh.MaterialIndex].Name == $"{Face}_0");
        var hair = flver.Meshes.Single(mesh => flver.Materials[mesh.MaterialIndex].Name == Hair);
        float front = face.Vertices.Min(v => v.Position.Y);
        float nape = face.Vertices.Where(v => v.Position.Z > 0.045f).Min(v => v.Position.Y);
        Require(front <= 1.495f && nape <= 1.522f, $"RDM neck skirt does not reach native #04# ({front}, {nape})");
        Require(flver.Nodes.Any(node => node.Name == "Head" && !node.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled)),
            "RDM head has no active Head bone");
        Require(flver.Materials[hair.MaterialIndex].MTD == FlverBuilder.ErCamsnAlphaEdgeMtd, "RDM hair lost alpha-cutout shader");
        Require(hair.FaceSets.All(fs => fs.Triangulate(true).Count == 741), "RDM head lost native h0149 mask");
        audit.Add(FormattableString.Invariant($"  #04# neck skirt  front={front:F4}m nape={nape:F4}m"));
    }

    internal static void VerifyLodPair(string hiPath, string loPath)
    {
        (FLVER2 Mesh, TPF Textures) Read(string path)
        {
            var bnd = BND4.Read(path);
            return (FLVER2.Read(bnd.Files.Single(f => f.ID == 200).Bytes), TPF.Read(bnd.Files.Single(f => f.ID == 100).Bytes));
        }
        var hi = Read(hiPath);
        var lo = Read(loPath);
        Require(hi.Mesh.Materials.Select(m => m.Name).SequenceEqual(lo.Mesh.Materials.Select(m => m.Name)), $"LOD materials differ for {hiPath}");
        Require(hi.Textures.Textures.Select(t => t.Name).SequenceEqual(lo.Textures.Textures.Select(t => t.Name)), $"LOD TPF names differ for {hiPath}");
        foreach (var (full, half) in hi.Textures.Textures.Zip(lo.Textures.Textures))
        {
            var (w, h) = Dimensions(full.Bytes);
            Require(Dimensions(half.Bytes) == (Math.Max(1, w / 2), Math.Max(1, h / 2)), $"Incorrect dimensions for LOD texture {half.Name}");
        }
    }

    private static (int Width, int Height) Dimensions(byte[] dds) =>
        (BinaryPrimitives.ReadInt32LittleEndian(dds.AsSpan(16)), BinaryPrimitives.ReadInt32LittleEndian(dds.AsSpan(12)));

    private static string Hash(ReadOnlySpan<byte> bytes) => Convert.ToHexStringLower(SHA256.HashData(bytes));

    private static void Require(bool condition, string message)
    {
        if (!condition)
            throw new InvalidDataException(message);
    }
}
