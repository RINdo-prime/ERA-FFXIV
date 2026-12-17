using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

public record CustomBehSlot(string EventName, int LocalAnimId, string Label, bool IsLoop = false);

public static class BehbndBuilder
{
    public const string CustomSmStateName = "FFXIV_Action";
    public const int CustomSmStateId = 900;
    public const string CustomSmName = "FFXIV_Action_SM";
    // Reuses vanilla Event60503_onActivate (ResetEventState) & Event60503_onUpdate (EventCommonFunction(TRUE))
    // so 100% native roll-cancel & clean Idle return work with ZERO modifications to c0000.hks!
    public const string VanillaEventHksProxyName = "Event60503";

    public static void VerifyExistingSlots(string root, List<CustomBehSlot> slots)
    {
        var bnd = BND4.Read(Path.Combine(root, "chr", "c0000.behbnd.dcx"));
        using var stream = new MemoryStream(bnd.Files.Single(f => f.ID == 7000500).Bytes.ToArray());
        var container = (hkRootLevelContainer)new HavokBinarySerializer().Read(stream);
        var graph = container.m_namedVariants.Select(v => v.m_variant).OfType<hkbBehaviorGraph>().First();
        var data = graph.m_data!;
        var names = data.m_stringData!;
        var sm = FindStateMachine(graph.m_rootGenerator, CustomSmName)
            ?? throw new InvalidDataException($"Missing {CustomSmName}.");
        if (names.m_eventNames.Count != data.m_eventInfos.Count)
            throw new InvalidDataException("Behavior event tables disagree.");

        var raw = File.ReadAllBytes(Path.Combine(root, "action", "eventNameId.txt"));
        if (raw.AsSpan().StartsWith(new byte[] { 0xEF, 0xBB, 0xBF }) || Array.IndexOf(raw, (byte)0) >= 0)
            throw new InvalidDataException("eventNameId.txt contains a BOM or NUL.");
        var eventTable = System.Text.Encoding.Latin1.GetString(raw);
        foreach (var slot in slots)
        {
            var eventId = names.m_eventNames.IndexOf(slot.EventName);
            var transition = sm.m_wildcardTransitions!.m_transitions.Single(t => t.m_eventId == eventId);
            var state = sm.m_states.Single(s => s?.m_stateId == transition.m_toStateId)!;
            var generator = (CustomManualSelectorGenerator)state.m_generator!;
            var clip = (hkbClipGenerator)generator.m_generators[0]!;
            var mode = slot.IsLoop ? hkbClipGenerator.PlaybackMode.MODE_LOOPING : hkbClipGenerator.PlaybackMode.MODE_SINGLE_PLAY;
            if (eventId < 0 || generator.m_animId != slot.LocalAnimId || clip.m_mode != mode ||
                !names.m_animationNames[clip.m_animationInternalId]!.EndsWith($"a000_{slot.LocalAnimId:D6}.hkx") ||
                transition.m_transition is not hkbBlendingTransitionEffect reset ||
                reset.m_selfTransitionMode != hkbBlendingTransitionEffect.SelfTransitionMode.SELF_TRANSITION_MODE_RESET ||
                !eventTable.Contains($"\"{slot.EventName}\"", StringComparison.Ordinal))
                throw new InvalidDataException($"Existing behavior slot mismatch: {slot.EventName}.");
        }
        Console.WriteLine($"  [PASS] {slots.Count} existing behavior bindings and eventNameId.txt verified (0 BOM / 0 NUL).");
    }

    internal static hkbStateMachine? FindStateMachine(object? root, string name)
    {
        var seen = new HashSet<object>(ReferenceEqualityComparer.Instance);
        hkbStateMachine? Visit(object? node)
        {
            if (node == null || !seen.Add(node)) return null;
            if (node is hkbStateMachine match && match.m_name == name) return match;
            IEnumerable<object?> children = node switch
            {
                hkbStateMachine machine => machine.m_states.Select(s => s?.m_generator),
                hkbScriptGenerator script => [script.m_child],
                hkbModifierGenerator modifier => [modifier.m_generator],
                hkbLayerGenerator layer => layer.m_layers.Select(l => l?.m_generator),
                hkbBlenderGenerator blender => blender.m_children.Select(c => c?.m_generator),
                hkbManualSelectorGenerator selector => selector.m_generators,
                CustomManualSelectorGenerator selector => selector.m_generators,
                _ => [],
            };
            return children.Select(Visit).FirstOrDefault(machine => machine != null);
        }
        return Visit(root);
    }

