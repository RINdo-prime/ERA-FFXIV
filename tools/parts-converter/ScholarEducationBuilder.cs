using System.Text.Json;
using SoulsFormats;

namespace PartsConverter;

internal static class ScholarEducationBuilder
{
    private const string Source = "chara/equipment/e0780";
    private const string Skin = "189,148,123";
    private const string SourceStem = "FFXIV_C0101E0780";
    internal const string FaceStem = "FFXIV_C0101F0007_FAC";
    internal const string HairStem = "FFXIV_C0101H0149_HIR";
    internal const string TorsoStem = "FFXIV_C0101B0001";
    internal const string HatStem = SourceStem + "_MET_A";
    internal const string LensStem = SourceStem + "_MET_B";
    internal const string JacketStem = SourceStem + "_TOP_A";
    internal const string BottleStem = SourceStem + "_TOP_B";
    internal const string GlovesStem = SourceStem + "_GLV";
    internal const string ShortsStem = SourceStem + "_DWN";
    internal const string BootsStem = SourceStem + "_SHO";
    internal static readonly string[] Sexes = ["m", "f"];
    internal static readonly string[] Lods = ["", "_l"];
    internal static readonly (string Prefix, ArmorSlot Slot, int Donor)[] Slots =
        [("hd", ArmorSlot.Head, 1400), ("bd", ArmorSlot.Body, 1420), ("am", ArmorSlot.Arms, 1360), ("lg", ArmorSlot.Legs, 1250)];

    internal static string PartName(string prefix, string sex, string lod, int id = 9380) =>
        $"{prefix}_{sex}_{id}{lod}.partsbnd.dcx";

    internal static IEnumerable<string> Names() =>
        from sex in Sexes from slot in Slots from lod in Lods select PartName(slot.Prefix, sex, lod);

    internal static void Build(string stage, string output, string ffxiv, Action<string[]> extract,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor, string? seraphismParts = null)
    {
        BuildParts(stage, output, ffxiv, extract, readDonor);
        ScholarEducationReadback.Verify(seraphismParts ?? output, output);
    }

    internal static void BuildParts(string stage, string output, string ffxiv, Action<string[]> extract,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        string models = Directory.CreateDirectory(output).FullName;
        if (Names().Any(name => File.Exists(Path.Combine(models, name))))
            throw new IOException("A 9380 destination already exists.");
        string source = Directory.CreateDirectory(Path.Combine(stage, "source")).FullName;
        VerifyNativeAlphaMaterial(readDonor);
        var inputs = ExtractSources(source, ffxiv, extract);
        Parallel.ForEach(Sexes, sex => BuildBodyType(models, sex, inputs, readDonor));
    }

    private static void VerifyNativeAlphaMaterial(Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        const string path = "/material/allmaterial.matbinbnd.dcx";
        var (data, _) = readDonor(path, path);
        if (data is null)
            throw new InvalidDataException($"Missing native {path}");
        const string material = "C[c2180]_Eyebrow_Transparence.matbin";
        var entry = BND4.Read(data).Files.Single(file => Path.GetFileName(file.Name) == material);
        var template = MATBIN.Read(entry.Bytes);
        var alphaRef = (int[])template.Params.Single(p => p.Name == "g_AlphaRef").Value;
        ScholarEducationReadback.Require(template.SourcePath == FlverBuilder.ErCamsnAlphaBlendMtd
            && Path.GetFileName(template.ShaderPath) == "C[AMSN]_Alpha.spx"
            && template.Params.Single(p => p.Name == "g_BlendMode").Value is 2
            && alphaRef.SequenceEqual([1, 0]), "Native material has an unexpected alpha-test or blend mode");
        Console.WriteLine($"Native {material} blend=2 alphaRef={string.Join(',', alphaRef)}");
    }

