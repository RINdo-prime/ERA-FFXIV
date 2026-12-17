using System.Security.Cryptography;
using SoulsFormats;

namespace PartsConverter;

/// Builds 3.0 Heavensward Dark Knight Deathbringer (`w1501/b0037/v01` -> `wp_a_9450`) and
/// Chaos AF2 (`e0264/v01` -> `{hd,bd,am,lg}_{m,f}_9370`) dual-body-type packages while
/// preserving 100% native Elden Ring character faces/hair (`preserveNativeSkin: true`, no FFXIV face).
internal static class DarkKnightChaosBuilder
{
    private const string WeaponRoot = "chara/weapon/w1501/obj/body/b0037";
    private const string WeaponMdl = WeaponRoot + "/model/w1501b0037.mdl";
    private const string WeaponImc = WeaponRoot + "/b0037.imc";
    private const string ArmorRoot = "chara/equipment/e0264";
    internal const string WeaponStem = "FFXIV_W1501B0037";
    internal const string HelmStem = "FFXIV_C0101E0264_MET";
    internal const string BodyStem = "FFXIV_C0101E0264_TOP";
    internal const string ArmsStem = "FFXIV_C0101E0264_GLV";
    internal const string LegsStem = "FFXIV_C0101E0264_DWN";
    internal const string FeetStem = "FFXIV_C0101E0264_SHO";
    internal const int ArmorVirtualId = 9370;

    internal static readonly string[] Sexes = ["m", "f"];
    internal static readonly string[] Lods = ["", "_l"];
    internal static readonly (string Prefix, ArmorSlot Slot, int Donor)[] Slots =
        [("hd", ArmorSlot.Head, 1400), ("bd", ArmorSlot.Body, 1420), ("am", ArmorSlot.Arms, 1360), ("lg", ArmorSlot.Legs, 1250)];

    internal static string ArmorPartName(string prefix, string sex, string lod) =>
        $"{prefix}_{sex}_{ArmorVirtualId}{lod}.partsbnd.dcx";

    internal static IEnumerable<string> ArmorNames() =>
        from sex in Sexes from slot in Slots from lod in Lods select ArmorPartName(slot.Prefix, sex, lod);

    internal static IEnumerable<string> WeaponNames() =>
        ["wp_a_9450.partsbnd.dcx", "wp_a_9450_l.partsbnd.dcx"];

    internal static IEnumerable<string> AllNames() => WeaponNames().Concat(ArmorNames());

    internal static void Build(
        string stage, string output,
        string ffxiv,
        string regulationPath,
        Action<string[]> extract,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        string source = Directory.CreateDirectory(Path.Combine(stage, "source")).FullName;
        string models = Directory.CreateDirectory(output).FullName;

        string rawWeaponMdl = Path.Combine(source, "w1501b0037.mdl");
        extract(["--ffxiv-root", ffxiv, "--extract", $"{WeaponMdl}={rawWeaponMdl}"]);
        extract([
            "--ffxiv-root", ffxiv, "--mdl", WeaponMdl, "--imc", WeaponImc,
            "--variant", "1", "--out-dir", source, "--prefix", "deathbringer",
        ]);
        GreatswordBuilder.Build(
            Path.Combine(source, "deathbringer_manifest.json"),
            regulationPath,
            rawWeaponMdl,
            models,
            readDonor,
            bladeTexStem: WeaponStem);

        var armorInputs = ExtractArmorSources(source, ffxiv, extract);
        foreach (string sex in Sexes)
            BuildArmorBodyType(models, sex, armorInputs, readDonor);

        DarkKnightChaosReadback.Verify(models);
    }

