using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

public static class BehbndInspector
{
    public static void DumpApiAndInspect(string repoRoot)
    {
        var behPath = Path.Combine(repoRoot, @"backups\W02b-before\vanilla-c0000\chr\c0000.behbnd.dcx");
        var bnd = BND4.Read(behPath);
        var ser = new HavokBinarySerializer();
        using var behMs = new MemoryStream(bnd.Files.First(f => f.ID == 7000500).Bytes.ToArray());
        var behRoot = (hkRootLevelContainer)ser.Read(behMs);
        var graph = behRoot.m_namedVariants.Select(v => v.m_variant).OfType<hkbBehaviorGraph>().First();
        var gStr = graph.m_data!.m_stringData!;

        Console.WriteLine($"gStr.m_animationNames[5164] = '{gStr.m_animationNames[5164]}'");
        int idx65012 = gStr.m_animationNames.IndexOf(@"..\..\..\..\Model\chr\c0000\hkx\a000\a000_065012.hkx");
        Console.WriteLine($"IndexOf(a000_065012) = {idx65012}");

        // Check ALL state machines' transitions for W_Event60503, W_Event65012, and EventGesture_SM's first wildcard event!
        hkbStateMachine? gestureSm = null;
        hkbStateMachine? eventSm = null;
        var allSms = new List<hkbStateMachine>();
        var visited = new HashSet<object>(ReferenceEqualityComparer.Instance);
        void Find(object? obj)
        {
            if (obj == null || !visited.Add(obj)) return;
            if (obj is hkbStateMachine sm)
            {
                allSms.Add(sm);
                if (sm.m_name == "EventGesture_SM") gestureSm = sm;
                if (sm.m_name == "Event_SM") eventSm = sm;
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

        var tr0 = gestureSm!.m_wildcardTransitions!.m_transitions[0];
        var gestureEvName = gStr.m_eventNames[tr0.m_eventId]!;
        var ev60503 = gStr.m_eventNames.IndexOf("W_Event60503");
        var ev65012 = gStr.m_eventNames.IndexOf("W_Event65012");
        Console.WriteLine($"Probe events: gesture0='{gestureEvName}'(id={tr0.m_eventId}), W_Event60503={ev60503}, W_Event65012={ev65012}");
        var watchIds = new HashSet<int> { tr0.m_eventId, ev60503, ev65012 };

        foreach (var sm in allSms)
        {
            if (sm.m_wildcardTransitions != null)
            {
                foreach (var t in sm.m_wildcardTransitions.m_transitions)
                {
                    if (watchIds.Contains(t.m_eventId))
                    {
                        var st = sm.m_states.FirstOrDefault(s => s?.m_stateId == t.m_toStateId);
                        Console.WriteLine($"  [WILDCARD] SM='{sm.m_name}' ev='{gStr.m_eventNames[t.m_eventId]}'({t.m_eventId}) -> state={t.m_toStateId}('{st?.m_name}') nested={t.m_toNestedStateId} flags={t.m_flags} fx='{t.m_transition?.m_name}' cond={t.m_condition?.GetType().Name}");
                    }
                }
            }
            foreach (var s in sm.m_states)
            {
                if (s?.m_transitions == null) continue;
                foreach (var t in s.m_transitions.m_transitions)
                {
                    if (watchIds.Contains(t.m_eventId))
                    {
                        var st = sm.m_states.FirstOrDefault(x => x?.m_stateId == t.m_toStateId);
                        Console.WriteLine($"  [STATE-TR] SM='{sm.m_name}' from={s.m_stateId}('{s.m_name}') ev='{gStr.m_eventNames[t.m_eventId]}'({t.m_eventId}) -> state={t.m_toStateId}('{st?.m_name}') nested={t.m_toNestedStateId} flags={t.m_flags} fx='{t.m_transition?.m_name}'");
                    }
                }
            }
        }
        // Also check Event_SM transitions pointing to state 63 (EventGesture) regardless of event!
        var gestState = eventSm!.m_states.FirstOrDefault(s => s?.m_generator == gestureSm);
        Console.WriteLine($"Event_SM gesture state: id={gestState?.m_stateId} name='{gestState?.m_name}'");
        if (eventSm.m_wildcardTransitions != null && gestState != null)
        {
            var toGest = eventSm.m_wildcardTransitions.m_transitions.Where(t => t.m_toStateId == gestState.m_stateId).ToList();
            Console.WriteLine($"Event_SM wildcards targeting EventGesture: count={toGest.Count}");
            foreach (var t in toGest.Take(5))
                Console.WriteLine($"  -> ev='{gStr.m_eventNames[t.m_eventId]}'({t.m_eventId}) nested={t.m_toNestedStateId} flags={t.m_flags} fx='{t.m_transition?.m_name}'");
        }
        foreach (var sm in allSms)
        {
            var eventState = sm.m_states.FirstOrDefault(s => s?.m_name == "Event");
            if (eventState != null && sm.m_wildcardTransitions != null)
            {
                var toEv = sm.m_wildcardTransitions.m_transitions.Where(t => t.m_toStateId == eventState.m_stateId).ToList();
                Console.WriteLine($"SM='{sm.m_name}' wildcards targeting 'Event'(id={eventState.m_stateId}): count={toEv.Count}");
                foreach (var t in toEv.Take(5))
                    Console.WriteLine($"  -> ev='{gStr.m_eventNames[t.m_eventId]}'({t.m_eventId}) nested={t.m_toNestedStateId} flags={t.m_flags} fx='{t.m_transition?.m_name}'");
            }
        }
    }
}
