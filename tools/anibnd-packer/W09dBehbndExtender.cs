using System.Collections;
using System.Globalization;
using System.Reflection;
using System.Security.Cryptography;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

internal static class W09dBehbndExtender
{
    private static readonly (int Native, int Sam, int Rdm, int Sch, string VarName)[] Mappings =
    [
        (0, 701046, 702070, 703051, "FFXIV_SamuraiIdleAnimId"),
        (20100, 701060, 702071, 703052, "FFXIV_SamuraiRunFrontLightAnimId"),
        (20110, 701061, 702072, 703053, "FFXIV_SamuraiRunFrontHeavyAnimId"),
        (20120, 701062, 702073, 703054, "FFXIV_SamuraiRunFrontOverAnimId"),
        (20200, 701050, 702074, 703055, "FFXIV_SamuraiDashFrontLightAnimId"),
        (20210, 701051, 702075, 703056, "FFXIV_SamuraiDashFrontHeavyAnimId"),
        (20220, 701052, 702076, 703057, "FFXIV_SamuraiDashFrontOverAnimId"),
    ];

    public static void Run(string baseBehbndPath, string outBehbndPath, string anibndPath)
    {
        if (!File.Exists(baseBehbndPath))
            throw new FileNotFoundException($"Base behbnd missing: {baseBehbndPath}");
        if (!File.Exists(anibndPath))
            throw new FileNotFoundException($"ANIBND missing: {anibndPath}");

        var codec = new HavokBinarySerializer();
        var baseBytes = File.ReadAllBytes(baseBehbndPath);
        var bnd = BND4.Read(baseBytes);
        var anibnd = BND4.Read(anibndPath);

        var main = bnd.Files.Single(f => f.ID == 7000500);
        byte[] beforeMain = main.Bytes.ToArray();
        var root = ReadHkx(codec, beforeMain);
        Require(beforeMain.AsSpan().SequenceEqual(WriteHkx(codec, root)), "unmodified base main HKX byte roundtrip");

        var graph = GetGraph(root);
        var data = graph.m_data ?? throw new InvalidDataException("graph.m_data is null");
        var strings = data.m_stringData ?? throw new InvalidDataException("graph.m_data.m_stringData is null");
        var words = data.m_variableInitialValues?.m_wordVariableValues
            ?? throw new InvalidDataException("m_wordVariableValues is null");

        int poseSlot = strings.m_variableNames.IndexOf("FFXIV_SamuraiGroundPose");
        int origVarCount = words.Count;
        int origAnimCount = strings.m_animationNames.Count;
        var origVarNames = strings.m_variableNames.ToArray();

        Require(
            poseSlot == 395 &&
            origVarCount == 403 &&
            strings.m_variableNames.Count == origVarCount &&
            data.m_variableInfos.Count == origVarCount &&
            data.m_variableBounds.Count == origVarCount &&
            (int)data.m_variableInfos[poseSlot].m_type == 2 &&
            words[poseSlot].m_value == 0,
            $"Unexpected W09d base variable layout (poseSlot={poseSlot}, count={origVarCount})"
        );

        // Widen variable bounds without adding, removing, or renaming any variable!
        data.m_variableBounds[poseSlot].m_min = new hkbVariableValue { m_value = 0 };
        data.m_variableBounds[poseSlot].m_max = new hkbVariableValue { m_value = 16 };

        var targets = FindTargets(graph);
        Require(targets.Length == 13, $"Expected 13 target CMSG nodes, got {targets.Length}");

        int leavesAdded = 0;
        foreach (var (nativeId, samId, rdmId, _, varName) in Mappings)
        {
            int slot = strings.m_variableNames.IndexOf(varName);
            Require(slot is >= 396 and <= 402, $"Variable {varName} missing or wrong slot ({slot})");
            Require((int)data.m_variableInfos[slot].m_type == 3 && words[slot].m_value == nativeId,
                $"Variable {varName} type/init mismatch");

            data.m_variableBounds[slot].m_min = new hkbVariableValue { m_value = nativeId };
            data.m_variableBounds[slot].m_max = new hkbVariableValue { m_value = 999999 };

            // Confirm both SAM and RDM HKX members exist in the packed ANIBND
            var samMember = anibnd.Files.Single(f => f.ID == 1000000000 + samId);
            var rdmMember = anibnd.Files.Single(f => f.ID == 1000000000 + rdmId);
            string rdmAsset = rdmMember.Name.Split('\\', '/').Last();
            Require(rdmAsset == $"a000_{rdmId:D6}.hkx", $"Unexpected RDM member name: {rdmMember.Name}");
            Require(samMember.Name.Split('\\', '/').Last() == $"a000_{samId:D6}.hkx",
                $"Unexpected SAM member name: {samMember.Name}");

            string animPath = $@"..\..\..\..\Model\chr\c0000\hkx\a000\{rdmAsset}";
            Require(!strings.m_animationNames.Contains(animPath), $"Animation path already present: {animPath}");
            short animIdx = checked((short)strings.m_animationNames.Count);
            strings.m_animationNames.Add(animPath);

            var matchingNodes = targets.Where(n => n.m_animId == nativeId).ToArray();
            Require(matchingNodes.Length > 0, $"No CMSG nodes for native {nativeId}");

            foreach (var node in matchingNodes)
            {
                Require(node.m_variableBindingSet is not null, $"Missing variable binding on {node.m_name}");
                var binding = node.m_variableBindingSet!.m_bindings.Single();
                Require(
                    binding.m_memberPath == "animId" &&
                    binding.m_variableIndex == slot &&
                    binding.m_bitIndex == -1 &&
                    (int)binding.m_bindingType == 0,
                    $"Unexpected variable binding on {node.m_name}"
                );

                string expectedSamLeafName = $"a000_{nativeId:D6}_W09d_a000_{samId:D6}";
                var existingSamLeaf = node.m_generators[^1] as hkbClipGenerator
                    ?? throw new InvalidDataException($"Last leaf on {node.m_name} is not hkbClipGenerator");
                Require(existingSamLeaf.m_name == expectedSamLeafName,
                    $"Expected SAM leaf {expectedSamLeafName} on {node.m_name}, got {existingSamLeaf.m_name}");

                var original = Select(node, nativeId, 0);
                Require(!original.m_name!.Contains("_W09d_", StringComparison.Ordinal) && TaeId(original.m_name!) == nativeId,
                    $"Native selection unexpected on {node.m_name}: {original.m_name}");

                var rdmLeaf = CloneClip(original);
                rdmLeaf.m_name = $"a000_{nativeId:D6}_W09d_a000_{rdmId:D6}";
                rdmLeaf.m_animationInternalId = animIdx;
                if (!string.IsNullOrEmpty(original.m_animationName))
                    rdmLeaf.m_animationName = Path.GetFileNameWithoutExtension(rdmAsset);

                node.m_generators.Add(rdmLeaf);
                leavesAdded++;
            }

            Console.WriteLine(
                $"  [+] Added RDM {nativeId:D6} -> {rdmId:D6} (slot={slot}, animIdx={animIdx}, " +
                $"nodes={matchingNodes.Length}, hkx={rdmMember.Bytes.Length} B)"
            );
        }

        Require(leavesAdded == 13, $"Expected 13 RDM leaves added, got {leavesAdded}");

        byte[] updatedMain = WriteHkx(codec, root);
        main.Bytes = updatedMain;

        string? outDir = Path.GetDirectoryName(outBehbndPath);
        if (!string.IsNullOrEmpty(outDir))
            Directory.CreateDirectory(outDir);
        bnd.Write(outBehbndPath, bnd.Compression);

        // === FULL READ-BACK & 3-STATE SELECTION VERIFICATION ===
        byte[] outRaw = File.ReadAllBytes(outBehbndPath);
        var repacked = BND4.Read(outRaw);
        var baseBndRead = BND4.Read(baseBytes);
        Require(repacked.Files.Count == baseBndRead.Files.Count,
            $"BND4 file count changed: {repacked.Files.Count} != {baseBndRead.Files.Count}");
        foreach (var (bf, af) in baseBndRead.Files.Zip(repacked.Files))
        {
            Require(bf.ID == af.ID && bf.Name == af.Name && bf.Flags == af.Flags,
                $"BND4 metadata changed on member {bf.ID}");
            if (bf.ID != 7000500)
                Require(bf.Bytes.Span.SequenceEqual(af.Bytes.Span),
                    $"Non-main behbnd member modified: {bf.ID} ({bf.Name})");
        }

        byte[] readbackMain = repacked.Files.Single(f => f.ID == 7000500).Bytes.ToArray();
        var decodedRoot = ReadHkx(codec, readbackMain);
        Require(readbackMain.AsSpan().SequenceEqual(WriteHkx(codec, decodedRoot)),
            "Read-back main HKX exact byte roundtrip failed");

        var decodedGraph = GetGraph(decodedRoot);
        var decodedData = decodedGraph.m_data!;
        var decodedStrings = decodedData.m_stringData!;
        var decodedWords = decodedData.m_variableInitialValues!.m_wordVariableValues;

        Require((int)decodedGraph.m_variableMode == 0, "m_variableMode must remain 0");
        Require(decodedStrings.m_variableNames.SequenceEqual(origVarNames),
            "Variable names changed! Zero new/renamed variables allowed.");
        Require(decodedStrings.m_animationNames.Count == origAnimCount + 7,
            $"Animation count mismatch: {decodedStrings.m_animationNames.Count} != {origAnimCount + 7}");
        Require(
            decodedData.m_variableBounds[poseSlot].m_min.m_value == 0 &&
            decodedData.m_variableBounds[poseSlot].m_max.m_value == 16 &&
            decodedWords[poseSlot].m_value == 0,
            "FFXIV_SamuraiGroundPose bounds/init verification failed"
        );

        var baseTargets = FindTargets(GetGraph(ReadHkx(codec, beforeMain))).ToDictionary(n => n.m_name!);
        int vanillaChecks = 0, samuraiChecks = 0, redmageChecks = 0;

        foreach (var node in FindTargets(decodedGraph))
        {
            var oldNode = baseTargets[node.m_name!];
            var map = Mappings.Single(m => m.Native == node.m_animId);
            int slot = decodedStrings.m_variableNames.IndexOf(map.VarName);
            var bounds = decodedData.m_variableBounds[slot];
            var binding = node.m_variableBindingSet!.m_bindings.Single();

            Require(
                binding.m_memberPath == "animId" &&
                binding.m_variableIndex == slot &&
                binding.m_bitIndex == -1 &&
                (int)binding.m_bindingType == 0 &&
                (int)decodedData.m_variableInfos[slot].m_type == 3 &&
                decodedWords[slot].m_value == map.Native &&
                bounds.m_min.m_value == map.Native &&
                bounds.m_max.m_value == 999999,
                $"Binding/bounds check failed on {node.m_name}"
            );

            Require(node.m_generators.Count == oldNode.m_generators.Count + 1,
                $"Generator count check failed on {node.m_name}");

            var origLeaf = Select(oldNode, map.Native, 0);
            var samLeaf = node.m_generators[^2] as hkbClipGenerator
                ?? throw new InvalidDataException($"Missing SAM leaf on {node.m_name}");
            var rdmLeaf = node.m_generators[^1] as hkbClipGenerator
                ?? throw new InvalidDataException($"Missing RDM leaf on {node.m_name}");

            Require(
                samLeaf.m_name == $"a000_{map.Native:D6}_W09d_a000_{map.Sam:D6}" &&
                rdmLeaf.m_name == $"a000_{map.Native:D6}_W09d_a000_{map.Rdm:D6}" &&
                TaeId(samLeaf.m_name!) == map.Native &&
                TaeId(rdmLeaf.m_name!) == map.Native &&
                decodedStrings.m_animationNames[samLeaf.m_animationInternalId]!.EndsWith($"a000_{map.Sam:D6}.hkx", StringComparison.Ordinal) &&
                decodedStrings.m_animationNames[rdmLeaf.m_animationInternalId]!.EndsWith($"a000_{map.Rdm:D6}.hkx", StringComparison.Ordinal) &&
                rdmLeaf.m_mode == origLeaf.m_mode &&
                rdmLeaf.m_playbackSpeed == origLeaf.m_playbackSpeed &&
                rdmLeaf.m_startTime == origLeaf.m_startTime &&
                rdmLeaf.m_cropStartAmountLocalTime == origLeaf.m_cropStartAmountLocalTime &&
                rdmLeaf.m_cropEndAmountLocalTime == origLeaf.m_cropEndAmountLocalTime &&
                node.m_enableTae == oldNode.m_enableTae &&
                node.m_enableScript == oldNode.m_enableScript,
                $"Leaf parity check failed on {node.m_name}"
            );

            for (int category = 0; category < 1000; category++)
            {
                var selVan = Select(node, map.Native, category);
                var oldVan = Select(oldNode, map.Native, category);
                Require(selVan.m_name == oldVan.m_name,
                    $"Vanilla fallback changed on {node.m_name} cat={category}: {selVan.m_name} != {oldVan.m_name}");
                vanillaChecks++;

                var selSam = Select(node, map.Sam, category);
                Require(ReferenceEquals(selSam, samLeaf),
                    $"Samurai selection mismatch on {node.m_name} cat={category}: got {selSam.m_name}");
                samuraiChecks++;

                var selRdm = Select(node, map.Rdm, category);
                Require(ReferenceEquals(selRdm, rdmLeaf),
                    $"RedMage selection mismatch on {node.m_name} cat={category}: got {selRdm.m_name}");
                redmageChecks++;
            }
        }

        string outSha = Convert.ToHexString(SHA256.HashData(outRaw)).ToLowerInvariant();
        string mainSha = Convert.ToHexString(SHA256.HashData(readbackMain)).ToLowerInvariant();
        Console.WriteLine(
            $"  [PASS] Extended {outBehbndPath} ({outRaw.Length} B, sha256={outSha}, main_sha={mainSha[..12]}...)"
        );
        Console.WriteLine(
            $"  [PASS] Variables=403 unchanged (bounds: slot395=[0..16], slots396..402=[native..999999]), " +
            $"anims={origAnimCount}->{decodedStrings.m_animationNames.Count} (+7), leaves=+13 RDM"
        );
        Console.WriteLine(
            $"  [PASS] 3-state selection: Vanilla={vanillaChecks}/13000, Samurai={samuraiChecks}/13000, RedMage={redmageChecks}/13000 (39000/39000 PASS)"
        );
    }

