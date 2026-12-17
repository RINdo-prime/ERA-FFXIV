using System.Buffers.Binary;
using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

internal static class GreatswordBuilder
{
    private const int BastardSword = 3000000;
    private const float HeightScale = 0.9008f;
    private const string OutputStem = "WP_A_9450";

    public static int InspectAttachments(string regulationPath)
    {
        var regulation = SFUtil.DecryptERRegulation(regulationPath);
        byte[] Read(string name) => regulation.Files.Single(
            f => f.Name.EndsWith(name + ".param", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray();
        var weapons = Read("EquipParamWeapon");
        var attachments = Read("WepAbsorpPosParam");
        var rows = ReadRows(weapons);
        var positions = ReadRows(attachments);
        var greatswords = rows.Where(row => weapons[row.Value + 0x1A6] == 5).ToArray();
        if (greatswords.Length == 0 || weapons[rows[BastardSword] + 0x1A6] != 5)
            throw new InvalidDataException("Expected Greatsword rows and the Bastard Sword in EquipParamWeapon.");
        var mismatches = 0;
        foreach (var group in greatswords.GroupBy(row => ReadInt(weapons, row.Value + 0x174)).OrderBy(g => g.Key))
        {
            int o = positions[group.Key];
            int right = ReadShort(attachments, o + 0x08);
            int both = ReadShort(attachments, o + 0x0C);
            byte rightDisplay = attachments[o + 0x3C];
            byte bothDisplay = attachments[o + 0x3E];
            Console.WriteLine($"[WepAbsorp {group.Key}] rows={group.Count()}, 1H={right}/{rightDisplay}, 2H-R={both}/{bothDisplay}");
            if (right != 20 || both != 24)
                mismatches += group.Count();
        }
        int donor = BinaryPrimitives.ReadUInt16LittleEndian(weapons.AsSpan(rows[BastardSword] + 0xBC));
        Console.WriteLine($"[WepAbsorp] Greatsword rows={greatswords.Length}; mismatches={mismatches}; donor=WP_A_{donor:D4}");
        if (mismatches != 0)
            throw new InvalidDataException("Unexpected vanilla Model 0 stance anchors; runtime correction requires 20/24.");
        return donor;
    }

    public static void Build(string manifest, string regulationPath, string sourceMdl, string output,
        Func<string, string, (byte[]? Hi, byte[]? Lo)> readParts,
        string bladeTexStem = "FFXIV_W1501B0037")
    {
        string donor = $"WP_A_{InspectAttachments(regulationPath):D4}";
        string high = $"{donor.ToLowerInvariant()}.partsbnd.dcx";
        string low = $"{donor.ToLowerInvariant()}_l.partsbnd.dcx";
        var (hi, lo) = readParts("/parts/" + high, "/parts/" + low);
        if (hi is null || lo is null)
            throw new InvalidDataException($"Missing the native {donor} parts binders.");

        Directory.CreateDirectory(output);
        string dstHi = Path.Combine(output, "wp_a_9450.partsbnd.dcx");
        string dstLo = Path.Combine(output, "wp_a_9450_l.partsbnd.dcx");
        var effectPoints = ReadEffectPoints(sourceMdl);
        FlverBuilder.BuildWeaponPartsBnd(manifest, null, hi, lo, dstHi, dstLo,
            weaponScale: HeightScale, bladeTexStem: bladeTexStem);
        FinishVariant(hi, dstHi, donor, effectPoints);
        FinishVariant(lo, dstLo, donor, effectPoints);
    }

    private static Dictionary<short, Vector3> ReadEffectPoints(string path)
    {
        byte[] mdl = File.ReadAllBytes(path);
        if (ReadInt(mdl, 0) != 0x01000006)
            throw new InvalidDataException("Expected FFXIV MDL v6.");
        int strings = 0x44 + 136 * ReadShort(mdl, 12) + 8;
        int header = strings + ReadInt(mdl, strings - 4);
        int count = ReadShort(mdl, header + 24);
        var points = new Dictionary<short, Vector3>();
        for (int i = 0; i < count; i++)
        {
            int o = header + 56 + i * 32;
            short id = checked((short)ReadInt(mdl, o));
            Vector3 source = new(ReadFloat(mdl, o + 8), ReadFloat(mdl, o + 12), ReadFloat(mdl, o + 16));
            int bone = strings + ReadInt(mdl, o + 4);
            if (!mdl.AsSpan(bone).StartsWith("n_hara\0"u8) || !mdl.AsSpan(o + 20, 12).ToArray().All(b => b is 0 or 0x80))
                throw new InvalidDataException($"Unexpected EID bone or rotation at {id}.");
            points.Add(id, FlverBuilder.TransformWeaponPosition(source, HeightScale));
        }
        if (!points.Keys.Order().SequenceEqual(new short[] { 3, 4, 5 }))
            throw new InvalidDataException("Expected source blade effect points 3, 4, 5.");
        return points;
    }

    private static void FinishVariant(BinderInput src, string dst, string donor, Dictionary<short, Vector3> effectPoints)
    {
        var original = src.Read();
        var binder = BND4.Read(dst);
        binder.Files.RemoveAll(f => f.ID == 201);
        foreach (var file in binder.Files)
            file.Name = file.Name.Replace(donor, OutputStem, StringComparison.OrdinalIgnoreCase);

        var entry = binder.Files.Single(f => f.ID == 200);
        var flver = FLVER2.Read(entry.Bytes);
        var originalFlver = FLVER2.Read(original.Files.Single(f => f.ID == 200).Bytes);
        var originalVertices = originalFlver.Meshes.SelectMany(m => m.Vertices).ToArray();
        var vertices = flver.Meshes.SelectMany(m => m.Vertices).ToArray();
        if (flver.Meshes.Count != 1 || vertices.Length == 0 || flver.Meshes[0].NodeIndex != 0)
            throw new InvalidDataException("The projected greatsword must be one static Model 0 mesh.");
        float oldTip = originalVertices.Min(v => v.Position.Y);
        float newTip = vertices.Min(v => v.Position.Y);
        float oldPommel = originalVertices.Max(v => v.Position.Y);
        float newPommel = vertices.Max(v => v.Position.Y);
        if (oldTip >= 0 || newTip >= 0 || oldPommel <= 0 || newPommel <= 0)
            throw new InvalidDataException("Unexpected blade axis or grip provenance in Model 0.");
        // Strip residual donor weapon DummyPolys (W12c-R2 parity) so passive ER weapon enchants/sparks
        // never float off Deathbringer; bind only the source FFXIV weapon EIDs (3=base, 4=mid, 5=tip).
        flver.Dummies.Clear();
        foreach (var point in effectPoints.OrderBy(p => p.Key))
            flver.Dummies.Add(new FLVER.Dummy {
                ReferenceID = point.Key, Position = point.Value, Forward = Vector3.UnitZ,
                Upward = -Vector3.UnitY, UseUpwardVector = true, ParentBoneIndex = -1, AttachBoneIndex = 0,
            });
        var min = new Vector3(
            vertices.Min(v => v.Position.X), vertices.Min(v => v.Position.Y), vertices.Min(v => v.Position.Z));
        var max = new Vector3(
            vertices.Max(v => v.Position.X), vertices.Max(v => v.Position.Y), vertices.Max(v => v.Position.Z));
        flver.Header.BoundingBoxMin = min;
        flver.Header.BoundingBoxMax = max;
        flver.Nodes[0].BoundingBoxMin = min;
        flver.Nodes[0].BoundingBoxMax = max;
        entry.Bytes = flver.Write();
        binder.Write(dst, binder.Compression);

        var readback = BND4.Read(dst);
        var model = FLVER2.Read(readback.Files.Single(f => f.ID == 200).Bytes);
        int textureCount = TPF.Read(readback.Files.Single(f => f.ID == 100).Bytes).Textures.Count;
        if (readback.Files.Any(f => f.ID == 201 || f.Name.Contains(donor, StringComparison.OrdinalIgnoreCase))
            || textureCount != 3 || model.Meshes.Single().Vertices.Count != vertices.Length
            || !model.Dummies.Select(d => (d.ReferenceID, d.Position)).SequenceEqual(
                flver.Dummies.Select(d => (d.ReferenceID, d.Position))))
            throw new InvalidDataException($"Model/texture/dummy parity failed for {dst}.");
        Console.WriteLine($"[Parts] {Path.GetFileName(dst)}: v={vertices.Length}, TPF={textureCount}, grip=0, blade={newTip:F4}m, pommel={newPommel:F4}m, dummies={model.Dummies.Count}, EID=3/4/5");
    }

    private static Dictionary<int, int> ReadRows(byte[] table)
    {
        int count = BinaryPrimitives.ReadUInt16LittleEndian(table.AsSpan(0x0A));
        var rows = new Dictionary<int, int>(count);
        for (int i = 0; i < count; i++)
        {
            int offset = 0x40 + i * 24;
            int id = checked((int)BinaryPrimitives.ReadInt64LittleEndian(table.AsSpan(offset)));
            int position = checked((int)BinaryPrimitives.ReadInt64LittleEndian(table.AsSpan(offset + 8)));
            rows.Add(id, position);
        }
        return rows;
    }

    private static short ReadShort(byte[] bytes, int offset) =>
        BinaryPrimitives.ReadInt16LittleEndian(bytes.AsSpan(offset));

    private static int ReadInt(byte[] bytes, int offset) =>
        BinaryPrimitives.ReadInt32LittleEndian(bytes.AsSpan(offset));

    private static float ReadFloat(byte[] bytes, int offset) =>
        BinaryPrimitives.ReadSingleLittleEndian(bytes.AsSpan(offset));
}