    public static void BuildAndVerify(string repoRoot, List<CustomBehSlot> customSlots, string? appendBase = null, string? appendOutput = null)
    {
        if (customSlots.Count == 0)
            return;

        var source = appendBase ?? Path.Combine(repoRoot, @"backups\W02b-before\vanilla-c0000");
        var output = appendOutput ?? Path.Combine(repoRoot, "mod-assets");
        var vanillaBehPath = Path.Combine(source, "chr", "c0000.behbnd.dcx");
        var outBehPath = Path.Combine(output, "chr", "c0000.behbnd.dcx");

        Console.WriteLine($"=== [BEH 1/2] Building mod-assets/chr/c0000.behbnd.dcx ({customSlots.Count} FFXIV_Action_SM states) ===");
        var bnd = BND4.Read(vanillaBehPath);
        var behFile = bnd.Files.First(f => f.ID == 7000500);
        var ser = new HavokBinarySerializer();

        hkRootLevelContainer behRoot;
        using (var ms = new MemoryStream(behFile.Bytes.ToArray()))
            behRoot = (hkRootLevelContainer)ser.Read(ms);

        var verify = ApplyCustomActionSm(behRoot, customSlots, appendBase != null);
        using (var outMs = new MemoryStream())
        {
            ser.Write(behRoot, outMs);
            behFile.Bytes = outMs.ToArray();
        }
        bnd.Write(outBehPath, bnd.Compression);
        Console.WriteLine($"  Wrote {outBehPath} ({new FileInfo(outBehPath).Length} B)");

        // Automated Read-Back Verification!
        Console.WriteLine("=== [BEH VERIFY 2/2] Read-back integrity check of mod-assets/chr/c0000.behbnd.dcx ===");
        var vBnd = BND4.Read(outBehPath);
        var vBehFile = vBnd.Files.First(f => f.ID == 7000500);
        if (appendBase != null)
        {
            foreach (var entry in bnd.Files.Where(f => f.ID != behFile.ID))
                if (!entry.Bytes.Span.SequenceEqual(vBnd.Files.Single(f => f.ID == entry.ID).Bytes.Span))
                    throw new InvalidDataException($"Existing behavior binder member changed: {entry.Name}.");
        }
        hkRootLevelContainer vRoot;
        using (var vMs = new MemoryStream(vBehFile.Bytes.ToArray()))
            vRoot = (hkRootLevelContainer)ser.Read(vMs);
        verify(vRoot);

        // 3. Generate & verify mod-assets/action/eventNameId.txt and stateNameId.txt (CSHkBehStringRegister!)
        // Without registering custom event names in action/eventNameId.txt, ER's 0xc15b40 (HkbLookupEventId) returns -1.
        PatchNameIdTable(
            Path.Combine(source, "action", "eventNameId.txt"),
            Path.Combine(output, "action", "eventNameId.txt"),
            customSlots.Select(s => s.EventName).ToList(),
            "eventNameId.txt"
        );
        if (appendBase != null)
            File.Copy(Path.Combine(source, "action", "stateNameId.txt"), Path.Combine(output, "action", "stateNameId.txt"), true);
        else
            PatchNameIdTable(
                Path.Combine(source, "action", "stateNameId.txt"),
                Path.Combine(output, "action", "stateNameId.txt"),
                new List<string> { CustomSmStateName },
                "stateNameId.txt"
            );
    }

