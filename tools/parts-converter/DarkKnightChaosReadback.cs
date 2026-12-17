using System.Buffers.Binary;
using System.Numerics;
using SoulsFormats;
using static PartsConverter.DarkKnightChaosBuilder;

namespace PartsConverter;

/// Programmatic FLVER2 + TPF/DDS readback verifier for W13c Deathbringer (`wp_a_9450`) and
/// Chaos AF2 (`{hd,bd,am,lg}_{m,f}_9370`) — 18 packages total.
internal static class DarkKnightChaosReadback
{
    internal static void VerifyLocal(string root, bool required = false)
    {
        string output = Path.Combine(root, "mod-assets", "parts");
        if (required || ArmorNames().Any(name => File.Exists(Path.Combine(output, name))))
            Verify(output);
    }

    internal static void Verify(string directory)
    {
        VerifyWeaponPair(directory);
        foreach (string sex in Sexes)
        {
            foreach (var (prefix, _, _) in Slots)
            {
                string hi = Path.Combine(directory, ArmorPartName(prefix, sex, ""));
                string lo = Path.Combine(directory, ArmorPartName(prefix, sex, "_l"));
                AppearanceAttireBuilder.VerifyLodPair(hi, lo);
            }
            foreach (string lod in Lods)
                VerifyArmorSet(directory, sex, lod);
        }
        Console.WriteLine("[PASS] W13c 18 packages (Deathbringer wp_a_9450 + Chaos AF2 *_9370): binder, LOD, contiguous active skeleton, AABB & DDS readback all green.");
    }

    private static void VerifyWeaponPair(string directory)
    {
        string hi = Path.Combine(directory, "wp_a_9450.partsbnd.dcx");
        string lo = Path.Combine(directory, "wp_a_9450_l.partsbnd.dcx");
        AppearanceAttireBuilder.VerifyLodPair(hi, lo);
        foreach (string name in WeaponNames())
        {
            byte[] raw = File.ReadAllBytes(Path.Combine(directory, name));
            Require(raw.AsSpan(0, 4).SequenceEqual("DCX\0"u8), $"{name}: expected DCX header");
            var binder = BND4.Read(raw);
            Require(!binder.Files.Any(f => f.ID == 201), $"{name}: unexpected secondary weapon model 201");
            Require(binder.Files.All(f => f.Name.Contains("WP_A_9450", StringComparison.OrdinalIgnoreCase)),
                $"{name}: internal member name does not reference WP_A_9450");
            var tpf = TPF.Read(binder.Files.Single(f => f.ID == 100).Bytes);
            var flv = FLVER2.Read(binder.Files.Single(f => f.ID == 200).Bytes);
            Require(flv.Meshes.Count == 1 && flv.Meshes[0].NodeIndex == 0, $"{name}: expected single static Model 0 mesh");
            var mesh = flv.Meshes[0];
            Require(mesh.Vertices.Count == 1498 && mesh.FaceSets[0].Indices.Count == 1318 * 3,
                $"{name}: Deathbringer geometry drift v={mesh.Vertices.Count} t={mesh.FaceSets[0].Indices.Count / 3}");
            Require(flv.Dummies.Select(d => d.ReferenceID).SequenceEqual([(short)3, (short)4, (short)5]),
                $"{name}: expected only Deathbringer EID dummies [3,4,5], got [{string.Join(",", flv.Dummies.Select(d => d.ReferenceID))}]");
            VerifyDdsPack(name, flv, tpf);
            var min = flv.Header.BoundingBoxMin;
            var max = flv.Header.BoundingBoxMax;
            Require(ValidFinite(min) && ValidFinite(max) && min.Y < -1.4f && max.Y > 0.5f,
                $"{name}: unexpected Deathbringer AABB [{min}..{max}]");
            Console.WriteLine(FormattableString.Invariant(
                $"{name} v={mesh.Vertices.Count} t={mesh.FaceSets[0].Indices.Count / 3} dummies=[3,4,5] AABB=({min.X:F3},{min.Y:F3},{min.Z:F3})..({max.X:F3},{max.Y:F3},{max.Z:F3})"));
        }
    }

