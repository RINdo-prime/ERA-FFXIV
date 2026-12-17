using System.Buffers.Binary;
using System.Numerics;
using System.Text;
using SoulsFormats;

namespace PartsConverter;

internal static class W09bCrystalBindPoints
{
    public static void Patch(string mdlPath, string partsPath, string outputPath)
    {
        var mdl = File.ReadAllBytes(mdlPath);
        if (BinaryPrimitives.ReadUInt32LittleEndian(mdl) != 0x01000006)
            throw new InvalidDataException("Expected W09b weapon MDL v6.");
        int strings = 0x44 + 136 * BinaryPrimitives.ReadUInt16LittleEndian(mdl.AsSpan(12)) + 8;
        int header = strings + BinaryPrimitives.ReadInt32LittleEndian(mdl.AsSpan(strings - 4));
        int count = BinaryPrimitives.ReadUInt16LittleEndian(mdl.AsSpan(header + 24));

        var binder = BND4.Read(partsPath);
        var entry = binder.Files.Single(f => f.ID == 201);
        var part = FLVER2.Read(entry.Bytes);
        if (part.Dummies.Count != 0 || part.Nodes[0].Name != "WP_A_0250_1")
            throw new InvalidDataException("Expected the unpatched W09b crystal part.");
        var original = part.Write();
        for (int i = 0; i < count; i++)
        {
            var eid = mdl.AsSpan(header + 56 + i * 32, 32);
            short id = checked((short)BinaryPrimitives.ReadUInt32LittleEndian(eid));
            int name = strings + BinaryPrimitives.ReadInt32LittleEndian(eid[4..]);
            if (!mdl.AsSpan(name).StartsWith("n_hara\0"u8) ||
                BinaryPrimitives.ReadSingleLittleEndian(eid[20..]) != 0 ||
                BinaryPrimitives.ReadSingleLittleEndian(eid[24..]) != 0 ||
                BinaryPrimitives.ReadSingleLittleEndian(eid[28..]) != 0)
                throw new InvalidDataException($"Unexpected source transform for crystal BPID {id}.");
            var source = new Vector3(
                BinaryPrimitives.ReadSingleLittleEndian(eid[8..]),
                BinaryPrimitives.ReadSingleLittleEndian(eid[12..]),
                BinaryPrimitives.ReadSingleLittleEndian(eid[16..]));
            part.Dummies.Add(new FLVER.Dummy
            {
                ReferenceID = id,
                Position = FlverBuilder.TransformWeaponPosition(source, 0.9008f),
                Forward = Vector3.UnitZ,
                Upward = -Vector3.UnitY,
                UseUpwardVector = true,
                ParentBoneIndex = -1, // Stored in FLVER model space, like the imported vertices.
                AttachBoneIndex = 0,
            });
        }
        if (part.Dummies.Count != 3 || part.Dummies.Select(d => (int)d.ReferenceID).Order().SequenceEqual([3, 4, 5]) == false)
            throw new InvalidDataException("Expected crystal bind points 3, 4 and 5.");
        entry.Bytes = part.Write();
        binder.Write(outputPath, binder.Compression);

        var readback = BND4.Read(outputPath);
        foreach (var source in binder.Files)
            if (!readback.Files.Single(f => f.ID == source.ID).Bytes.Span.SequenceEqual(source.Bytes.Span))
                throw new InvalidDataException($"Parts binder entry changed on disk: {source.ID}.");
        var verified = FLVER2.Read(readback.Files.Single(f => f.ID == 201).Bytes);
        foreach (var expected in part.Dummies)
        {
            var dummy = verified.Dummies.Single(d => d.ReferenceID == expected.ReferenceID);
            if (dummy.Position != expected.Position || dummy.Forward != expected.Forward ||
                dummy.Upward != expected.Upward || dummy.AttachBoneIndex != 0 || dummy.ParentBoneIndex != -1)
                throw new InvalidDataException($"Dummy readback differs: {dummy.ReferenceID}.");
            Console.WriteLine($"[PASS] Crystal BPID {dummy.ReferenceID}: {dummy.Position} (model space), bone {dummy.AttachBoneIndex}.");
        }
        verified.Dummies.Clear();
        if (!original.AsSpan().SequenceEqual(verified.Write()))
            throw new InvalidDataException("Crystal geometry or other FLVER data changed.");
    }
}