    internal static Action<hkRootLevelContainer> ApplyCustomActionSm(hkRootLevelContainer behRoot, List<CustomBehSlot> customSlots, bool append = false)
    {
        var graph = behRoot.m_namedVariants.Select(v => v.m_variant).OfType<hkbBehaviorGraph>().First();
        var gData = graph.m_data!;
        var gStr = gData.m_stringData!;
        int baseEventCount = gStr.m_eventNames.Count;
        int baseAnimCount = gStr.m_animationNames.Count;

        // Locate vanilla Event_SM and EventGesture_SM (to mirror FromSoft's exact nested SM + Duration0_Reset template)
        hkbStateMachine? eventSm = null;
        hkbStateMachine? gestureSm = null;
        var visited = new HashSet<object>(ReferenceEqualityComparer.Instance);
        void Find(object? obj)
        {
            if (obj == null || !visited.Add(obj)) return;
            if (obj is hkbStateMachine sm)
            {
                if (sm.m_name == "Event_SM") eventSm = sm;
                if (sm.m_name == "EventGesture_SM") gestureSm = sm;
                foreach (var s in sm.m_states) Find(s?.m_generator);
                return;
            }
            if (obj is hkbScriptGenerator sg) { Find(sg.m_child); return; }
            if (obj is hkbModifierGenerator mg) { Find(mg.m_generator); return; }
            if (obj is hkbLayerGenerator lg) { foreach (var l in lg.m_layers) Find(l?.m_generator); return; }
            if (obj is hkbBlenderGenerator bg) { foreach (var c in bg.m_children) Find(c?.m_generator); return; }
            if (obj is hkbManualSelectorGenerator msg) { foreach (var g in msg.m_generators) Find(g); return; }
            if (obj is CustomManualSelectorGenerator cmsg) { foreach (var g in cmsg.m_generators) Find(g); return; }
        }
        Find(graph.m_rootGenerator);

        if (eventSm == null || gestureSm == null)
            throw new InvalidOperationException("Failed to locate vanilla Event_SM / EventGesture_SM in c0000.hkx!");

        // Clone FromSoft's own Duration0_Reset transition effect (SELF_TRANSITION_MODE_RESET)
        var templateFx = (hkbBlendingTransitionEffect)gestureSm.m_wildcardTransitions!.m_transitions[0].m_transition!;
        var resetFx = new hkbBlendingTransitionEffect
        {
            m_name = "FFXIV_Duration0_Reset",
            m_userData = templateFx.m_userData,
            m_selfTransitionMode = hkbBlendingTransitionEffect.SelfTransitionMode.SELF_TRANSITION_MODE_RESET,
            m_eventMode = templateFx.m_eventMode,
            m_duration = 0.0f,
            m_toGeneratorStartTimeFraction = 0.0f,
            m_flags = templateFx.m_flags,
            m_endMode = templateFx.m_endMode,
            m_blendCurve = templateFx.m_blendCurve,
            m_alignmentBone = templateFx.m_alignmentBone,
        };

        // Construct isolated FFXIV_Action_SM mirroring EventGesture_SM settings
        var existingSm = eventSm.m_states.SingleOrDefault(s => s?.m_stateId == CustomSmStateId)?.m_generator as hkbStateMachine;
        if (append && existingSm?.m_name != CustomSmName)
            throw new InvalidDataException($"Baseline is missing {CustomSmName}.");
        var ffxivSm = existingSm ?? new hkbStateMachine
        {
            m_name = CustomSmName,
            m_userData = gestureSm.m_userData,
            m_eventToSendWhenStateOrTransitionChanges = new hkbEvent
            {
                m_id = gestureSm.m_eventToSendWhenStateOrTransitionChanges.m_id,
                m_payload = null,
            },
            m_startStateIdSelector = null,
            m_startStateId = 0,
            m_returnToPreviousStateEventId = gestureSm.m_returnToPreviousStateEventId,
            m_randomTransitionEventId = gestureSm.m_randomTransitionEventId,
            m_transitionToNextHigherStateEventId = gestureSm.m_transitionToNextHigherStateEventId,
            m_transitionToNextLowerStateEventId = gestureSm.m_transitionToNextLowerStateEventId,
            m_syncVariableIndex = gestureSm.m_syncVariableIndex,
            m_wrapAroundStateId = gestureSm.m_wrapAroundStateId,
            m_maxSimultaneousTransitions = gestureSm.m_maxSimultaneousTransitions,
            m_startStateMode = gestureSm.m_startStateMode,
            m_selfTransitionMode = gestureSm.m_selfTransitionMode,
            m_states = new List<hkbStateMachine.StateInfo?>(),
            m_wildcardTransitions = new hkbStateMachine.TransitionInfoArray
            {
                m_transitions = new List<hkbStateMachine.TransitionInfo>(),
            },
        };

        var wcFlags =
            hkbStateMachine.TransitionInfo.TransitionFlags.FLAG_ALLOW_SELF_TRANSITION_BY_TRANSITION_FROM_ANY_STATE |
            hkbStateMachine.TransitionInfo.TransitionFlags.FLAG_IS_GLOBAL_WILDCARD |
            hkbStateMachine.TransitionInfo.TransitionFlags.FLAG_IS_LOCAL_WILDCARD;

        int baseStateCount = ffxivSm.m_states.Count;
        var baseNames = gStr.m_eventNames.ToArray();
        var baseAnimNames = gStr.m_animationNames.ToArray();
        var previousBindings = ffxivSm.m_wildcardTransitions!.m_transitions.Select(t =>
        {
            var state = ffxivSm.m_states.Single(s => s!.m_stateId == t.m_toStateId)!;
            var generator = (CustomManualSelectorGenerator)state.m_generator!;
            var clip = (hkbClipGenerator)generator.m_generators[0]!;
            return (t.m_eventId, t.m_toStateId, generator.m_animId, clip.m_animationInternalId, clip.m_mode,
                ((hkbBlendingTransitionEffect)t.m_transition!).m_selfTransitionMode);
        }).ToArray();
        int nextStateId = baseStateCount == 0 ? 0 : ffxivSm.m_states.Max(s => s!.m_stateId) + 1;
        var expectedEvents = new Dictionary<string, (int EventId, int AnimId, short AnimInternalId, bool IsLoop)>();

        foreach (var slot in customSlots)
        {
            if (slot.LocalAnimId < 700000 || slot.LocalAnimId >= 900000)
                throw new ArgumentException($"Custom FFXIV slot {slot.EventName} animId {slot.LocalAnimId} outside clean 700000..899999 namespace!");
            if (gStr.m_eventNames.Contains(slot.EventName))
                throw new InvalidOperationException($"Event '{slot.EventName}' already exists in c0000.hkx!");

            int evId = gStr.m_eventNames.Count;
            gStr.m_eventNames.Add(slot.EventName);
            gData.m_eventInfos.Add(new hkbEventInfo { m_flags = 0 });

            string animKey = $"a000_{slot.LocalAnimId:D6}";
            string animRelPath = $@"..\..\..\..\Model\chr\c0000\hkx\a000\{animKey}.hkx";
            int animIdx = gStr.m_animationNames.IndexOf(animRelPath);
            if (animIdx < 0)
            {
                animIdx = gStr.m_animationNames.Count;
                if (animIdx > short.MaxValue)
                    throw new InvalidOperationException($"gStr.m_animationNames exceeded Int16.MaxValue ({animIdx})!");
                gStr.m_animationNames.Add(animRelPath);
            }
            short animInternalId = (short)animIdx;

            var clip = new hkbClipGenerator
            {
                m_name = $"{animKey}.hkx",
                m_animationName = animKey,
                m_animationInternalId = animInternalId,
                m_userData = 0,
                m_triggers = null,
                m_userPartitionMask = 0,
                m_cropStartAmountLocalTime = 0.0f,
                m_cropEndAmountLocalTime = 0.0f,
                m_startTime = 0.0f,
                m_playbackSpeed = 1.0f,
                m_enforcedDuration = 0.0f,
                m_userControlledTimeFraction = 0.0f,
                m_mode = slot.IsLoop
                    ? hkbClipGenerator.PlaybackMode.MODE_LOOPING
                    : hkbClipGenerator.PlaybackMode.MODE_SINGLE_PLAY,
                m_flags = 0,
            };

            var cmsg = new CustomManualSelectorGenerator
            {
                m_name = $"FFXIV_{slot.LocalAnimId:D6}_CMSG",
                m_userData = 0,
                m_generators = new List<hkbGenerator?> { clip },
                m_offsetType = CustomManualSelectorGenerator.OffsetType.IdleCategory,
                m_animId = slot.LocalAnimId,
                m_animeEndEventType = CustomManualSelectorGenerator.AnimeEndEventType.FireIdleEvent,
                m_enableScript = true,
                m_enableTae = true,
                m_changeTypeOfSelectedIndexAfterActivate = CustomManualSelectorGenerator.ChangeTypeOfSelectedIndexAfterActivate.NONE,
                m_generatorChangedTransitionEffect = null,
                m_checkAnimEndSlotNo = -1,
                m_replanningAI = CustomManualSelectorGenerator.ReplanningAI.Enable,
                m_rideSync = CustomManualSelectorGenerator.RideSync.RideSync_Disable,
            };

            int stateId = nextStateId++;
            ffxivSm.m_states.Add(new hkbStateMachine.StateInfo
            {
                m_name = VanillaEventHksProxyName,
                m_stateId = stateId,
                m_generator = cmsg,
                m_transitions = null,
                m_enterNotifyEvents = null,
                m_exitNotifyEvents = null,
                m_probability = 1.0f,
                m_enable = true,
            });

            ffxivSm.m_wildcardTransitions.m_transitions.Add(new hkbStateMachine.TransitionInfo
            {
                m_triggerInterval = new hkbStateMachine.TimeInterval { m_enterEventId = -1, m_exitEventId = -1, m_enterTime = 0, m_exitTime = 0 },
                m_initiateInterval = new hkbStateMachine.TimeInterval { m_enterEventId = -1, m_exitEventId = -1, m_enterTime = 0, m_exitTime = 0 },
                m_transition = resetFx,
                m_condition = null,
                m_eventId = evId,
                m_toStateId = stateId,
                m_fromNestedStateId = 0,
                m_toNestedStateId = 0,
                m_priority = 0,
                m_flags = wcFlags,
            });

            expectedEvents[slot.EventName] = (evId, slot.LocalAnimId, animInternalId, slot.IsLoop);
            string modeTag = slot.IsLoop ? "MODE_LOOPING" : "MODE_SINGLE_PLAY";
            Console.WriteLine($"  [+] Added {CustomSmName}[state={stateId}, hks='{VanillaEventHksProxyName}']: ev='{slot.EventName}'(id={evId}) -> {animKey} (internalId={animInternalId}, mode={modeTag}, fx=SELF_TRANSITION_MODE_RESET) <- {slot.Label}");
        }

        // Attach FFXIV_Action_SM as a single clean child state inside Event_SM (exact mirror of EventGesture_SM)
        if (existingSm == null)
        {
            eventSm.m_states.RemoveAll(s => s?.m_stateId == CustomSmStateId || s?.m_name == CustomSmStateName);
            eventSm.m_states.Add(new hkbStateMachine.StateInfo
            {
                m_name = CustomSmStateName,
                m_stateId = CustomSmStateId,
                m_generator = ffxivSm,
                m_transitions = null,
                m_enterNotifyEvents = null,
                m_exitNotifyEvents = null,
                m_probability = 1.0f,
                m_enable = true,
            });
        }

        return vRoot => Verify(vRoot);

        void Verify(hkRootLevelContainer vRoot)
        {
            var vGraph = vRoot.m_namedVariants.Select(v => v.m_variant).OfType<hkbBehaviorGraph>().First();
            var vData = vGraph.m_data!;
            var vStr = vData.m_stringData!;
            if (vStr.m_eventNames.Count != vData.m_eventInfos.Count || vStr.m_eventNames.Count != baseEventCount + customSlots.Count)
                throw new Exception($"BEH VERIFY FAILED: event count mismatch ({vStr.m_eventNames.Count}/{vData.m_eventInfos.Count})!");

            hkbStateMachine? vFfxivSm = null;
            var vVisited = new HashSet<object>(ReferenceEqualityComparer.Instance);
            void FindVerify(object? obj)
            {
                if (obj == null || !vVisited.Add(obj)) return;
                if (obj is hkbStateMachine sm)
                {
                    if (sm.m_name == CustomSmName) vFfxivSm = sm;
                    foreach (var s in sm.m_states) FindVerify(s?.m_generator);
                    return;
                }
                if (obj is hkbScriptGenerator sg) { FindVerify(sg.m_child); return; }
                if (obj is hkbModifierGenerator mg) { FindVerify(mg.m_generator); return; }
                if (obj is hkbLayerGenerator lg) { foreach (var l in lg.m_layers) FindVerify(l?.m_generator); return; }
                if (obj is hkbBlenderGenerator bg) { foreach (var c in bg.m_children) FindVerify(c?.m_generator); return; }
                if (obj is hkbManualSelectorGenerator msg) { foreach (var g in msg.m_generators) FindVerify(g); return; }
                if (obj is CustomManualSelectorGenerator cmsg) { foreach (var g in cmsg.m_generators) FindVerify(g); return; }
            }
            FindVerify(vGraph.m_rootGenerator);
            if (vFfxivSm == null || vFfxivSm.m_states.Count != baseStateCount + customSlots.Count || vFfxivSm.m_wildcardTransitions!.m_transitions.Count != previousBindings.Length + customSlots.Count)
                throw new Exception($"BEH VERIFY FAILED: {CustomSmName} missing or state/wildcard count mismatch!");
            if (!vStr.m_eventNames.Take(baseEventCount).SequenceEqual(baseNames) ||
                !vStr.m_animationNames.Take(baseAnimCount).SequenceEqual(baseAnimNames))
                throw new InvalidDataException("Existing behavior names or IDs changed.");
            foreach (var (eventId, stateId, animId, internalId, mode, reset) in previousBindings)
            {
                var transition = vFfxivSm.m_wildcardTransitions.m_transitions.Single(t => t.m_eventId == eventId);
                var state = vFfxivSm.m_states.Single(s => s!.m_stateId == stateId)!;
                var generator = (CustomManualSelectorGenerator)state.m_generator!;
                var clip = (hkbClipGenerator)generator.m_generators[0]!;
                if (transition.m_toStateId != stateId || generator.m_animId != animId ||
                    clip.m_animationInternalId != internalId || clip.m_mode != mode ||
                    ((hkbBlendingTransitionEffect)transition.m_transition!).m_selfTransitionMode != reset)
                    throw new InvalidDataException($"Existing behavior binding changed: {animId}.");
            }
            Console.WriteLine($"  [PASS] {previousBindings.Length} existing custom behavior bindings preserved.");

            foreach (var (evName, exp) in expectedEvents)
            {
                int gotEv = vStr.m_eventNames.IndexOf(evName);
                if (gotEv != exp.EventId)
                    throw new Exception($"BEH VERIFY FAILED: event '{evName}' id mismatch ({gotEv} vs {exp.EventId})!");
                var tr = vFfxivSm.m_wildcardTransitions.m_transitions.FirstOrDefault(t => t.m_eventId == gotEv)
                    ?? throw new Exception($"BEH VERIFY FAILED: missing wildcard for '{evName}'!");
                if (tr.m_transition is not hkbBlendingTransitionEffect b || b.m_selfTransitionMode != hkbBlendingTransitionEffect.SelfTransitionMode.SELF_TRANSITION_MODE_RESET)
                    throw new Exception($"BEH VERIFY FAILED: wildcard '{evName}' missing SELF_TRANSITION_MODE_RESET!");
                var st = vFfxivSm.m_states.First(s => s!.m_stateId == tr.m_toStateId)!;
                var cm = (CustomManualSelectorGenerator)st.m_generator!;
                var cl = (hkbClipGenerator)cm.m_generators[0]!;
                if (cm.m_animId != exp.AnimId || cl.m_animationInternalId != exp.AnimInternalId || !vStr.m_animationNames[cl.m_animationInternalId]!.Contains($"a000_{exp.AnimId:D6}.hkx"))
                    throw new Exception($"BEH VERIFY FAILED: clip binding mismatch for '{evName}'!");
                var expectedMode = exp.IsLoop
                    ? hkbClipGenerator.PlaybackMode.MODE_LOOPING
                    : hkbClipGenerator.PlaybackMode.MODE_SINGLE_PLAY;
                if (cl.m_mode != expectedMode)
                    throw new Exception($"BEH VERIFY FAILED: clip mode mismatch for '{evName}' (got {cl.m_mode}, expected {expectedMode})!");
            }
            int loopCount = expectedEvents.Values.Count(v => v.IsLoop);
            Console.WriteLine($"  [PASS] c0000.behbnd.dcx read-back verified: {CustomSmName} ({customSlots.Count} states, {loopCount} MODE_LOOPING, SELF_TRANSITION_MODE_RESET, zero c0000.hks edits).");

        }
    }