    private static Dictionary<ArmorSlot, FlverBuilder.SlotBundleInput[]> ExtractSources(
        string source, string ffxiv, Action<string[]> extract)
    {
        void Extract(string slot, int i, string? hide = null)
        {
            extract([
                "--ffxiv-root", ffxiv, "--mdl", $"{Source}/model/c0101e0780_{slot}.mdl",
                "--imc", $"{Source}/e0780.imc", "--imc-part", i.ToString(), "--variant", "1",
                "--keep-skin-meshes", "--skin-rgb", Skin, "--out-dir", source,
                "--prefix", hide is null ? slot : $"{slot}_{hide}",
                ..hide is null ? [] : new[] { "--hide-attr", hide },
            ]);
        }
        string[] slots = ["met", "top", "glv", "dwn", "sho"];
        for (int i = 0; i < slots.Length; i++)
            Extract(slots[i], i);
        Extract("dwn", 3, "atr_hiz");
        Extract("dwn", 3, "atr_sne");
        extract(["--ffxiv-root", ffxiv, ..AppearanceAttireBuilder.WolFaceReaderArgs(source, Skin)]);
        extract([
            "--ffxiv-root", ffxiv, "--mdl", "chara/human/c0101/obj/hair/h0149/model/c0101h0149_hir.mdl",
            "--variant", "1", "--apply-shape", "shp_hib", "--hair-rgb", "74,38,26",
            "--out-dir", source, "--prefix", "hair",
        ]);
        // Use the same b0001 chest/back partition as 9399 so the real face/neck seam is identical.
        extract([
            "--ffxiv-root", ffxiv, "--mdl", "chara/equipment/e8101/model/c0101e8101_top.mdl",
            "--imc", "chara/equipment/e8101/e8101.imc", "--imc-part", "1", "--variant", "1",
            "--keep-skin-meshes", "--skin-rgb", Skin, "--out-dir", source, "--prefix", "seraphism_top",
        ]);
        string Manifest(string name) => Path.Combine(source, name + "_manifest.json");
        var robe = FlverBuilder.LoadManifest(Manifest("seraphism_top"));
        SeraphismSkin.Split(source, robe, robe.Meshes.Single(m => m.MtrlPath.EndsWith("/mt_c0101b0001_a.mtrl")));

        FlverBuilder.SlotBundleInput Material(string slot, char material, string stem, bool blend = false)
        {
            var bundle = FlverBuilder.LoadManifest(Manifest(slot));
            var mesh = bundle.Meshes.Single(m => m.MtrlPath == $"{Source}/material/v0001/mt_c0101e0780_{slot}_{material}.mtrl");
            string manifest = Manifest($"{slot}_{material}");
            File.WriteAllText(manifest, JsonSerializer.Serialize(bundle with { Meshes = [mesh] }));
            if (blend)
            {
                string materialPath = Path.Combine(source, $"{slot}_{material}.mtrl");
                extract(["--ffxiv-root", ffxiv, "--extract", $"{mesh.MtrlPath}={materialPath}"]);
                ScholarEducationReadback.Require(File.ReadAllBytes(materialPath).AsSpan().IndexOf("characterglass.shpk"u8) >= 0,
                    $"Expected native characterglass.shpk in {mesh.MtrlPath}");
            }
            return new(manifest, stem, blend);
        }
        return new()
        {
            [ArmorSlot.Head] = [Material("met", 'a', HatStem), Material("met", 'b', LensStem, blend: true),
                new(Manifest("wol_face"), FaceStem), new(Manifest("hair"), HairStem)],
            [ArmorSlot.Body] = [Material("top", 'a', JacketStem), Material("top", 'b', BottleStem, blend: true),
                new(Manifest("b0001_torso"), TorsoStem)],
            [ArmorSlot.Arms] = [new(Manifest("glv"), GlovesStem)],
            [ArmorSlot.Legs] = [new(AppearanceAttireBuilder.CombineTrouserCuts(source, source), ShortsStem),
                new(Manifest("sho"), BootsStem)],
        };
    }

    private static void BuildBodyType(string output, string sex,
        Dictionary<ArmorSlot, FlverBuilder.SlotBundleInput[]> inputs,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        const string facePath = "/parts/fc_m_0000.partsbnd.dcx";
        BinderInput face = readDonor(facePath, "").Hi ?? throw new FileNotFoundException(facePath);
        foreach (var (prefix, slot, id) in Slots)
        {
            var (hi, lo) = SeraphismAttireBuilder.ReadDonorPair(readDonor, prefix, slot == ArmorSlot.Body ? sex : "m", id);
            string stem = $"{prefix}_{sex}_9380".ToUpperInvariant();
            FlverBuilder.BuildSlotArmorPartsBnd(inputs[slot], slot, hi, lo, face,
                Path.Combine(output, PartName(prefix, sex, "")), Path.Combine(output, PartName(prefix, sex, "_l")),
                customClothHook: FitAndCompact, renameInternalPartStem: stem, appendUncoveredLimbSkin: false,
                applyHangingSleeveFlap: false, preserveNativeSkin: true, applyHangingSleeveBoneSplit: false,
                prepareSkeleton: slot == ArmorSlot.Body ? (model, _) => VerifyJacketBones(model) : null);
        }
    }

    private static void VerifyJacketBones(FLVER2 model)
    {
        foreach (string name in new[] { "Pelvis", "L_Thigh", "R_Thigh", "Spine2", "L_Clavicle", "R_Clavicle" })
            ScholarEducationReadback.Require(model.Nodes.Any(n => n.Name == name && SeraphismSkeleton.Active(n)),
                $"Native jacket donor is missing active {name}");
    }

    private static void FitAndCompact(BND4 binder, FLVER2 model, ArmorSlot slot, bool lod)
    {
        binder.Files.RemoveAll(file => file.ID is not (100 or 200));
        model.Dummies.Clear();
        if (slot == ArmorSlot.Head)
            ScholarEducationFit.FitHair(model);
        if (slot == ArmorSlot.Legs)
            ScholarEducationFit.CompactTrimmedSkin(ScholarEducationReadback.Mesh(model, ShortsStem + "_1"));
        SeraphismSkeleton.Compact(model);
    }

}
