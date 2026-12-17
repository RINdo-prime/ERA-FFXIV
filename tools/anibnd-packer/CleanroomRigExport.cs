using System.Buffers.Binary;
using System.Globalization;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

internal static class CleanroomRigExport
{
    public static void Run(string gameDir, string outputDir)
    {
        CleanroomAnibndPipeline.CreateEmptyDirectory(outputDir);
        using var archives = new ErGameArchiveSource(gameDir);
        var bnd = BND4.Read(archives.ReadRequiredFile("/chr/c0000.anibnd.dcx"));
        var skeleton = bnd.Files.Single(f => f.Name.EndsWith(@"\skeleton.hkx", StringComparison.OrdinalIgnoreCase));
        using var stream = new MemoryStream(skeleton.Bytes.ToArray());
        var root = (hkRootLevelContainer)new HavokBinarySerializer().Read(stream);
        var rig = root.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().Single().m_skeletons.Single()!;
        if (rig.m_bones.Count != 150 || rig.m_parentIndices.Count != 150 || rig.m_referencePose.Count != 150)
            throw new InvalidDataException($"Unexpected skeleton size: {rig.m_bones.Count}");

        var rows = Enumerable.Range(0, rig.m_bones.Count).Select(i =>
        {
            var pose = rig.m_referencePose[i];
            var t = pose.m_translation;
            var q = pose.m_rotation;
            var s = pose.m_scale;
            return string.Create(CultureInfo.InvariantCulture,
                $"{rig.m_bones[i].m_name}\t{rig.m_parentIndices[i]}\t{t.X:R}\t{t.Y:R}\t{t.Z:R}\t{q.X:R}\t{q.Y:R}\t{q.Z:R}\t{q.W:R}\t{s.X:R}\t{s.Y:R}\t{s.Z:R}");
        });

        var hi = BND4.Read(archives.ReadRequiredFile("/chr/c0000_a00_hi.anibnd.dcx"));
        var clip = hi.Files.Single(f => f.Name.EndsWith(@"\a000_060500.hkx", StringComparison.OrdinalIgnoreCase));
        var bytes = clip.Bytes.Span;
        if (bytes.Length < 16 || !bytes.Slice(4, 4).SequenceEqual("TAG0"u8))
            throw new InvalidDataException("Unexpected HKX tagfile header");
        for (int offset = 8; offset <= bytes.Length - 8;)
        {
            int length = BinaryPrimitives.ReadInt32BigEndian(bytes[offset..]) & 0x3FFF_FFFF;
            if (length < 8 || length > bytes.Length - offset)
                throw new InvalidDataException("Truncated HKX section");
            if (bytes.Slice(offset + 4, 4).SequenceEqual("TCRF"u8))
            {
                File.WriteAllBytes(Path.Combine(outputDir, "tcrf.bin"), bytes.Slice(offset + 8, length - 8).ToArray());
                File.WriteAllLines(Path.Combine(outputDir, "rig.tsv"), rows);
                ExportDummies(archives, outputDir);
                return;
            }
            offset += length;
        }
        throw new InvalidDataException("Missing HKX TCRF section");
    }

    private static void ExportDummies(ErGameArchiveSource archives, string outputDir)
    {
        var chr = BND4.Read(archives.ReadRequiredFile("/chr/c0000.chrbnd.dcx"));
        var player = chr.Files.Single(f => f.Name.EndsWith("c0000.flver", StringComparison.OrdinalIgnoreCase));
        var dummies = FLVER2.Read(player.Bytes).Dummies.Where(d => d.ReferenceID is 20 or 21 or 30 or 69)
            .OrderBy(d => d.ReferenceID).ToArray();
        if (dummies.Select(d => d.ReferenceID).Distinct().Count() != 4)
            throw new InvalidDataException("Missing required player dummy");
        File.WriteAllLines(Path.Combine(outputDir, "dummy.tsv"), dummies.Select(d => string.Create(
            CultureInfo.InvariantCulture,
            $"{d.ReferenceID}\t{d.ParentBoneIndex}\t{d.AttachBoneIndex}\t{d.Position.X:R}\t{d.Position.Y:R}\t{d.Position.Z:R}\t{d.Forward.X:R}\t{d.Forward.Y:R}\t{d.Forward.Z:R}\t{d.Upward.X:R}\t{d.Upward.Y:R}\t{d.Upward.Z:R}")));
    }

    public static void WriteTemplates(string gameDir)
    {
        using var archives = new ErGameArchiveSource(gameDir);
        var hi = BND4.Read(archives.ReadRequiredFile("/chr/c0000_a00_hi.anibnd.dcx"));
        var lo = BND4.Read(archives.ReadRequiredFile("/chr/c0000_a00_lo.anibnd.dcx"));
        using var writer = new BinaryWriter(Console.OpenStandardOutput());
        foreach (int id in new[] { 0, 20100, 20110, 20120, 20200, 20210, 20220 })
        {
            var file = (id == 0 ? lo : hi).Files.Single(f => f.ID == 1000000000 + id);
            writer.Write((uint)file.Bytes.Length);
            writer.Write(file.Bytes.Span);
        }
    }
}