    private static void PatchNameIdTable(string vanillaPath, string outPath, List<string> extraNames, string tag)
    {
        if (!File.Exists(vanillaPath))
            throw new FileNotFoundException($"Vanilla {tag} missing: {vanillaPath}");

        // Preserve raw Shift-JIS/ASCII bytes & line endings (NO UTF-8 BOM, per line-1 FromSoft DLProperties warning!)
        // Strip trailing AES 16-byte block NUL padding inherited from Data0.bdt extraction so DLProperties parses appended entries!
        PatchNameIdBytesAndWrite(File.ReadAllBytes(vanillaPath), outPath, extraNames, tag);
    }

    internal static void PatchNameIdBytesAndWrite(byte[] raw, string outPath, List<string> extraNames, string tag)
    {
        string text = System.Text.Encoding.Latin1.GetString(raw).Replace("\0", string.Empty);
        var m = System.Text.RegularExpressions.Regex.Match(text, @"^(Num\s*=\s*)(\d+)(\r?\n)", System.Text.RegularExpressions.RegexOptions.Multiline);
        if (!m.Success)
            throw new InvalidOperationException($"Could not locate 'Num = <N>' header in {tag}");

        int baseNum = int.Parse(m.Groups[2].Value, System.Globalization.CultureInfo.InvariantCulture);
        string eol = m.Groups[3].Value;

        var toAppend = extraNames.Where(n => !text.Contains($"\"{n}\"", StringComparison.Ordinal)).ToList();
        int newNum = baseNum + toAppend.Count;

        // Replace only the Num count in header
        string updated = text[..m.Groups[2].Index] + newNum.ToString(System.Globalization.CultureInfo.InvariantCulture) + text[(m.Groups[2].Index + m.Groups[2].Length)..];
        // Trim trailing whitespace/blank lines/NULs cleanly, then append sequentially numbered entries
        updated = updated.TrimEnd('\0', ' ', '\t', '\r', '\n') + eol;
        int nextId = baseNum + 1;
        foreach (var name in toAppend)
        {
            updated += $"{nextId,-4} = \"{name}\"{eol}";
            nextId++;
        }

        Directory.CreateDirectory(Path.GetDirectoryName(outPath)!);
        File.WriteAllBytes(outPath, System.Text.Encoding.Latin1.GetBytes(updated));

        // Read-back verification
        byte[] rb = File.ReadAllBytes(outPath);
        if (rb.Length >= 3 && rb[0] == 0xEF && rb[1] == 0xBB && rb[2] == 0xBF)
            throw new Exception($"VERIFY FAILED: {tag} unexpectedly has UTF-8 BOM!");
        if (Array.IndexOf(rb, (byte)0) >= 0)
            throw new Exception($"VERIFY FAILED: {tag} contains embedded NUL byte (0x00)!");
        string rbText = System.Text.Encoding.Latin1.GetString(rb);
        if (!rbText.Contains($"Num  = {newNum}") && !rbText.Contains($"Num = {newNum}"))
            throw new Exception($"VERIFY FAILED: {tag} Num header mismatch (expected {newNum})!");
        foreach (var name in extraNames)
        {
            if (!rbText.Contains($"\"{name}\"", StringComparison.Ordinal))
                throw new Exception($"VERIFY FAILED: {tag} missing registered name '{name}'!");
        }
        Console.WriteLine($"  [PASS] mod-assets/action/{tag} written & verified (Num {baseNum}->{newNum}, +{toAppend.Count} entries, no BOM, 0 NUL).");
    }
}