    private static Dictionary<ArmorSlot, FlverBuilder.SlotBundleInput[]> ExtractArmorSources(
        string source, string ffxiv, Action<string[]> extract)
    {
        void ExtractSlot(string slot, int part, string prefix, string[]? hideAttrs = null, string[]? applyShapes = null)
        {
            var args = new List<string>
            {
                "--ffxiv-root", ffxiv,
                "--mdl", $"{ArmorRoot}/model/c0101e0264_{slot}.mdl",
                "--imc", $"{ArmorRoot}/e0264.imc",
                "--imc-part", part.ToString(),
                "--variant", "1",
                "--out-dir", source,
                "--prefix", prefix,
            };
            if (applyShapes is not null)
            {
                foreach (string shp in applyShapes)
                {
                    args.Add("--apply-shape");
                    args.Add(shp);
                }
            }
            if (hideAttrs is not null)
            {
                foreach (string attr in hideAttrs)
                {
                    args.Add("--hide-attr");
                    args.Add(attr);
                }
            }
            extract(args.ToArray());
        }

        ExtractSlot("met", 0, "met");
        // Hide only forearm bare-skin patch (`atr_hij`); retain `atr_ude` (2509t) upper-arm/elbow chainmail
        // sleeves so shoulder-to-gauntlet coverage overlaps >= 120mm with zero arm/elbow gaps.
        ExtractSlot("top", 1, "top", hideAttrs: ["atr_hij"]);
        ExtractSlot("glv", 2, "glv");
        // Hide only lower shin (`atr_sne`); retain `atr_hiz` (396t) thigh/knee plates and apply `shp_hiz`
        // to tuck lower trouser cuffs cleanly inside `e0264_sho` sabaton greaves (>= 120mm overlap, zero poke-through).
        ExtractSlot("dwn", 3, "dwn", hideAttrs: ["atr_sne"], applyShapes: ["shp_hiz"]);
        ExtractSlot("sho", 4, "sho");

        string Manifest(string name) => Path.Combine(source, name + "_manifest.json");
        return new()
        {
            [ArmorSlot.Head] = [new(Manifest("met"), HelmStem)],
            [ArmorSlot.Body] = [new(Manifest("top"), BodyStem)],
            [ArmorSlot.Arms] = [new(Manifest("glv"), ArmsStem)],
            [ArmorSlot.Legs] = [new(Manifest("dwn"), LegsStem), new(Manifest("sho"), FeetStem)],
        };
    }

    private static void BuildArmorBodyType(
        string output,
        string sex,
        Dictionary<ArmorSlot, FlverBuilder.SlotBundleInput[]> inputs,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readDonor)
    {
        const string facePath = "/parts/fc_m_0000.partsbnd.dcx";
        BinderInput face = readDonor(facePath, "").Hi ?? throw new FileNotFoundException(facePath);
        foreach (var (prefix, slot, donorId) in Slots)
        {
            var (hi, lo) = SeraphismAttireBuilder.ReadDonorPair(
                readDonor, prefix, slot == ArmorSlot.Body ? sex : "m", donorId);
            string stem = $"{prefix}_{sex}_{ArmorVirtualId}".ToUpperInvariant();
            FlverBuilder.BuildSlotArmorPartsBnd(
                inputs[slot],
                slot,
                hi,
                lo,
                face,
                Path.Combine(output, ArmorPartName(prefix, sex, "")),
                Path.Combine(output, ArmorPartName(prefix, sex, "_l")),
                isFemale: false,
                customClothHook: StripAndCompact,
                renameInternalPartStem: stem,
                appendUncoveredLimbSkin: false,
                applyHangingSleeveFlap: false,
                preserveNativeSkin: true,
                applyHangingSleeveBoneSplit: false,
                prepareSkeleton: slot == ArmorSlot.Body ? (model, _) => VerifyBodyBones(model) : null);
        }
    }

    private static void VerifyBodyBones(FLVER2 model)
    {
        foreach (string bone in new[] { "Pelvis", "L_Thigh", "R_Thigh", "Spine2", "L_Clavicle", "R_Clavicle", "L_UpperArm", "R_UpperArm" })
            DarkKnightChaosReadback.Require(
                model.Nodes.Any(n => n.Name == bone && SeraphismSkeleton.Active(n)),
                $"Body donor missing active bone {bone}");
    }

    private static void StripAndCompact(BND4 binder, FLVER2 model, ArmorSlot _, bool __)
    {
        binder.Files.RemoveAll(file => file.ID is not (100 or 200));
        model.Dummies.Clear();
        SeraphismSkeleton.Compact(model);
    }

}
