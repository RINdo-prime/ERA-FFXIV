using System.Collections;
using System.Globalization;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;
using HKLib.hk2018;
using SoulsFormats;

internal static class GroundPoseBehbndBinder
{
    public const string PoseModeVarName = "FFXIV_SamuraiGroundPose";

    public readonly record struct GroundPoseMapping(
        int NativeAnimId,
        int SamAnimId,
        int RdmAnimId,
        int SchAnimId,
        int DrkAnimId,
        string VarName);

    public static readonly GroundPoseMapping[] Mappings =
    [
        new(0, 701046, 702070, 703051, 704051, "FFXIV_SamuraiIdleAnimId"),
        new(20100, 701060, 702071, 703052, 704052, "FFXIV_SamuraiRunFrontLightAnimId"),
        new(20110, 701061, 702072, 703053, 704053, "FFXIV_SamuraiRunFrontHeavyAnimId"),
        new(20120, 701062, 702073, 703054, 704054, "FFXIV_SamuraiRunFrontOverAnimId"),
        new(20200, 701050, 702074, 703055, 704055, "FFXIV_SamuraiDashFrontLightAnimId"),
        new(20210, 701051, 702075, 703056, 704056, "FFXIV_SamuraiDashFrontHeavyAnimId"),
        new(20220, 701052, 702076, 703057, 704057, "FFXIV_SamuraiDashFrontOverAnimId"),
    ];

    public static readonly string[] AllCustomVariableNames =
    [
        PoseModeVarName,
        .. Mappings.Select(m => m.VarName),
    ];

    public static int[] AllGroundPoseAnimIds()
        => Mappings.SelectMany(m => new[] { m.SamAnimId, m.RdmAnimId, m.SchAnimId, m.DrkAnimId }).ToArray();

