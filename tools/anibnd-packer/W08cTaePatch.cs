using System.Buffers.Binary;
using SoulsFormats;

internal static class W08cTaePatch
{
    private const int FirstSamSlot = 701001;
    private const int LastSamSlot = 701045;
    private const int FirstRdmSlot = 702001;
    private const int LastRdmSlot = 702066;
    private const int FirstSchSlot = 703001;
    private const int LastSchSlot = 703050;
    private const int FirstSchLbCastSlot = 703058;
    private const int LastSchLbCastSlot = 703061;
    private const int LeftStickMovement = 11;

    internal static bool IsSlot(long id) => id is >= FirstSamSlot and <= LastSamSlot
        or >= FirstRdmSlot and <= LastRdmSlot
        or >= FirstSchSlot and <= LastSchSlot
        or >= FirstSchLbCastSlot and <= LastSchLbCastSlot;

    internal static bool IsMovementCancel(int type, ReadOnlySpan<byte> parameters, bool bigEndian)
    {
        if (type is not (0 or 300) || parameters.Length < sizeof(int))
            return false;

        int value = bigEndian
            ? BinaryPrimitives.ReadInt32BigEndian(parameters)
            : BinaryPrimitives.ReadInt32LittleEndian(parameters);
        return (type == 300 ? value & 0xffff : value) == LeftStickMovement;
    }

    internal static void Run(string source, string candidate)
    {
        var original = BND4.Read(source);
        int entryIndex = original.Files.FindIndex(file => file.Name.EndsWith(
            @"\a00.tae", StringComparison.OrdinalIgnoreCase));
        if (entryIndex < 0)
            throw new InvalidDataException($"{source} contains no a00.tae.");

        var entry = original.Files[entryIndex];
        var tae = TAE.Read(entry.Bytes);
        var slots = GetSlots(tae);
        var untouchedSource = TAE.Read(entry.Bytes);
        int[] removed = new int[2];
        foreach (var slot in slots)
        {
            slot.Events.RemoveAll(ev =>
            {
                if (ev.Type is not (0 or 300)
                    || !IsMovementCancel(ev.Type, ev.GetParameterBytes(tae.BigEndian), tae.BigEndian))
                    return false;
                removed[ev.Type == 0 ? 0 : 1]++;
                return true;
            });
        }

        byte[] expectedTae = tae.Write();
        var roundTrip = TAE.Read(expectedTae);
        VerifyEvents(untouchedSource, roundTrip);
        entry.Bytes = expectedTae;
        using (var output = new FileStream(candidate, FileMode.CreateNew, FileAccess.Write))
        {
            output.Write(original.Write(original.Compression));
        }

        var readback = BND4.Read(candidate);
        if (readback.Compression != original.Compression || readback.Files.Count != original.Files.Count)
            throw new InvalidDataException("BND4 compression or member count changed.");
        for (int i = 0; i < original.Files.Count; i++)
        {
            var expected = original.Files[i];
            var actual = readback.Files[i];
            if (actual.ID != expected.ID || actual.Name != expected.Name
                || actual.Flags != expected.Flags || !actual.Bytes.Span.SequenceEqual(expected.Bytes.Span))
                throw new InvalidDataException($"BND4 readback mismatch for {expected.Name}.");
        }

        var outputTae = TAE.Read(readback.Files[entryIndex].Bytes);
        var outputSlots = GetSlots(outputTae);
        var preserved = outputSlots.SelectMany(slot => slot.Events).ToList();
        Console.WriteLine($"Verified {outputSlots.Length} slots, 0 JumpTable 11 events; removed Action 0: {removed[0]}, Action 300: {removed[1]}.");
        Console.WriteLine($"Preserved Action 712: {preserved.Count(ev => ev.Type == 712)}, Action 790: {preserved.Count(ev => ev.Type == 790)}; all other events and {readback.Files.Count - 1} other BND4 members matched.");
    }

    private static TAE.Animation[] GetSlots(TAE tae)
    {
        var slots = tae.Animations.Where(anim => IsSlot(anim.ID)).OrderBy(anim => anim.ID).ToArray();
        var expected = Enumerable.Range(FirstSamSlot, LastSamSlot - FirstSamSlot + 1)
            .Concat(Enumerable.Range(FirstRdmSlot, LastRdmSlot - FirstRdmSlot + 1)
                .Where(id => id is not (702043 or 702044))); // Vacant in the v2.0.0 a00.tae.
        if (!slots.Select(anim => (int)anim.ID).SequenceEqual(expected))
            throw new InvalidDataException("Expected all 45 SAM and 64 RDM v2.0.0 TAE slots exactly once.");
        return slots;
    }

    private static void VerifyEvents(TAE baseline, TAE candidate)
    {
        if (baseline.BigEndian != candidate.BigEndian || baseline.Animations.Count != candidate.Animations.Count)
            throw new InvalidDataException("TAE endianness or animation count changed.");

        foreach (var (before, after) in baseline.Animations.Zip(candidate.Animations))
        {
            var expected = before.Events.Where(ev => !IsSlot(before.ID) || ev.Type is not (0 or 300)
                || !IsMovementCancel(ev.Type, ev.GetParameterBytes(baseline.BigEndian), baseline.BigEndian));
            if (before.ID != after.ID || before.AnimFileName != after.AnimFileName
                || !before.EventGroups.Select(group => group.GroupType)
                    .SequenceEqual(after.EventGroups.Select(group => group.GroupType))
                || !expected.Select(ev => EventKey(before, ev, baseline.BigEndian))
                    .SequenceEqual(after.Events.Select(ev => EventKey(after, ev, candidate.BigEndian))))
                throw new InvalidDataException($"Unexpected TAE change in slot {before.ID}.");
        }
    }

    private static (int Type, float Start, float End, int Unknown, int Group, string Parameters)
        EventKey(TAE.Animation animation, TAE.Event ev, bool bigEndian)
        => (ev.Type, ev.StartTime, ev.EndTime, ev.Unk04,
            ev.Group is null ? -1 : animation.EventGroups.IndexOf(ev.Group),
            Convert.ToHexString(ev.GetParameterBytes(bigEndian)));
}