    public static void AppendGroundPose(string baseBehbndPath, string outBehbndPath, string anibndPath, bool darkKnight)
    {
        if (!File.Exists(baseBehbndPath))
            throw new FileNotFoundException($"Base behbnd missing: {baseBehbndPath}");
        if (!File.Exists(anibndPath))
            throw new FileNotFoundException($"ANIBND missing: {anibndPath}");

        var codec = new HavokBinarySerializer();
        var baseBytes = File.ReadAllBytes(baseBehbndPath);
        var bnd = BND4.Read(baseBytes);
        var anibnd = BND4.Read(anibndPath);

        var main = bnd.Files.Single(f => f.ID == 7000500);
        byte[] beforeMain = main.Bytes.ToArray();
        var root = ReadHkx(codec, beforeMain);
        Require(beforeMain.AsSpan().SequenceEqual(WriteHkx(codec, root)), "unmodified base main HKX byte roundtrip");

        var graph = GetGraph(root);
        var data = graph.m_data ?? throw new InvalidDataException("graph.m_data is null");
        var strings = data.m_stringData ?? throw new InvalidDataException("graph.m_data.m_stringData is null");
        var words = data.m_variableInitialValues?.m_wordVariableValues
            ?? throw new InvalidDataException("m_wordVariableValues is null");

        int poseSlot = strings.m_variableNames.IndexOf("FFXIV_SamuraiGroundPose");
        int origVarCount = words.Count;
        int origAnimCount = strings.m_animationNames.Count;
        var origVarNames = strings.m_variableNames.ToArray();

        Require(
            poseSlot == 395 &&
            origVarCount == 403 &&
            strings.m_variableNames.Count == origVarCount &&
            data.m_variableInfos.Count == origVarCount &&
            data.m_variableBounds.Count == origVarCount &&
            (int)data.m_variableInfos[poseSlot].m_type == 2 &&
            words[poseSlot].m_value == 0 &&
            data.m_variableBounds[poseSlot].m_min.m_value == 0 &&
            data.m_variableBounds[poseSlot].m_max.m_value == 16,
            $"Unexpected W09d+RDM base variable layout (poseSlot={poseSlot}, count={origVarCount})"
        );

        var targets = FindTargets(graph);
        Require(targets.Length == 13, $"Expected 13 target CMSG nodes, got {targets.Length}");

        string job = darkKnight ? "DRK" : "SCH";
        int leavesAdded = 0;
        foreach (var (nativeId, samId, rdmId, schId, varName) in Mappings)
        {
            int slot = strings.m_variableNames.IndexOf(varName);
            Require(slot is >= 396 and <= 402, $"Variable {varName} missing or wrong slot ({slot})");
            Require((int)data.m_variableInfos[slot].m_type == 3 && words[slot].m_value == nativeId,
                $"Variable {varName} type/init mismatch");

            var samMember = anibnd.Files.Single(f => f.ID == 1000000000 + samId);
            var rdmMember = anibnd.Files.Single(f => f.ID == 1000000000 + rdmId);
            int newId = darkKnight ? schId + 1000 : schId;
            var newMember = anibnd.Files.Single(f => f.ID == 1000000000 + newId);
            string newAsset = newMember.Name.Split('\\', '/').Last();
            Require(newAsset == $"a000_{newId:D6}.hkx", $"Unexpected {job} member name: {newMember.Name}");
            Require(samMember.Name.Split('\\', '/').Last() == $"a000_{samId:D6}.hkx", $"Unexpected SAM member name: {samMember.Name}");
            Require(rdmMember.Name.Split('\\', '/').Last() == $"a000_{rdmId:D6}.hkx", $"Unexpected RDM member name: {rdmMember.Name}");

            string animPath = $@"..\..\..\..\Model\chr\c0000\hkx\a000\{newAsset}";
            Require(!strings.m_animationNames.Contains(animPath), $"Animation path already present: {animPath}");
            short animIdx = checked((short)strings.m_animationNames.Count);
            strings.m_animationNames.Add(animPath);

            var matchingNodes = targets.Where(n => n.m_animId == nativeId).ToArray();
            Require(matchingNodes.Length > 0, $"No CMSG nodes for native {nativeId}");

            foreach (var node in matchingNodes)
            {
                int[] oldPoseIds = darkKnight ? [samId, rdmId, schId] : [samId, rdmId];
                for (int i = 0; i < oldPoseIds.Length; i++)
                {
                    int index = node.m_generators.Count - oldPoseIds.Length + i;
                    Require(index >= 0 && node.m_generators[index] is hkbClipGenerator leaf &&
                        leaf.m_name == $"a000_{nativeId:D6}_W09d_a000_{oldPoseIds[i]:D6}",
                        $"Missing existing pose {oldPoseIds[i]} on {node.m_name}");
                }

                var original = Select(node, nativeId, 0);
                var newLeaf = CloneClip(original);
                newLeaf.m_name = $"a000_{nativeId:D6}_W09d_a000_{newId:D6}";
                newLeaf.m_animationInternalId = animIdx;
                if (!string.IsNullOrEmpty(original.m_animationName))
                    newLeaf.m_animationName = Path.GetFileNameWithoutExtension(newAsset);

                node.m_generators.Add(newLeaf);
                leavesAdded++;
            }

            Console.WriteLine(
                $"  [+] Added {job} {nativeId:D6} -> {newId:D6} (slot={slot}, animIdx={animIdx}, " +
                $"nodes={matchingNodes.Length}, hkx={newMember.Bytes.Length} B)"
            );
        }

        Require(leavesAdded == 13, $"Expected 13 SCH leaves added, got {leavesAdded}");

        main.Bytes = WriteHkx(codec, root);
        string? outDir = Path.GetDirectoryName(outBehbndPath);
        if (!string.IsNullOrEmpty(outDir))
            Directory.CreateDirectory(outDir);
        bnd.Write(outBehbndPath, bnd.Compression);

        // Check all previous selections and the added sequence against the exported graph.
        byte[] outRaw = File.ReadAllBytes(outBehbndPath);
        var repacked = BND4.Read(outRaw);
        var baseBndRead = BND4.Read(baseBytes);
        Require(repacked.Files.Count == baseBndRead.Files.Count, "BND4 file count changed");
        foreach (var (bf, af) in baseBndRead.Files.Zip(repacked.Files))
        {
            Require(bf.ID == af.ID && bf.Name == af.Name && bf.Flags == af.Flags, $"BND4 metadata changed on {bf.ID}");
            if (bf.ID != 7000500)
                Require(bf.Bytes.Span.SequenceEqual(af.Bytes.Span), $"Non-main behbnd member modified: {bf.ID}");
        }

        byte[] readbackMain = repacked.Files.Single(f => f.ID == 7000500).Bytes.ToArray();
        var decodedRoot = ReadHkx(codec, readbackMain);
        Require(readbackMain.AsSpan().SequenceEqual(WriteHkx(codec, decodedRoot)), "Read-back main HKX byte roundtrip failed");

        var decodedGraph = GetGraph(decodedRoot);
        var decodedStrings = decodedGraph.m_data!.m_stringData!;
        Require(decodedStrings.m_variableNames.SequenceEqual(origVarNames), "Variable names changed");
        Require(decodedStrings.m_animationNames.Count == origAnimCount + 7, "Animation count mismatch");

        var baseTargets = FindTargets(GetGraph(ReadHkx(codec, beforeMain))).ToDictionary(n => n.m_name!);
        int selectionChecks = 0;
        foreach (var node in FindTargets(decodedGraph))
        {
            var oldNode = baseTargets[node.m_name!];
            var map = Mappings.Single(m => m.Native == node.m_animId);
            Require(node.m_generators.Count == oldNode.m_generators.Count + 1, $"Generator count mismatch on {node.m_name}");

            int newId = darkKnight ? map.Sch + 1000 : map.Sch;
            var newLeaf = (hkbClipGenerator)node.m_generators[^1]!;
            Require(
                newLeaf.m_name == $"a000_{map.Native:D6}_W09d_a000_{newId:D6}" &&
                TaeId(newLeaf.m_name!) == map.Native &&
                decodedStrings.m_animationNames[newLeaf.m_animationInternalId]!.EndsWith($"a000_{newId:D6}.hkx", StringComparison.Ordinal),
                $"{job} leaf check failed on {node.m_name}"
            );

            int[] oldPoseIds = darkKnight ? [map.Native, map.Sam, map.Rdm, map.Sch] : [map.Native, map.Sam, map.Rdm];
            for (int category = 0; category < 1000; category++)
            {
                foreach (int pose in oldPoseIds)
                    Require(Select(node, pose, category).m_name == Select(oldNode, pose, category).m_name,
                        $"Existing selection changed on {node.m_name}: {pose}/{category}");
                Require(ReferenceEquals(Select(node, newId, category), newLeaf), $"{job} selection failed");
                selectionChecks += oldPoseIds.Length + 1;
            }
        }

        string outSha = Convert.ToHexString(SHA256.HashData(outRaw)).ToLowerInvariant();
        Console.WriteLine($"  [PASS] Extended {outBehbndPath} ({outRaw.Length} B, sha256={outSha[..16]}..., +7 anims, +13 {job} leaves)");
        Console.WriteLine($"  [PASS] {selectionChecks} {(darkKnight ? 5 : 4)}-state CMSG/category selections");
    }