    private static void VerifyArmorSet(string directory, string sex, string lod)
    {
        string Name(string prefix) => ArmorPartName(prefix, sex, lod);
        var (head, _) = ReadArmor(directory, Name("hd"));
        var (body, _) = ReadArmor(directory, Name("bd"));
        var (arms, _) = ReadArmor(directory, Name("am"));
        var (legs, _) = ReadArmor(directory, Name("lg"));

        // Head: Chaos Burgeonet ONLY (zero bundled FFXIV face/hair, 100% preserves native ER face).
        Require(head.Meshes.Count == 1 && head.Materials.Count == 1, $"{Name("hd")}: must contain only Chaos helm mesh");
        var helm = CheckMesh(head, HelmStem, 760, 876);
        Require(ScholarEducationReadback.Weights(head, helm).GetValueOrDefault("Head") > 0f,
            $"{Name("hd")}: helm missing Head weight");

        // Body: Chaos Cuirass (atr_hij trimmed, atr_ude retained: 3428v / 2509t), pauldrons mapped to shoulders.
        Require(body.Meshes.Count == 1, $"{Name("bd")}: expected single trimmed cuirass mesh");
        var cuirass = CheckMesh(body, BodyStem, 3428, 2509);
        var bodyWeights = ScholarEducationReadback.Weights(body, cuirass);
        foreach (string bone in new[] { "Pelvis", "L_Thigh", "R_Thigh", "Spine2", "L_Clavicle", "R_Clavicle", "L_UpperArm", "R_UpperArm" })
            Require(bodyWeights.GetValueOrDefault(bone) > 0f, $"{Name("bd")}: missing weight on {bone}");
        Require(
            bodyWeights.GetValueOrDefault("L_Shoulder") + bodyWeights.GetValueOrDefault("L_UpArmTwist") > 0f
            && bodyWeights.GetValueOrDefault("R_Shoulder") + bodyWeights.GetValueOrDefault("R_UpArmTwist") > 0f,
            $"{Name("bd")}: pauldrons missing shoulder/upper-arm weights");

        // Arms: Chaos Gauntlets (full forearm + fingers: 1270v / 1030t).
        Require(arms.Meshes.Count == 1, $"{Name("am")}: expected single gauntlet mesh");
        var gauntlets = CheckMesh(arms, ArmsStem, 1270, 1030);
        var armWeights = ScholarEducationReadback.Weights(arms, gauntlets);
        foreach (string side in new[] { "L", "R" })
        {
            Require(armWeights.GetValueOrDefault($"{side}_Hand") > 0f, $"{Name("am")}: missing {side}_Hand weight");
            for (int f = 0; f < 5; f++)
                Require(armWeights.GetValueOrDefault($"{side}_Finger{f}") + armWeights.GetValueOrDefault($"{side}_Finger{f}1") > 0f,
                    $"{Name("am")}: missing {side} finger {f} weight");
        }

        // Legs: Chaos Flanchards (atr_sne cut, atr_hiz retained + shp_hiz tucked: 452v / 396t) + Sabatons (856v / 680t).
        Require(legs.Meshes.Count == 2, $"{Name("lg")}: expected dwn + sho meshes");
        var dwn = CheckMesh(legs, LegsStem, 452, 396);
        var sho = CheckMesh(legs, FeetStem, 856, 680);
        var bootWeights = ScholarEducationReadback.Weights(legs, sho);
        Require(bootWeights.GetValueOrDefault("L_Toe0") > 0f && bootWeights.GetValueOrDefault("R_Toe0") > 0f,
            $"{Name("lg")}: sabatons missing toe weights");

        if (lod == "")
            VerifyLimbSeamContinuity(sex, cuirass, gauntlets, dwn, sho);
    }