    /// <summary>
    /// Migrated from backups/W09d-step2/{variable-registration,graph-identity-v2,cmsg-binding-v4}
    /// and unified with W09dBehbndExtender (RDM/SCH/DRK). Operates directly on a fresh vanilla
    /// behavior graph (after FFXIV_Action_SM is attached) with zero backup dependencies.
    /// </summary>
    public static void ApplyAllGroundPoses(hkRootLevelContainer root, BND4 a00HiBnd)
    {
        var graph = GetGraph(root);
        var data = graph.m_data ?? throw new InvalidDataException("graph.m_data is null");
        var strings = data.m_stringData ?? throw new InvalidDataException("graph.m_data.m_stringData is null");
        var words = data.m_variableInitialValues?.m_wordVariableValues
            ?? throw new InvalidDataException("m_wordVariableValues is null");

        Require(strings.m_variableNames.Count == 395, $"Expected 395 vanilla variables, got {strings.m_variableNames.Count}");
        Require(data.m_variableInfos.Count == 395 && data.m_variableBounds.Count == 395 && words.Count == 395,
            "Vanilla variable table cardinality mismatch");

        int int16Idx = strings.m_variableNames.IndexOf("IsFastUp");
        int int32Idx = strings.m_variableNames.IndexOf("UpperDefaultState00");
        Require(int16Idx >= 0 && (int)data.m_variableInfos[int16Idx].m_type == 2, "Native INT16 template IsFastUp missing");
        Require(int32Idx >= 0 && (int)data.m_variableInfos[int32Idx].m_type == 3, "Native INT32 template UpperDefaultState00 missing");

        var int16Template = data.m_variableInfos[int16Idx];
        var int32Template = data.m_variableInfos[int32Idx];

        var nativeBinding = Walk(graph.m_rootGenerator)
            .OfType<hkbStateMachine>()
            .Where(n => n.m_name == "HalfBlendNoSync_Upper_SM")
            .SelectMany(n => n.m_variableBindingSet!.m_bindings)
            .Single(b => b.m_memberPath == "startStateId");
        Require((int)nativeBinding.m_bindingType == 0 && nativeBinding.m_bitIndex == -1,
            "Native INT32 variable binding template mismatch");

        // Slot 395: FFXIV_SamuraiGroundPose (INT16, init=0, bounds=[0..16])
        strings.m_variableNames.Add(PoseModeVarName);
        data.m_variableInfos.Add(int16Template);
        words.Add(new hkbVariableValue { m_value = 0 });
        data.m_variableBounds.Add(new hkbVariableBounds
        {
            m_min = new hkbVariableValue { m_value = 0 },
            m_max = new hkbVariableValue { m_value = 16 },
        });

        // Slots 396..402: 7 AnimId INT32 variables (init=nativeId, bounds=[nativeId..999999])
        var slotByNative = new Dictionary<int, int>();
        foreach (var map in Mappings)
        {
            Require(!strings.m_variableNames.Contains(map.VarName), $"Duplicate variable {map.VarName}");
            int slot = words.Count;
            strings.m_variableNames.Add(map.VarName);
            data.m_variableInfos.Add(int32Template);
            words.Add(new hkbVariableValue { m_value = map.NativeAnimId });
            data.m_variableBounds.Add(new hkbVariableBounds
            {
                m_min = new hkbVariableValue { m_value = map.NativeAnimId },
                m_max = new hkbVariableValue { m_value = 999999 },
            });
            slotByNative[map.NativeAnimId] = slot;
        }

        var targets = FindTargets(graph);
        Require(targets.Length == 13, $"Expected 13 target CMSG nodes, got {targets.Length}");

        // Bind animId variable on all 13 target CMSGs
        foreach (var node in targets)
        {
            Require(node.m_variableBindingSet is null
                    && (int)node.m_changeTypeOfSelectedIndexAfterActivate == 2
                    && (int)node.m_offsetType == 11,
                $"Unexpected native CMSG configuration: {node.m_name}");
            int slot = slotByNative[node.m_animId];
            node.m_variableBindingSet = new hkbVariableBindingSet
            {
                m_indexOfBindingToEnable = -1,
                m_bindings =
                [
                    new hkbVariableBindingSet.Binding
                    {
                        m_memberPath = "animId",
                        m_variableIndex = slot,
                        m_bitIndex = nativeBinding.m_bitIndex,
                        m_bindingType = nativeBinding.m_bindingType,
                    },
                ],
            };
        }

        // Append leaves in canonical job order: SAM -> RDM -> SCH -> DRK
        var jobSelectors = new (string Job, Func<GroundPoseMapping, int> GetAnimId)[]
        {
            ("SAM", m => m.SamAnimId),
            ("RDM", m => m.RdmAnimId),
            ("SCH", m => m.SchAnimId),
            ("DRK", m => m.DrkAnimId),
        };

        var a00FilesById = a00HiBnd.Files.ToDictionary(f => f.ID);
        int totalLeaves = 0;
        foreach (var (job, getAnimId) in jobSelectors)
        {
            int jobLeaves = 0;
            foreach (var map in Mappings)
            {
                int altId = getAnimId(map);
                if (!a00FilesById.TryGetValue(1000000000 + altId, out var member))
                    throw new FileNotFoundException($"Missing {job} ground pose HKX {altId} in c0000_a00_hi.anibnd.dcx");

                string asset = member.Name.Split('\\', '/').Last();
                Require(asset == $"a000_{altId:D6}.hkx", $"Unexpected {job} member name: {member.Name}");

                string animPath = $@"..\..\..\..\Model\chr\c0000\hkx\a000\{asset}";
                Require(!strings.m_animationNames.Contains(animPath), $"Animation path already present: {animPath}");
                short animIdx = checked((short)strings.m_animationNames.Count);
                strings.m_animationNames.Add(animPath);

                foreach (var node in targets.Where(n => n.m_animId == map.NativeAnimId))
                {
                    var original = Select(node, map.NativeAnimId, 0);
                    Require(!original.m_name!.Contains("_W09d_", StringComparison.Ordinal)
                            && TaeId(original.m_name!) == map.NativeAnimId,
                        $"Unexpected vanilla selection on {node.m_name}: {original.m_name}");

                    var leaf = CloneClip(original);
                    leaf.m_name = $"a000_{map.NativeAnimId:D6}_W09d_a000_{altId:D6}";
                    leaf.m_animationInternalId = animIdx;
                    if (!string.IsNullOrEmpty(original.m_animationName))
                        leaf.m_animationName = Path.GetFileNameWithoutExtension(asset);
                    node.m_generators.Add(leaf);
                    jobLeaves++;
                }
            }
            Require(jobLeaves == 13, $"Expected 13 {job} ground pose leaves, added {jobLeaves}");
            totalLeaves += jobLeaves;
        }

        Console.WriteLine($"  [+] Bound 8 ground-pose variables (slots 395..402) and {totalLeaves} CMSG leaves (4 jobs x 13 nodes).");
    }