    private static hkRootLevelContainer ReadHkx(HavokBinarySerializer codec, byte[] bytes)
        => (hkRootLevelContainer)codec.Read(new MemoryStream(bytes));

    private static byte[] WriteHkx(HavokBinarySerializer codec, hkRootLevelContainer container)
    {
        using var stream = new MemoryStream();
        codec.Write(container, stream);
        return stream.ToArray();
    }

    private static hkbBehaviorGraph GetGraph(hkRootLevelContainer root)
        => root.m_namedVariants.Select(v => v.m_variant).OfType<hkbBehaviorGraph>().Single();

    private static CustomManualSelectorGenerator[] FindTargets(hkbBehaviorGraph graph)
        => Walk(graph.m_rootGenerator)
            .OfType<CustomManualSelectorGenerator>()
            .Where(c =>
                c.m_name == "Idle_CMSG" ||
                (c.m_animId is 20100 or 20110 or 20120 or 20200 or 20210 or 20220 &&
                 (c.m_name!.StartsWith("RunFront", StringComparison.Ordinal) ||
                  c.m_name.StartsWith("DashFront", StringComparison.Ordinal)) &&
                 !c.m_name.EndsWith("00", StringComparison.Ordinal)))
            .ToArray();

    private static IEnumerable<object> Walk(object? root)
    {
        var pending = new Stack<object?>();
        var seen = new HashSet<object>(ReferenceEqualityComparer.Instance);
        pending.Push(root);
        while (pending.TryPop(out var node))
        {
            if (node is null || node is string || node.GetType().IsValueType || !seen.Add(node))
                continue;
            yield return node;
            if (node is IList list)
            {
                foreach (var child in list)
                    pending.Push(child);
            }
            else
            {
                foreach (var field in node.GetType().GetFields(BindingFlags.Public | BindingFlags.Instance))
                    pending.Push(field.GetValue(node));
            }
        }
    }

    private static hkbClipGenerator CloneClip(hkbClipGenerator original)
    {
        var copy = new hkbClipGenerator();
        foreach (var field in typeof(hkbClipGenerator).GetFields(BindingFlags.Public | BindingFlags.Instance))
            field.SetValue(copy, field.GetValue(original));
        return copy;
    }

    private static hkbClipGenerator Select(CustomManualSelectorGenerator node, int animation, int category)
    {
        string suffix = (animation % 1_000_000).ToString("D6", CultureInfo.InvariantCulture);
        string preferred = $"a{category + animation / 1_000_000:D3}_{suffix}";
        string fallback = $"a000_{suffix}";
        return (hkbClipGenerator)(
            node.m_generators.FirstOrDefault(c => c!.m_name!.Contains(preferred, StringComparison.Ordinal)) ??
            node.m_generators.FirstOrDefault(c => c!.m_name!.Contains(fallback, StringComparison.Ordinal)) ??
            node.m_generators[0])!;
    }

    private static int TaeId(string name)
        => int.Parse(name[1..4] + name[5..11], CultureInfo.InvariantCulture);

    private static void Require(bool ok, string message)
    {
        if (!ok)
            throw new InvalidDataException(message);
    }
}