    private static void VerifyLimbSeamContinuity(
        string sex, FLVER2.Mesh cuirass, FLVER2.Mesh gauntlets, FLVER2.Mesh dwn, FLVER2.Mesh sho)
    {
        static List<Vector3> UsedPositions(FLVER2.Mesh m)
        {
            var used = new HashSet<int>(ScholarEducationReadback.Indices(m));
            return used.Select(i => m.Vertices[i].Position).ToList();
        }

        var topPts = UsedPositions(cuirass);
        var glvPts = UsedPositions(gauntlets);
        var dwnPts = UsedPositions(dwn);
        var shoPts = UsedPositions(sho);

        // B1: Upper-arm/elbow sleeve (`top` atr_ude) axial overlap with gauntlet (`glv`) along |X|.
        float glvMinX = glvPts.Min(p => MathF.Abs(p.X));
        float topArmMaxX = topPts.Where(p => p.Y > 1.0f && MathF.Abs(p.X) > 0.25f).Max(p => MathF.Abs(p.X));
        float armOverlapMm = (topArmMaxX - glvMinX) * 1000f;
        Require(armOverlapMm >= 120f,
            $"Chaos AF2 ({sex}) B1 arm-sleeve/gauntlet overlap {armOverlapMm:F1}mm < 120mm (topMax|X|={topArmMaxX:F3}, glvMin|X|={glvMinX:F3})");

        // B2: Thigh/knee trouser (`dwn` atr_hiz + shp_hiz) front (-Z in ER) & back (+Z in ER) axial overlap
        // with sabaton (`sho`) along Y, plus radial tuck verification (dwn stays strictly inside sho shell).
        float overallOverlapMm = (shoPts.Max(p => p.Y) - dwnPts.Min(p => p.Y)) * 1000f;
        float bandLo = MathF.Max(dwnPts.Min(p => p.Y), shoPts.Min(p => p.Y));
        float bandHi = shoPts.Max(p => p.Y) - 0.01f;
        var shoLeg = shoPts.Where(p => p.X > 0f && p.Y >= bandLo && p.Y <= bandHi).ToList();
        var dwnLeg = dwnPts.Where(p => p.X > 0f && p.Y >= bandLo && p.Y <= bandHi).ToList();
        Require(shoLeg.Count > 0 && dwnLeg.Count > 0, $"Chaos AF2 ({sex}) B2 empty knee/greave overlap band [{bandLo:F3}..{bandHi:F3}]");
        float cx = shoLeg.Average(p => p.X);
        float cz = shoLeg.Average(p => p.Z);

        float shoFrontMaxY = shoPts.Where(p => p.Z <= cz).Max(p => p.Y);
        float dwnFrontMinY = dwnPts.Where(p => p.Z <= cz).Min(p => p.Y);
        float frontOverlapMm = (shoFrontMaxY - dwnFrontMinY) * 1000f;

        float shoBackMaxY = shoPts.Where(p => p.Z > cz).Max(p => p.Y);
        float dwnBackMinY = dwnPts.Where(p => p.Z > cz).Min(p => p.Y);
        float backOverlapMm = (shoBackMaxY - dwnBackMinY) * 1000f;

        float shoMaxR = shoLeg.Max(p => MathF.Sqrt((p.X - cx) * (p.X - cx) + (p.Z - cz) * (p.Z - cz)));
        float dwnMaxR = dwnLeg.Max(p => MathF.Sqrt((p.X - cx) * (p.X - cx) + (p.Z - cz) * (p.Z - cz)));
        float radialClearanceMm = (shoMaxR - dwnMaxR) * 1000f;

        Console.WriteLine(FormattableString.Invariant(
            $"  [B1/B2 {sex}] arm_overlap={armOverlapMm:F1}mm (>=120) | leg_overall={overallOverlapMm:F1}mm front={frontOverlapMm:F1}mm back={backOverlapMm:F1}mm | dwn_r={dwnMaxR * 1000f:F1}mm < sho_r={shoMaxR * 1000f:F1}mm (clearance=+{radialClearanceMm:F1}mm)"));

        Require(overallOverlapMm >= 120f && frontOverlapMm >= 120f && backOverlapMm >= 105f,
            $"Chaos AF2 ({sex}) B2 leg overlap insufficient (overall={overallOverlapMm:F1}mm, front={frontOverlapMm:F1}mm, back={backOverlapMm:F1}mm)");
        Require(dwnMaxR < shoMaxR - 0.005f,
            $"Chaos AF2 ({sex}) B2 trouser pokes through sabaton greave (dwnMaxR={dwnMaxR:F4} >= shoMaxR={shoMaxR:F4})");
    }