    public static void VerifyAllGroundPoses(hkRootLevelContainer actualRoot, hkRootLevelContainer vanillaRoot)
    {
        var graph = GetGraph(actualRoot);
        var data = graph.m_data!;
        var strings = data.m_stringData!;
        var words = data.m_variableInitialValues!.m_wordVariableValues;

        Require((int)graph.m_variableMode == 0, "m_variableMode must remain 0");
        Require(strings.m_variableNames.Count == 403
                && data.m_variableInfos.Count == 403
                && data.m_variableBounds.Count == 403
                && words.Count == 403,
            $"Ground pose variable count mismatch: {strings.m_variableNames.Count}");

        Require(strings.m_variableNames[395] == PoseModeVarName
                && (int)data.m_variableInfos[395].m_type == 2
                && words[395].m_value == 0
                && data.m_variableBounds[395].m_min.m_value == 0
                && data.m_variableBounds[395].m_max.m_value == 16,
            "FFXIV_SamuraiGroundPose slot 395 verification failed");

        var vanillaTargets = FindTargets(GetGraph(vanillaRoot)).ToDictionary(n => n.m_name!);
        var actualTargets = FindTargets(graph);
        Require(actualTargets.Length == 13, $"Expected 13 target CMSGs, got {actualTargets.Length}");

        int totalChecks = 0;
        foreach (var node in actualTargets)
        {
            var oldNode = vanillaTargets[node.m_name!];
            var map = Mappings.Single(m => m.NativeAnimId == node.m_animId);
            int slot = strings.m_variableNames.IndexOf(map.VarName);
            Require(slot is >= 396 and <= 402, $"Variable {map.VarName} slot invalid ({slot})");

            var binding = node.m_variableBindingSet!.m_bindings.Single();
            Require(binding.m_memberPath == "animId"
                    && binding.m_variableIndex == slot
                    && binding.m_bitIndex == -1
                    && (int)binding.m_bindingType == 0
                    && (int)data.m_variableInfos[slot].m_type == 3
                    && words[slot].m_value == map.NativeAnimId
                    && data.m_variableBounds[slot].m_min.m_value == map.NativeAnimId
                    && data.m_variableBounds[slot].m_max.m_value == 999999,
                $"CMSG variable binding check failed on {node.m_name}");

            Require(node.m_generators.Count == oldNode.m_generators.Count + 4,
                $"Expected +4 leaves on {node.m_name}, got {node.m_generators.Count - oldNode.m_generators.Count}");

            int[] jobIds = [map.SamAnimId, map.RdmAnimId, map.SchAnimId, map.DrkAnimId];
            var leaves = new hkbClipGenerator[4];
            for (int j = 0; j < 4; j++)
            {
                var leaf = (hkbClipGenerator)node.m_generators[oldNode.m_generators.Count + j]!;
                Require(leaf.m_name == $"a000_{map.NativeAnimId:D6}_W09d_a000_{jobIds[j]:D6}"
                        && TaeId(leaf.m_name!) == map.NativeAnimId
                        && strings.m_animationNames[leaf.m_animationInternalId]!.EndsWith($"a000_{jobIds[j]:D6}.hkx", StringComparison.Ordinal),
                    $"Leaf {jobIds[j]} check failed on {node.m_name}");
                leaves[j] = leaf;
            }

            for (int cat = 0; cat < 1000; cat++)
            {
                Require(Select(node, map.NativeAnimId, cat).m_name == Select(oldNode, map.NativeAnimId, cat).m_name,
                    $"Vanilla fallback drifted on {node.m_name} cat={cat}");
                for (int j = 0; j < 4; j++)
                    Require(ReferenceEquals(Select(node, jobIds[j], cat), leaves[j]),
                        $"Job leaf {jobIds[j]} selection failed on {node.m_name} cat={cat}");
                totalChecks += 5;
            }
        }

        Console.WriteLine($"  [PASS] Ground-pose CMSG verification: 403 vars, 13x4 leaves, {totalChecks}/65000 category selections PASS.");
    }

