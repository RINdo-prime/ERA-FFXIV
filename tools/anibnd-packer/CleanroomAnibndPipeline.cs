using System.Globalization;
using System.Security.Cryptography;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

internal static class CleanroomAnibndPipeline
{
    private static readonly HashSet<int> EarlyRollCancelFlags = [4, 16, 22, 26, 29, 31, 32, 103, 104, 107];
    private static readonly HashSet<int> EarlyJumpTableIds = [4, 16, 22, 26, 29, 31, 32, 103, 104, 107];

    public static void RunBuild(string erGameDir, string manifestPath, string outRoot)
    {
        outRoot = Path.GetFullPath(outRoot);
        manifestPath = Path.GetFullPath(manifestPath);
        if (!File.Exists(manifestPath))
            throw new FileNotFoundException($"Manifest not found: {manifestPath}");

        var allSlots = LoadManifest(manifestPath);
        var skillSlots = allSlots.Where(s => !string.IsNullOrWhiteSpace(s.BehEventName)).ToList();
        var poseSlots = allSlots.Where(s => string.IsNullOrWhiteSpace(s.BehEventName)).ToList();
        if (skillSlots.Count != 208 || !poseSlots.Select(s => s.LocalId).Order()
            .SequenceEqual(GroundPoseBehbndBinder.AllGroundPoseAnimIds().Order()))
            throw new InvalidDataException("Expected 208 skill slots and the complete 28 ground-pose slot set.");

        Console.WriteLine($"=== [Cleanroom ANIBND/BEHBND] game='{erGameDir}' out='{outRoot}' (total={allSlots.Count}, skills={skillSlots.Count}, poses={poseSlots.Count}) ===");
        using var vfs = new ErGameArchiveSource(erGameDir);

        CreateEmptyDirectory(outRoot);
        string outChrDir = Path.Combine(outRoot, "chr");
        string outActDir = Path.Combine(outRoot, "action");
        Directory.CreateDirectory(outChrDir);
        Directory.CreateDirectory(outActDir);

        // 1. Pack chr/c0000_a00_hi.anibnd.dcx (all custom HKXs: skills + 28 ground poses)
        byte[] vanillaA00Hi = vfs.ReadRequiredFile("/chr/c0000_a00_hi.anibnd.dcx");
        string outA00HiPath = Path.Combine(outChrDir, "c0000_a00_hi.anibnd.dcx");
        var packedA00Hi = PackA00Hi(vanillaA00Hi, allSlots, outA00HiPath);

        // 2. Pack chr/c0000.anibnd.dcx (a00.tae for all skill slots, with W08cTaePatch + Action 790 + Action 712)
        byte[] vanillaAnibnd = vfs.ReadRequiredFile("/chr/c0000.anibnd.dcx");
        string outAnibndPath = Path.Combine(outChrDir, "c0000.anibnd.dcx");
        PackC0000Anibnd(vanillaAnibnd, skillSlots, outAnibndPath);

        // 3. Pack chr/c0000.behbnd.dcx (FFXIV_Action_SM + SAM/RDM/SCH/DRK 4-job ground pose bindings)
        byte[] vanillaBehbnd = vfs.ReadRequiredFile("/chr/c0000.behbnd.dcx");
        string outBehbndPath = Path.Combine(outChrDir, "c0000.behbnd.dcx");
        var customBehSlots = skillSlots
            .Select(s => new CustomBehSlot(s.BehEventName!, s.LocalId, s.Label, s.IsLoop))
            .ToList();
        PackC0000Behbnd(vanillaBehbnd, packedA00Hi, customBehSlots, poseSlots.Count > 0, outBehbndPath);

        // 4. Generate action/{eventNameId,stateNameId,variableNameId}.txt directly from Data0
        byte[] vanillaEventTxt = vfs.ReadRequiredFile("/action/eventnameid.txt");
        byte[] vanillaStateTxt = vfs.ReadRequiredFile("/action/statenameid.txt");
        byte[] vanillaVarTxt = vfs.ReadRequiredFile("/action/variablenameid.txt");

        BehbndBuilder.PatchNameIdBytesAndWrite(
            vanillaEventTxt,
            Path.Combine(outActDir, "eventNameId.txt"),
            customBehSlots.Select(s => s.EventName).ToList(),
            "eventNameId.txt");
        BehbndBuilder.PatchNameIdBytesAndWrite(
            vanillaStateTxt,
            Path.Combine(outActDir, "stateNameId.txt"),
            [BehbndBuilder.CustomSmStateName],
            "stateNameId.txt");

        string outVarPath = Path.Combine(outActDir, "variableNameId.txt");
        byte[] varPayload = GroundPoseBehbndBinder.BuildVariableNameIdBytes(vanillaVarTxt);
        File.WriteAllBytes(outVarPath, varPayload);
        GroundPoseBehbndBinder.VerifyVariableNameIdBytes(File.ReadAllBytes(outVarPath));
        Console.WriteLine($"  [PASS] action/variableNameId.txt written & verified (641->649, {varPayload.Length} B, no BOM, 0 NUL).");
    }