    private static (FLVER2, TPF) ReadArmor(string directory, string name)
    {
        byte[] raw = File.ReadAllBytes(Path.Combine(directory, name));
        Require(raw.AsSpan(0, 4).SequenceEqual("DCX\0"u8), $"{name}: expected DCX header");
        var binder = BND4.Read(raw);
        string stem = name.Split('.')[0].ToUpperInvariant();
        string folder = stem.EndsWith("_L", StringComparison.Ordinal) ? stem[..^2] : stem;
        string member = $@"N:\GR\data\INTERROOT_win64\parts\FullBody\{folder}\{stem}";
        Require(binder.Files.Select(f => (f.ID, f.Name)).SequenceEqual([(100, member + ".tpf"), (200, member + ".flver")]),
            $"{name}: incorrect binder paths or IDs");
        var model = SeraphismAttireBuilder.ReadModel(binder);
        var tpf = TPF.Read(binder.Files[0].Bytes);
        SeraphismSkeleton.Verify(name, model);
        Require(model.Dummies.Count == 0, $"{name}: expected 0 armor dummies");
        VerifyDdsPack(name, model, tpf);
        foreach (var mesh in model.Meshes)
        {
            Require(mesh.FaceSets.Select(fs => fs.Flags).SequenceEqual(FlverBuilder.StandardWeaponArmorFaceSetFlags),
                $"{name}: missing standard face sets");
            Require(mesh.Vertices.All(v =>
                ValidFinite(v.Position)
                && MathF.Abs(Enumerable.Range(0, 4).Sum(i => v.BoneWeights[i]) - 1f) <= 1f / 255f + 0.0001f),
                $"{name}: invalid vertex position or weight sum");
            Require(ScholarEducationReadback.Indices(mesh).All(i => i >= 0 && i < mesh.Vertices.Count),
                $"{name}: out-of-range index");
        }
        var min = model.Header.BoundingBoxMin;
        var max = model.Header.BoundingBoxMax;
        Console.WriteLine(FormattableString.Invariant(
            $"  AABB {name}: ({min.X:F3},{min.Y:F3},{min.Z:F3})..({max.X:F3},{max.Y:F3},{max.Z:F3})"));
        return (model, tpf);
    }

    private static void VerifyDdsPack(string name, FLVER2 model, TPF tpf)
    {
        Require(tpf.Textures.Count == model.Materials.Count * 3, $"{name}: unexpected TPF texture count {tpf.Textures.Count}");
        foreach (var mat in model.Materials)
        foreach (var texRef in mat.Textures)
        {
            string texName = Path.GetFileNameWithoutExtension(texRef.Path);
            var tex = tpf.Textures.Single(t => t.Name == texName);
            Require(tex.Bytes.Length > 148 && tex.Bytes.AsSpan(0, 4).SequenceEqual("DDS "u8),
                $"{name}: invalid DDS header in {texName}");
            uint dxgi = BinaryPrimitives.ReadUInt32LittleEndian(tex.Bytes.AsSpan(128, 4));
            if (texName.EndsWith("_a", StringComparison.OrdinalIgnoreCase))
                Require(dxgi is 72u or 99u, $"{name}: albedo {texName} unexpected DXGI {dxgi}");
            else if (texName.EndsWith("_m", StringComparison.OrdinalIgnoreCase))
                Require(dxgi == 80u, $"{name}: metallic {texName} unexpected DXGI {dxgi}");
            else if (texName.EndsWith("_n", StringComparison.OrdinalIgnoreCase))
                Require(dxgi == 98u, $"{name}: normal {texName} unexpected DXGI {dxgi}");
        }
    }

    private static FLVER2.Mesh CheckMesh(FLVER2 model, string stem, int vertices, int triangles)
    {
        var mesh = ScholarEducationReadback.Mesh(model, stem);
        int gotTris = ScholarEducationReadback.Indices(mesh).Count / 3;
        Require(mesh.Vertices.Count == vertices && gotTris == triangles,
            $"Geometry drift in {stem}: got {mesh.Vertices.Count}v/{gotTris}t, expected {vertices}v/{triangles}t");
        return mesh;
    }

    private static bool ValidFinite(Vector3 v) =>
        float.IsFinite(v.X) && float.IsFinite(v.Y) && float.IsFinite(v.Z)
        && MathF.Abs(v.X) < 10f && MathF.Abs(v.Y) < 10f && MathF.Abs(v.Z) < 10f;

    internal static void Require(bool condition, string message)
    {
        if (!condition)
            throw new InvalidDataException(message);
    }
}