    public static byte[] BuildVariableNameIdBytes(byte[] vanillaRawBytes)
    {
        string nativeText = Encoding.Latin1.GetString(vanillaRawBytes).Replace("\0", string.Empty);
        Require(!nativeText.Contains('\r') && !nativeText.StartsWith("ï»¿", StringComparison.Ordinal),
            "Vanilla variableNameId.txt must be LF-only without BOM");

        var header = Regex.Match(nativeText, @"^(Num\s*=\s*)(\d+)(\n)", RegexOptions.Multiline);
        Require(header.Success, "Could not locate Num header in vanilla variableNameId.txt");
        int baseNum = int.Parse(header.Groups[2].Value, CultureInfo.InvariantCulture);
        Require(baseNum == 641, $"Expected 641 vanilla variable rows, got {baseNum}");

        int newNum = baseNum + AllCustomVariableNames.Length; // 649
        string updated = nativeText[..header.Groups[2].Index]
            + newNum.ToString(CultureInfo.InvariantCulture)
            + nativeText[(header.Groups[2].Index + header.Groups[2].Length)..];
        updated = updated.TrimEnd('\0', ' ', '\t', '\r', '\n') + "\n";

        int row = baseNum + 1;
        foreach (string name in AllCustomVariableNames)
        {
            Require(!nativeText.Contains($"\"{name}\"", StringComparison.Ordinal),
                $"Vanilla variableNameId.txt unexpectedly contains {name}");
            updated += $"{row}  = \"{name}\"\n";
            row++;
        }

        byte[] payload = Encoding.Latin1.GetBytes(updated);
        VerifyVariableNameIdBytes(payload, newNum);
        return payload;
    }

    public static void VerifyVariableNameIdBytes(byte[] payload, int expectedCount = 649)
    {
        Require(!(payload.Length >= 3 && payload[0] == 0xEF && payload[1] == 0xBB && payload[2] == 0xBF),
            "variableNameId.txt contains UTF-8 BOM");
        Require(Array.IndexOf(payload, (byte)0) < 0, "variableNameId.txt contains embedded NUL");
        string text = Encoding.Latin1.GetString(payload);
        Require(text.Contains($"\nNum  = {expectedCount}\n", StringComparison.Ordinal),
            $"variableNameId.txt missing 'Num  = {expectedCount}' header");
        var matches = Regex.Matches(text, "(?m)^(\\d+)\\s*=\\s*\"([^\"\\r\\n]+)\"[ \\t]*$");
        var byName = matches.ToDictionary(
            m => m.Groups[2].Value,
            m => int.Parse(m.Groups[1].Value, CultureInfo.InvariantCulture));
        Require(byName.Count == expectedCount
                && byName.Values.Order().SequenceEqual(Enumerable.Range(1, expectedCount)),
            $"variableNameId.txt row integrity failed (count={byName.Count}, expected={expectedCount})");
        for (int i = 0; i < AllCustomVariableNames.Length; i++)
        {
            int expectedId = 642 + i;
            Require(byName.TryGetValue(AllCustomVariableNames[i], out int got) && got == expectedId,
                $"variableNameId.txt entry mismatch for {AllCustomVariableNames[i]}");
        }
    }

    internal static hkbBehaviorGraph GetGraph(hkRootLevelContainer root)
        => root.m_namedVariants.Select(v => v.m_variant).OfType<hkbBehaviorGraph>().Single();

    internal static CustomManualSelectorGenerator[] FindTargets(hkbBehaviorGraph graph)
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
                foreach (var child in list) pending.Push(child);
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

    internal static hkbClipGenerator Select(CustomManualSelectorGenerator node, int animation, int category)
    {
        string suffix = (animation % 1_000_000).ToString("D6", CultureInfo.InvariantCulture);
        string preferred = $"a{category + animation / 1_000_000:D3}_{suffix}";
        string fallback = $"a000_{suffix}";
        return (hkbClipGenerator)(
            node.m_generators.FirstOrDefault(c => c!.m_name!.Contains(preferred, StringComparison.Ordinal)) ??
            node.m_generators.FirstOrDefault(c => c!.m_name!.Contains(fallback, StringComparison.Ordinal)) ??
            node.m_generators[0])!;
    }

    internal static int TaeId(string name)
        => int.Parse(name[1..4] + name[5..11], CultureInfo.InvariantCulture);

    private static void Require(bool ok, string message)
    {
        if (!ok) throw new InvalidDataException(message);
    }
}