    private static BND4 PackA00Hi(byte[] vanillaBytes, List<SamuraiSlotSpec> slots, string outPath)
    {
        var a00 = BND4.Read(vanillaBytes);
        var templateFile = a00.Files.First(f => f.Name.EndsWith("a000_060500.hkx", StringComparison.OrdinalIgnoreCase));
        string prefix = templateFile.Name[..^"a000_060500.hkx".Length];
        var expectedSha = new Dictionary<int, string>();

        foreach (var slot in slots)
        {
            if (slot.Category != 0)
                throw new ArgumentException($"Cleanroom build only supports a000 slots, got a{slot.Category:D3}:{slot.LocalId}");
            if (!File.Exists(slot.HkxPath))
                throw new FileNotFoundException($"Cleanroom HKX missing: {slot.HkxPath}");
            byte[] hkxBytes = File.ReadAllBytes(slot.HkxPath);
            int entryId = 1000000000 + slot.LocalId;
            string entryName = $"{prefix}a000_{slot.LocalId:D6}.hkx";
            a00.Files.RemoveAll(f => f.ID == entryId || f.Name.Equals(entryName, StringComparison.OrdinalIgnoreCase));
            a00.Files.Add(new BinderFile(templateFile.Flags, entryId, entryName, hkxBytes));
            expectedSha[entryId] = Convert.ToHexStringLower(SHA256.HashData(hkxBytes));
        }

        a00.Files.Sort((a, b) => a.ID.CompareTo(b.ID));
        a00.Write(outPath, a00.Compression);

        var readback = BND4.Read(outPath);
        var byId = readback.Files.ToDictionary(f => f.ID);
        foreach (var (eid, expSha) in expectedSha)
        {
            if (!byId.TryGetValue(eid, out var entry))
                throw new InvalidDataException($"Read-back missing HKX entry {eid}");
            string gotSha = Convert.ToHexStringLower(SHA256.HashData(entry.Bytes.Span));
            if (gotSha != expSha)
                throw new InvalidDataException($"Read-back SHA mismatch for {eid}");
        }
        Console.WriteLine($"  [PASS] chr/c0000_a00_hi.anibnd.dcx written & verified ({expectedSha.Count} custom HKXs, {new FileInfo(outPath).Length} B).");
        return readback;
    }

    private static void PackC0000Anibnd(byte[] vanillaBytes, List<SamuraiSlotSpec> skillSlots, string outPath)
    {
        var c0000 = BND4.Read(vanillaBytes);
        var a29Entry = c0000.Files.First(f => f.Name.EndsWith("a29.tae", StringComparison.OrdinalIgnoreCase));
        var a00Entry = c0000.Files.First(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase));
        var taeA29 = TAE.Read(a29Entry.Bytes);
        var taeA00 = TAE.Read(a00Entry.Bytes);
        var templateAnim = taeA29.Animations.First(a => a.ID == 30000);

        foreach (var slot in skillSlots)
            InjectTaeSlot(taeA00, templateAnim, slot);

        taeA00.Animations.Sort((a, b) => a.ID.CompareTo(b.ID));
        a00Entry.Bytes = taeA00.Write();
        c0000.Write(outPath, c0000.Compression);

        var rb = BND4.Read(outPath);
        var rbTae = TAE.Read(rb.Files.First(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase)).Bytes);
        foreach (var slot in skillSlots)
        {
            var anim = rbTae.Animations.FirstOrDefault(a => a.ID == slot.LocalId)
                ?? throw new InvalidDataException($"Read-back missing a00.tae anim {slot.LocalId}");
            if (anim.Events.Any(e => e.Type is 96 or 1) || !anim.Events.Any(e => e.Type == 790))
                throw new InvalidDataException($"Read-back TAE event invariant failed on {slot.LocalId}");
            int expected712 = (slot.SheatheWindows?.Count ?? 0) + (slot.ScabbardLhWindows?.Count ?? 0);
            if (anim.Events.Count(e => e.Type == 712) != expected712)
                throw new InvalidDataException($"Read-back TAE Action 712 count mismatch on {slot.LocalId}");
            if (W08cTaePatch.IsSlot(slot.LocalId)
                && anim.Events.Any(e => W08cTaePatch.IsMovementCancel(e.Type, e.GetParameterBytes(rbTae.BigEndian), rbTae.BigEndian)))
                throw new InvalidDataException($"Read-back TAE JumpTable 11 leaked on {slot.LocalId}");
        }
        Console.WriteLine($"  [PASS] chr/c0000.anibnd.dcx written & verified ({skillSlots.Count} skill TAE slots, {new FileInfo(outPath).Length} B).");
    }

    internal static void InjectTaeSlot(TAE targetTae, TAE.Animation templateAnim, SamuraiSlotSpec slot)
    {
        float dur = slot.DurationSec;
        float tailEnd = MathF.Max(3.033f, dur + 0.50f);

        var header = new TAE.Animation.AnimMiniHeader.Standard
        {
            IsLoopByDefault = slot.IsLoop,
            ImportsHKX = false,
            AllowDelayLoad = false,
            ImportHKXSourceAnimID = -1,
        };
        string animFileName = $"a{slot.Category:D3}_{slot.LocalId:D6}.hkt";
        var newAnim = new TAE.Animation(slot.LocalId, header, animFileName);

        var groupMap = new Dictionary<TAE.EventGroup, TAE.EventGroup>();
        foreach (var g in templateAnim.EventGroups)
        {
            if (g.GroupType is 1 or 96) continue;
            var ng = new TAE.EventGroup(g.GroupType) { GroupData = g.GroupData };
            groupMap[g] = ng;
            newAnim.EventGroups.Add(ng);
        }

        foreach (var ev in templateAnim.Events)
        {
            if (ev.Type is 96 or 1) continue;
            byte[] pBytes = ev.GetParameterBytes(targetTae.BigEndian);
            if (slot.Category == 0 && W08cTaePatch.IsSlot(slot.LocalId)
                && W08cTaePatch.IsMovementCancel(ev.Type, pBytes, targetTae.BigEndian))
                continue;

            float st = ev.StartTime;
            float en = ev.EndTime;
            if (ev.Type == 0 && pBytes.Length >= 4)
            {
                int flagId = BitConverter.ToInt32(pBytes, 0);
                if (EarlyRollCancelFlags.Contains(flagId))
                {
                    st = MathF.Min(st, 0.167f);
                    en = tailEnd;
                }
                else if (en >= 2.9f && en < 1e10f)
                {
                    en = tailEnd;
                }
            }
            else if (ev.Type == 300 && pBytes.Length >= 4)
            {
                int jtId = BitConverter.ToInt32(pBytes, 0) & 0xFFFF;
                if (EarlyJumpTableIds.Contains(jtId))
                {
                    st = 0.100f;
                    en = 0.167f;
                }
            }
            else if (en >= 2.9f && en < 1e10f)
            {
                en = tailEnd;
            }

            var cloned = new TAE.Event(st, en, ev.Type, ev.Unk04, pBytes, targetTae.BigEndian);
            if (ev.Group != null && groupMap.TryGetValue(ev.Group, out var mappedGroup))
                cloned.Group = mappedGroup;
            else
            {
                var g = new TAE.EventGroup(ev.Type);
                newAnim.EventGroups.Add(g);
                cloned.Group = g;
            }
            newAnim.Events.Add(cloned);
        }

        var trailGroup = new TAE.EventGroup(790);
        newAnim.EventGroups.Add(trailGroup);
        newAnim.Events.Add(new TAE.Event(0.0f, tailEnd, 790, 0, new byte[8], targetTae.BigEndian) { Group = trailGroup });

        TAE.EventGroup? group712 = null;
        if (slot.SheatheWindows is { Count: > 0 })
        {
            group712 = new TAE.EventGroup(712);
            newAnim.EventGroups.Add(group712);
            byte[] sheatheBytes =
            [
                0x00, 0x03, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF,
                0x00, 0x03, 0x02, 0x03, 0x00, 0xFF, 0x00, 0xFF,
                0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ];
            foreach (var w in slot.SheatheWindows)
            {
                newAnim.Events.Add(new TAE.Event(w.StartSec, w.EndSec ?? tailEnd, 712, 0, (byte[])sheatheBytes.Clone(), targetTae.BigEndian)
                {
                    Group = group712,
                });
            }
        }

        if (slot.ScabbardLhWindows is { Count: > 0 })
        {
            if (group712 == null)
            {
                group712 = new TAE.EventGroup(712);
                newAnim.EventGroups.Add(group712);
            }
            byte[] scabbardLhBytes =
            [
                0x00, 0xFF, 0x01, 0x00, 0x00, 0xFF, 0x00, 0xFF,
                0x00, 0x03, 0x02, 0x03, 0x00, 0xFF, 0x00, 0xFF,
                0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ];
            foreach (var w in slot.ScabbardLhWindows)
            {
                newAnim.Events.Add(new TAE.Event(w.StartSec, w.EndSec ?? tailEnd, 712, 0, (byte[])scabbardLhBytes.Clone(), targetTae.BigEndian)
                {
                    Group = group712,
                });
            }
        }

        targetTae.Animations.RemoveAll(a => a.ID == slot.LocalId);
        targetTae.Animations.Add(newAnim);
    }

    private static void PackC0000Behbnd(
        byte[] vanillaBehBytes,
        BND4 packedA00Hi,
        List<CustomBehSlot> customSlots,
        bool includeGroundPoses,
        string outPath)
    {
        var bnd = BND4.Read(vanillaBehBytes);
        var behFile = bnd.Files.Single(f => f.ID == 7000500);
        byte[] vanillaMainBytes = behFile.Bytes.ToArray();
        var ser = new HavokBinarySerializer();

        hkRootLevelContainer root;
        using (var ms = new MemoryStream(vanillaMainBytes))
            root = (hkRootLevelContainer)ser.Read(ms);

        var verifyActionSm = BehbndBuilder.ApplyCustomActionSm(root, customSlots);
        if (includeGroundPoses)
            GroundPoseBehbndBinder.ApplyAllGroundPoses(root, packedA00Hi);

        using (var outMs = new MemoryStream())
        {
            ser.Write(root, outMs);
            behFile.Bytes = outMs.ToArray();
        }
        bnd.Write(outPath, bnd.Compression);

        // Full read-back verification
        var rbBnd = BND4.Read(outPath);
        var rbMainBytes = rbBnd.Files.Single(f => f.ID == 7000500).Bytes.ToArray();
        hkRootLevelContainer rbRoot, vanillaRoot;
        using (var ms = new MemoryStream(rbMainBytes))
            rbRoot = (hkRootLevelContainer)ser.Read(ms);
        using (var ms = new MemoryStream(vanillaMainBytes))
            vanillaRoot = (hkRootLevelContainer)ser.Read(ms);

        verifyActionSm(rbRoot);
        if (includeGroundPoses)
            GroundPoseBehbndBinder.VerifyAllGroundPoses(rbRoot, vanillaRoot);
        Console.WriteLine($"  [PASS] chr/c0000.behbnd.dcx written & verified ({customSlots.Count} Action_SM states, {new FileInfo(outPath).Length} B).");
    }

    public static void RunCleanroomCompare(string erGameDir, string actualRoot, string expectedRoot, bool requireIdenticalClips = false)
    {
        ErGameArchiveSource.EnsureOodleLoaded(erGameDir);
        actualRoot = Path.GetFullPath(actualRoot);
        expectedRoot = Path.GetFullPath(expectedRoot);
        Console.WriteLine($"=== [Cleanroom Compare] actual='{actualRoot}' vs expected='{expectedRoot}' ===");

        // 1. action/*.txt exact match
        foreach (string txt in new[] { "eventNameId.txt", "stateNameId.txt", "variableNameId.txt" })
        {
            byte[] act = File.ReadAllBytes(Path.Combine(actualRoot, "action", txt));
            byte[] exp = File.ReadAllBytes(Path.Combine(expectedRoot, "action", txt));
            if (!act.AsSpan().SequenceEqual(exp))
                throw new InvalidDataException($"action/{txt} mismatch (actual={act.Length} B vs expected={exp.Length} B)");
            Console.WriteLine($"  [PASS] action/{txt}: 100% byte-identical ({act.Length} B).");
        }

        // 2. c0000.anibnd.dcx a00.tae semantic equivalence
        var actAni = BND4.Read(Path.Combine(actualRoot, "chr", "c0000.anibnd.dcx"));
        var expAni = BND4.Read(Path.Combine(expectedRoot, "chr", "c0000.anibnd.dcx"));
        var actTaeMember = actAni.Files.Single(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase));
        CompareBinderMembers(actAni, expAni, actTaeMember.ID);
        var actTae = TAE.Read(actTaeMember.Bytes);
        var expTae = TAE.Read(expAni.Files.Single(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase)).Bytes);
        var actCustom = actTae.Animations.Where(a => a.ID is >= 700000 and < 900000).OrderBy(a => a.ID).ToArray();
        var expCustom = expTae.Animations.Where(a => a.ID is >= 700000 and < 900000).OrderBy(a => a.ID).ToArray();
        if (actCustom.Length != 208 || expCustom.Length != 208)
            throw new InvalidDataException($"TAE custom count mismatch: {actCustom.Length} vs {expCustom.Length}");
        int eventCount = 0;
        float maxTimingDelta = 0;
        foreach (var (a, e) in actCustom.Zip(expCustom))
        {
            if (a.ID != e.ID || a.AnimFileName != e.AnimFileName || a.Events.Count != e.Events.Count
                || !a.EventGroups.Select(g => g.GroupType).SequenceEqual(e.EventGroups.Select(g => g.GroupType))
                || a.MiniHeader is not TAE.Animation.AnimMiniHeader.Standard ah
                || e.MiniHeader is not TAE.Animation.AnimMiniHeader.Standard eh
                || (ah.IsLoopByDefault, ah.ImportsHKX, ah.AllowDelayLoad, ah.ImportHKXSourceAnimID)
                    != (eh.IsLoopByDefault, eh.ImportsHKX, eh.AllowDelayLoad, eh.ImportHKXSourceAnimID))
                throw new InvalidDataException($"TAE slot {e.ID} structure mismatch");
            foreach (var (actual, expected) in a.Events.Zip(e.Events))
            {
                float delta = MathF.Max(MathF.Abs(actual.StartTime - expected.StartTime), MathF.Abs(actual.EndTime - expected.EndTime));
                int actualGroup = actual.Group is null ? -1 : a.EventGroups.IndexOf(actual.Group);
                int expectedGroup = expected.Group is null ? -1 : e.EventGroups.IndexOf(expected.Group);
                if (!float.IsFinite(delta) || delta > 0.000001f || actual.Type != expected.Type
                    || actual.Unk04 != expected.Unk04 || actualGroup != expectedGroup
                    || !actual.GetParameterBytes(actTae.BigEndian).AsSpan().SequenceEqual(expected.GetParameterBytes(expTae.BigEndian)))
                    throw new InvalidDataException($"TAE slot {e.ID} event {eventCount} ({expected.Type}) mismatch, time delta {delta:R} s");
                maxTimingDelta = MathF.Max(maxTimingDelta, delta);
                eventCount++;
            }
        }
        Console.WriteLine($"  [PASS] chr/c0000.anibnd.dcx: {actCustom.Length} custom animations, {eventCount} events, max time delta {maxTimingDelta:R} s.");


        // 3. c0000.behbnd.dcx state machine + variables + CMSG leaves
        var ser = new HavokBinarySerializer();
        hkbBehaviorGraph ReadBehGraph(string p)
        {
            var b = BND4.Read(p);
            using var ms = new MemoryStream(b.Files.Single(f => f.ID == 7000500).Bytes.ToArray());
            return GroundPoseBehbndBinder.GetGraph((hkRootLevelContainer)ser.Read(ms));
        }
        var actG = ReadBehGraph(Path.Combine(actualRoot, "chr", "c0000.behbnd.dcx"));
        var expG = ReadBehGraph(Path.Combine(expectedRoot, "chr", "c0000.behbnd.dcx"));
        if (!actG.m_data!.m_stringData!.m_eventNames.SequenceEqual(expG.m_data!.m_stringData!.m_eventNames))
            throw new InvalidDataException("c0000.behbnd event names mismatch");
        if (!actG.m_data.m_stringData.m_variableNames.SequenceEqual(expG.m_data.m_stringData.m_variableNames))
            throw new InvalidDataException("c0000.behbnd variable names mismatch");
        if (!VariableDefinitions(actG).SequenceEqual(VariableDefinitions(expG)))
            throw new InvalidDataException("c0000.behbnd variable definitions mismatch");
        if (!ActionBindings(actG).SequenceEqual(ActionBindings(expG)))
            throw new InvalidDataException("FFXIV_Action_SM bindings mismatch");
        var actTargets = GroundPoseBehbndBinder.FindTargets(actG).ToDictionary(n => n.m_name!);
        var expTargets = GroundPoseBehbndBinder.FindTargets(expG).ToDictionary(n => n.m_name!);
        if (expTargets.Count != 13 || actTargets.Count != 13)
            throw new InvalidDataException("Expected 13 CMSG nodes in each behavior graph");
        foreach (var (name, expNode) in expTargets)
        {
            var actNode = actTargets[name];
            var actBinding = actNode.m_variableBindingSet!.m_bindings.Single();
            var expBinding = expNode.m_variableBindingSet!.m_bindings.Single();
            if ((actBinding.m_memberPath, actBinding.m_variableIndex, actBinding.m_bitIndex, actBinding.m_bindingType)
                != (expBinding.m_memberPath, expBinding.m_variableIndex, expBinding.m_bitIndex, expBinding.m_bindingType))
                throw new InvalidDataException($"CMSG {name} variable binding mismatch");
            var actLeaves = actNode.m_generators.OfType<hkbClipGenerator>().Select(g => ClipBinding(actG, g));
            var expLeaves = expNode.m_generators.OfType<hkbClipGenerator>().Select(g => ClipBinding(expG, g));
            if (!actLeaves.SequenceEqual(expLeaves))
                throw new InvalidDataException($"CMSG {name} leaves mismatch");
        }
        Console.WriteLine($"  [PASS] chr/c0000.behbnd.dcx: {actG.m_data.m_stringData.m_eventNames.Count} events, {actG.m_data.m_stringData.m_variableNames.Count} vars, 13/13 CMSG ground pose bindings matched.");

        // 4. c0000_a00_hi.anibnd.dcx 236 HKX slots
        var actHi = BND4.Read(Path.Combine(actualRoot, "chr", "c0000_a00_hi.anibnd.dcx"));
        var expHi = BND4.Read(Path.Combine(expectedRoot, "chr", "c0000_a00_hi.anibnd.dcx"));
        var actIds = actHi.Files.Where(f => f.ID is >= 1000700000 and < 1000900000).Select(f => f.ID).Order().ToArray();
        var expIds = expHi.Files.Where(f => f.ID is >= 1000700000 and < 1000900000).Select(f => f.ID).Order().ToArray();
        if (actIds.Length != 236 || !actIds.SequenceEqual(expIds))
            throw new InvalidDataException($"c0000_a00_hi custom HKX ID set mismatch ({actIds.Length} vs {expIds.Length})");
        var actClips = actHi.Files.Where(f => actIds.Contains(f.ID)).OrderBy(f => f.ID);
        var expClips = expHi.Files.Where(f => expIds.Contains(f.ID)).OrderBy(f => f.ID);
        int sameBytes = actClips.Zip(expClips).Count(pair => pair.First.Bytes.Span.SequenceEqual(pair.Second.Bytes.Span));
        if (requireIdenticalClips && sameBytes != expIds.Length)
            throw new InvalidDataException($"Reference-seeded HKX copy mismatch: {sameBytes}/{expIds.Length} byte-identical");
        Console.WriteLine($"  [PASS] chr/c0000_a00_hi.anibnd.dcx: {actIds.Length}/{expIds.Length} custom HKX slots present, {sameBytes} byte-identical.");
        CleanroomHkxAudit.Audit(erGameDir,
            actClips.ToDictionary(f => f.ID - 1000000000, f => (ReadOnlyMemory<byte>)f.Bytes),
            expClips.ToDictionary(f => f.ID - 1000000000, f => (ReadOnlyMemory<byte>)f.Bytes));
    }

    private static void CompareBinderMembers(BND4 actual, BND4 expected, int modifiedId)
    {
        var expectedById = expected.Files.ToDictionary(f => f.ID);
        if (actual.Files.Count != expectedById.Count)
            throw new InvalidDataException("Binder member count mismatch");
        foreach (var member in actual.Files)
        {
            if (!expectedById.TryGetValue(member.ID, out var reference) || member.Name != reference.Name
                || member.Flags != reference.Flags || (member.ID != modifiedId
                    && !member.Bytes.Span.SequenceEqual(reference.Bytes.Span)))
                throw new InvalidDataException($"Binder member mismatch: {member.ID} {member.Name}");
        }
    }

    private static IEnumerable<object> VariableDefinitions(hkbBehaviorGraph graph)
    {
        var data = graph.m_data!;
        for (int i = 0; i < data.m_stringData!.m_variableNames.Count; i++)
        {
            yield return (data.m_variableInfos[i].m_type,
                data.m_variableInitialValues!.m_wordVariableValues[i].m_value,
                data.m_variableBounds[i].m_min.m_value, data.m_variableBounds[i].m_max.m_value);
        }
    }

    private static object ClipBinding(hkbBehaviorGraph graph, hkbClipGenerator clip) =>
        (clip.m_name, clip.m_animationName, clip.m_mode,
            clip.m_animationInternalId < 0 ? null : graph.m_data!.m_stringData!.m_animationNames[clip.m_animationInternalId]);


    private static IEnumerable<object> ActionBindings(hkbBehaviorGraph graph)
    {
        var actionSm = BehbndBuilder.FindStateMachine(graph.m_rootGenerator, BehbndBuilder.CustomSmName)
            ?? throw new InvalidDataException("Missing FFXIV_Action_SM");
        var strings = graph.m_data!.m_stringData!;
        if (actionSm.m_states.Count != 208 || actionSm.m_wildcardTransitions?.m_transitions.Count != 208)
            throw new InvalidDataException("Expected 208 FFXIV_Action_SM states and wildcard transitions");
        foreach (var transition in actionSm.m_wildcardTransitions.m_transitions)
        {
            var state = actionSm.m_states.Single(s => s!.m_stateId == transition.m_toStateId)!;
            var generator = (CustomManualSelectorGenerator)state.m_generator!;
            var clip = (hkbClipGenerator)generator.m_generators.Single()!;
            var blend = (hkbBlendingTransitionEffect)transition.m_transition!;
            yield return (state.m_stateId, state.m_name, state.m_enable, transition.m_eventId,
                strings.m_eventNames[transition.m_eventId], transition.m_flags, generator.m_animId,
                generator.m_enableScript, generator.m_enableTae, clip.m_animationName, clip.m_mode,
                strings.m_animationNames[clip.m_animationInternalId], blend.m_selfTransitionMode, blend.m_duration);
        }
    }


    public static void RunSelfTestFromReference(string erGameDir, string referenceModAssetsDir)
    {
        string tempRoot = Path.Combine(Path.GetTempPath(), $"era-w14a-anibnd-selftest-{Guid.NewGuid():N}");
        string input = Path.Combine(tempRoot, "input");
        string output = Path.Combine(tempRoot, "output");
        try
        {
            ExportReference(erGameDir, referenceModAssetsDir, input, exportClips: true);
            RunBuild(erGameDir, Path.Combine(input, "cleanroom-manifest.txt"), output);
            RunCleanroomCompare(erGameDir, output, referenceModAssetsDir, requireIdenticalClips: true);
        }
        finally
        {
            if (Directory.Exists(tempRoot))
                Directory.Delete(tempRoot, recursive: true);
        }
    }

    public static void ExportClips(string erGameDir, string assetRoot, string outDir)
    {
        ErGameArchiveSource.EnsureOodleLoaded(erGameDir);
        var hi = BND4.Read(Path.Combine(assetRoot, "chr", "c0000_a00_hi.anibnd.dcx"));
        var clips = hi.Files.Where(f => f.ID is >= 1000700000 and < 1000900000).ToArray();
        if (clips.Length != 236 || clips.Select(f => f.ID).Distinct().Count() != 236)
            throw new InvalidDataException($"Expected 236 unique custom HKX members, found {clips.Length}");
        CreateEmptyDirectory(outDir);
        WriteClips(clips, outDir);
    }

    private static void WriteClips(IEnumerable<BinderFile> clips, string outDir)
    {
        foreach (var clip in clips)
            File.WriteAllBytes(Path.Combine(outDir, $"a000_{clip.ID - 1000000000:D6}.hkx"), clip.Bytes.ToArray());
    }


    public static void ExportReference(string erGameDir, string referenceModAssetsDir, string outDir, bool exportClips)
    {
        string hkxDir = Path.GetFullPath(outDir);
        CreateEmptyDirectory(hkxDir);
        ErGameArchiveSource.EnsureOodleLoaded(erGameDir);
        // Extract reference custom HKXs + build manifest from reference mod-assets metadata
        var refHi = BND4.Read(Path.Combine(referenceModAssetsDir, "chr", "c0000_a00_hi.anibnd.dcx"));
        var refAni = BND4.Read(Path.Combine(referenceModAssetsDir, "chr", "c0000.anibnd.dcx"));
        var refBeh = BND4.Read(Path.Combine(referenceModAssetsDir, "chr", "c0000.behbnd.dcx"));
        var refTae = TAE.Read(refAni.Files.Single(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase)).Bytes);

        var ser = new HavokBinarySerializer();
        hkbBehaviorGraph refGraph;
        using (var ms = new MemoryStream(refBeh.Files.Single(f => f.ID == 7000500).Bytes.ToArray()))
            refGraph = GroundPoseBehbndBinder.GetGraph((hkRootLevelContainer)ser.Read(ms));

        var sm = BehbndBuilder.FindStateMachine(refGraph.m_rootGenerator, BehbndBuilder.CustomSmName)
            ?? throw new InvalidDataException("Reference missing FFXIV_Action_SM");
        var evNames = refGraph.m_data!.m_stringData!.m_eventNames;

        var animToEv = new List<(int AnimId, string EventName, bool IsLoop)>();
        foreach (var tr in sm.m_wildcardTransitions!.m_transitions)
        {
            var st = sm.m_states.Single(s => s!.m_stateId == tr.m_toStateId)!;
            var cmsg = (CustomManualSelectorGenerator)st.m_generator!;
            var clip = (hkbClipGenerator)cmsg.m_generators[0]!;
            animToEv.Add((cmsg.m_animId, evNames[tr.m_eventId]!, clip.m_mode == hkbClipGenerator.PlaybackMode.MODE_LOOPING));
        }

        var lines = new List<string>();
        var taeById = refTae.Animations.ToDictionary(a => (int)a.ID);
        if (exportClips)
            WriteClips(refHi.Files.Where(f => f.ID is >= 1000700000 and < 1000900000), hkxDir);

        foreach (var (animId, evName, isLoop) in animToEv)
        {
            var taeAnim = taeById[animId];
            float maxEnd = taeAnim.Events.Where(e => e.Type == 790).Select(e => e.EndTime).DefaultIfEmpty(3.033f).Max();
            float dur = MathF.Max(0.1f, maxEnd - 0.50f);
            var opts = new List<string>();
            var sheathe = new List<string>();
            var scab = new List<string>();
            foreach (var ev in taeAnim.Events.Where(e => e.Type == 712))
            {
                byte[] pb = ev.GetParameterBytes(refTae.BigEndian);
                string win = string.Create(CultureInfo.InvariantCulture, $"{ev.StartTime:R}-{ev.EndTime:R}");
                if (pb[1] == 3) sheathe.Add(win);
                else if (pb[2] == 1 && pb[3] == 0) scab.Add(win);
            }
            if (sheathe.Count > 0) opts.Add("sheathe=" + string.Join(",", sheathe));
            if (scab.Count > 0) opts.Add("scabbard_lh=" + string.Join(",", scab));
            opts.Add("beh=" + evName);
            string hkxPath = Path.Combine(hkxDir, $"a000_{animId:D6}.hkx");
            lines.Add(string.Create(CultureInfo.InvariantCulture,
                $"a000:{animId}|{hkxPath}|{dur:R}|{evName}|{(isLoop ? 1 : 0)}|{string.Join(";", opts)}"));
        }

        foreach (int poseId in GroundPoseBehbndBinder.AllGroundPoseAnimIds())
        {
            string hkxPath = Path.Combine(hkxDir, $"a000_{poseId:D6}.hkx");
            lines.Add($"a000:{poseId}|{hkxPath}|1.0|GroundPose_{poseId}|1|");
        }

        File.WriteAllLines(Path.Combine(hkxDir, "cleanroom-manifest.txt"), lines);
        var events = refTae.Animations.Where(a => animToEv.Any(slot => slot.AnimId == a.ID))
            .SelectMany(a => a.Events.Select(e => string.Create(CultureInfo.InvariantCulture,
                $"{a.ID}\t{e.Type}\t{e.StartTime:R}\t{e.EndTime:R}\t{Convert.ToHexString(e.GetParameterBytes(refTae.BigEndian))}")));
        File.WriteAllLines(Path.Combine(hkxDir, "tae.tsv"), events);
    }

    internal static void CreateEmptyDirectory(string path)
    {
        Directory.CreateDirectory(path);
        if (Directory.EnumerateFileSystemEntries(path).Any())
            throw new IOException($"Output directory must be empty: {path}");
    }


    internal static List<SamuraiSlotSpec> LoadManifest(string manifestPath)
    {
        var slots = new List<SamuraiSlotSpec>();
        var ids = new HashSet<int>();
        foreach (string line in File.ReadAllLines(manifestPath))
        {
            var slot = ParseSlotLine(line);
            if (slot != null)
            {
                if (slot.Category != 0 || slot.LocalId is < 700000 or >= 900000 || !ids.Add(slot.LocalId)
                    || !float.IsFinite(slot.DurationSec) || slot.DurationSec <= 0)
                    throw new InvalidDataException($"Invalid or repeated cleanroom slot a{slot.Category:D3}:{slot.LocalId}");
                slots.Add(slot with { HkxPath = Path.GetFullPath(slot.HkxPath, Path.GetDirectoryName(manifestPath)!) });
            }
        }
        return slots;
    }

    internal static SamuraiSlotSpec? ParseSlotLine(string line)
    {
        var trimmed = line.Trim();
        if (string.IsNullOrEmpty(trimmed) || trimmed.StartsWith('#'))
            return null;
        var parts = trimmed.Split('|');
        if (parts.Length < 3)
            throw new ArgumentException($"Invalid manifest line: {trimmed}");

        string idToken = parts[0].Trim();
        int category = 29;
        if (idToken.StartsWith("a000:", StringComparison.OrdinalIgnoreCase))
        {
            category = 0;
            idToken = idToken[5..];
        }
        else if (idToken.StartsWith("a029:", StringComparison.OrdinalIgnoreCase))
        {
            category = 29;
            idToken = idToken[5..];
        }
        int localId = int.Parse(idToken, CultureInfo.InvariantCulture);
        string hkxPath = parts[1].Trim();
        float dur = float.Parse(parts[2].Trim(), CultureInfo.InvariantCulture);
        string label = parts.Length >= 4 && !string.IsNullOrWhiteSpace(parts[3]) ? parts[3].Trim() : $"Custom(a{category:D3}_{localId})";
        bool isLoop = parts.Length >= 5 && (parts[4].Trim() == "1" || parts[4].Trim().Equals("true", StringComparison.OrdinalIgnoreCase));
        var (sheathe, scabbardLh, behEvent) = parts.Length >= 6
            ? ParseTaeOptionSpec(parts[5])
            : (new List<SheatheWindow>(), new List<SheatheWindow>(), (string?)null);

        return new SamuraiSlotSpec(localId, hkxPath, dur, label, isLoop, category, sheathe, scabbardLh, behEvent);
    }

    private static List<SheatheWindow> ParseWindowTokens(string rawRange, string spec)
    {
        var list = new List<SheatheWindow>();
        foreach (var seg in rawRange.Split(',', StringSplitOptions.RemoveEmptyEntries))
        {
            int dash = seg.IndexOf('-');
            if (dash <= 0)
                throw new ArgumentException($"Invalid window '{seg}' in '{spec}'");
            float st = float.Parse(seg[..dash], CultureInfo.InvariantCulture);
            string endTok = seg[(dash + 1)..].Trim();
            float? en = endTok.Equals("END", StringComparison.OrdinalIgnoreCase)
                ? null
                : float.Parse(endTok, CultureInfo.InvariantCulture);
            list.Add(new SheatheWindow(st, en));
        }
        return list;
    }

    private static (List<SheatheWindow> Sheathe, List<SheatheWindow> ScabbardLh, string? BehEventName) ParseTaeOptionSpec(string spec)
    {
        var sheathe = new List<SheatheWindow>();
        var scabbardLh = new List<SheatheWindow>();
        string? behEvent = null;
        foreach (var tokRaw in spec.Split(';', StringSplitOptions.RemoveEmptyEntries))
        {
            var tok = tokRaw.Trim();
            if (tok.StartsWith("sheathe=", StringComparison.OrdinalIgnoreCase))
                sheathe.AddRange(ParseWindowTokens(tok[8..], spec));
            else if (tok.StartsWith("scabbard_lh=", StringComparison.OrdinalIgnoreCase))
                scabbardLh.AddRange(ParseWindowTokens(tok[12..], spec));
            else if (tok.StartsWith("beh=", StringComparison.OrdinalIgnoreCase))
                behEvent = tok[4..].Trim();
        }
        return (sheathe, scabbardLh, behEvent);
    }
}
