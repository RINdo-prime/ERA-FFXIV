using System.Text;
using System.Text.RegularExpressions;
using SoulsFormats;

public static class W07aAuditor
{
    private static readonly HashSet<int> W02d1UsedA000 = new()
    {
        60503, 60504, 60520, 60521, 60522, 60523, 60524, 60525,
        60550, 65012, 65013, 67030, 67040, 67050, 67060, 68043,
    };

    private static readonly HashSet<int> W02d1ReservedA000 = new()
    {
        63080, 67000, 67001, 67090, 99999,
    };

    public static void Run(string repoRoot, string? hksPath = null)
    {
        var vanillaChr = Path.Combine(repoRoot, @"backups\W02b-before\vanilla-c0000\chr");
        var behPath = Path.Combine(vanillaChr, "c0000.behbnd.dcx");
        var a00HiPath = Path.Combine(vanillaChr, "c0000_a00_hi.anibnd.dcx");
        var a00LoPath = Path.Combine(vanillaChr, "c0000_a00_lo.anibnd.dcx");
        var c0000Path = Path.Combine(vanillaChr, "c0000.anibnd.dcx");

        AuditBehaviorAndSlots(behPath, a00HiPath, a00LoPath, c0000Path, hksPath);
        AuditSheatheTae(c0000Path);
    }

    private static void AuditBehaviorAndSlots(string behPath, string a00HiPath, string a00LoPath, string c0000Path, string? hksPath)
    {
        Console.WriteLine("=====================================================================");
        Console.WriteLine("PART 1: Vanilla c0000.behbnd.dcx & a000 Clean Slot Audit");
        Console.WriteLine("=====================================================================");

        var beh = BND4.Read(behPath);
        Console.WriteLine($"c0000.behbnd.dcx files ({beh.Files.Count}):");
        foreach (var f in beh.Files)
            Console.WriteLine($"  id={f.ID} name={f.Name} size={f.Bytes.Length}");

        string hks = "";
        if (!string.IsNullOrEmpty(hksPath) && File.Exists(hksPath))
        {
            hks = File.ReadAllText(hksPath, Encoding.UTF8);
            Console.WriteLine($"Loaded external HKS: {hksPath} ({hks.Length} chars)");
        }
        else
        {
            var hksFile = beh.Files.FirstOrDefault(f => f.Name.EndsWith(".hks", StringComparison.OrdinalIgnoreCase));
            if (hksFile != null) hks = Encoding.UTF8.GetString(hksFile.Bytes.Span);
        }
        var hkxFile = beh.Files.OrderByDescending(f => f.Bytes.Length).First(f => f.Name.EndsWith("c0000.hkx", StringComparison.OrdinalIgnoreCase));
        string hkxAscii = Encoding.Latin1.GetString(hkxFile.Bytes.Span);

        // Extract all existing a000 HKX IDs from vanilla hi/lo
        var a00Hi = BND4.Read(a00HiPath);
        var a00Lo = BND4.Read(a00LoPath);
        var vanillaHkxIds = new HashSet<int>();
        var rxHkx = new Regex(@"a000_(\d{6})\.hkx$", RegexOptions.IgnoreCase);
        foreach (var f in a00Hi.Files.Concat(a00Lo.Files))
        {
            var m = rxHkx.Match(f.Name);
            if (m.Success) vanillaHkxIds.Add(int.Parse(m.Groups[1].Value));
        }

        // Extract existing a00.tae animation IDs
        var c0000 = BND4.Read(c0000Path);
        var a00Tae = TAE.Read(c0000.Files.First(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase)).Bytes);
        var vanillaTaeIds = new HashSet<int>(a00Tae.Animations.Select(a => (int)a.ID));

        // Parse c0000.hkx strings for W_EventXXXXX, EventXXXXX, and any _to_ references
        var hkxWEventIds = new HashSet<int>();
        foreach (Match m in Regex.Matches(hkxAscii, @"W_Event(\d{4,6})\0"))
            hkxWEventIds.Add(int.Parse(m.Groups[1].Value));

        var hkxEventStates = new HashSet<int>();
        foreach (Match m in Regex.Matches(hkxAscii, @"\0Event(\d{4,6})\0"))
            hkxEventStates.Add(int.Parse(m.Groups[1].Value));

        var hkxTransitions = new Dictionary<int, List<string>>();
        foreach (Match m in Regex.Matches(hkxAscii, @"([A-Za-z0-9_]*Event(\d{4,6})[A-Za-z0-9_]*_to_[A-Za-z0-9_]+|[A-Za-z0-9_]+_to_[A-Za-z0-9_]*Event(\d{4,6})[A-Za-z0-9_]*)"))
        {
            string tok = m.Groups[1].Value;
            if (m.Groups[2].Success)
            {
                int id = int.Parse(m.Groups[2].Value);
                hkxTransitions.TryAdd(id, new List<string>());
                if (!hkxTransitions[id].Contains(tok)) hkxTransitions[id].Add(tok);
            }
            if (m.Groups[3].Success)
            {
                int id = int.Parse(m.Groups[3].Value);
                hkxTransitions.TryAdd(id, new List<string>());
                if (!hkxTransitions[id].Contains(tok)) hkxTransitions[id].Add(tok);
            }
        }

        // Parse HKS functions: function EventXXXXX_onUpdate() ... end
        var fnRx = new Regex(@"function\s+(Event(\d{4,6})_(\w+))\s*\([^)]*\)(.*?)^end\b", RegexOptions.Multiline | RegexOptions.Singleline);
        var hksFuncs = new Dictionary<int, Dictionary<string, string>>();
        foreach (Match m in fnRx.Matches(hks))
        {
            int id = int.Parse(m.Groups[2].Value);
            string kind = m.Groups[3].Value;
            string body = m.Groups[4].Value.Trim();
            hksFuncs.TryAdd(id, new Dictionary<string, string>());
            hksFuncs[id][kind] = body;
        }

        Console.WriteLine($"Vanilla a000 HKX count: {vanillaHkxIds.Count}, a00.tae anims: {vanillaTaeIds.Count}");
        Console.WriteLine($"c0000.hkx W_Event count: {hkxWEventIds.Count}, Event states: {hkxEventStates.Count}, HKS Event funcs: {hksFuncs.Count}");

        // Find all IDs in hkxWEventIds that have EventCommonFunction(TRUE) and inspect every detail
        var allEventIds = hkxWEventIds.Union(hksFuncs.Keys).OrderBy(x => x).ToList();
        var cleanCandidates = new List<int>();
        Console.WriteLine("\n--- Candidates with W_Event + EventCommonFunction(TRUE) + NO vanilla HKX + NO _to_ transition ---");
        foreach (int id in allEventIds)
        {
            bool hasWEvent = hkxWEventIds.Contains(id);
            bool hasState = hkxEventStates.Contains(id);
            bool hasVanillaHkx = vanillaHkxIds.Contains(id);
            bool hasVanillaTae = vanillaTaeIds.Contains(id);
            hksFuncs.TryGetValue(id, out var fns);
            string onUpdate = fns != null && fns.TryGetValue("onUpdate", out var u) ? u : "";
            string onActivate = fns != null && fns.TryGetValue("onActivate", out var a) ? a : "";
            string onDeactivate = fns != null && fns.TryGetValue("onDeactivate", out var d) ? d : "";
            bool hasEcfTrue = onUpdate.Contains("EventCommonFunction(TRUE)") || onUpdate.Contains("EventCommonFunction(true)");
            bool hasDodging = (onUpdate + onActivate + onDeactivate).Contains("dodging", StringComparison.OrdinalIgnoreCase);
            hkxTransitions.TryGetValue(id, out var trans);
            bool hasChain = trans != null && trans.Count > 0;

            if (hasWEvent && hasEcfTrue)
            {
                string tag = W02d1UsedA000.Contains(id) ? "[USED-W02d1]"
                           : W02d1ReservedA000.Contains(id) ? "[RESERVED-W02d1]"
                           : (!hasVanillaHkx && !hasChain && !hasDodging) ? "[CLEAN-NEW]"
                           : "[SKIP]";
                if (tag == "[CLEAN-NEW]" || tag == "[RESERVED-W02d1]" || tag == "[USED-W02d1]")
                {
                    if (tag == "[CLEAN-NEW]") cleanCandidates.Add(id);
                    Console.WriteLine($"  {id:D5} {tag,-16} state={hasState} vHkx={hasVanillaHkx} vTae={hasVanillaTae} chain={hasChain} dodge={hasDodging} | upd='{OneLine(onUpdate)}' | act='{OneLine(onActivate)}' | deact='{OneLine(onDeactivate)}'");
                }
            }
        }

        Console.WriteLine($"\nTOTAL [RESERVED-W02d1] = {W02d1ReservedA000.Count}, [CLEAN-NEW] = {cleanCandidates.Count}");

        // Also show W_Event IDs with NO HKS onUpdate or other EventCommonFunction calls (for completeness)
        Console.WriteLine("\n--- Additional W_Event IDs with EventCommonFunction(TRUE) that DO have vanilla HKX or chains (for reference) ---");
        int skippedCount = 0;
        foreach (int id in allEventIds)
        {
            if (!hkxWEventIds.Contains(id)) continue;
            hksFuncs.TryGetValue(id, out var fns);
            string onUpdate = fns != null && fns.TryGetValue("onUpdate", out var u) ? u : "";
            bool hasEcfTrue = onUpdate.Contains("EventCommonFunction(TRUE)") || onUpdate.Contains("EventCommonFunction(true)");
            if (!hasEcfTrue) continue;
            if (W02d1UsedA000.Contains(id) || W02d1ReservedA000.Contains(id) || cleanCandidates.Contains(id)) continue;
            bool hasVanillaHkx = vanillaHkxIds.Contains(id);
            bool hasVanillaTae = vanillaTaeIds.Contains(id);
            hkxTransitions.TryGetValue(id, out var trans);
            string transStr = trans != null ? string.Join(",", trans.Take(3)) : "";
            skippedCount++;
            Console.WriteLine($"  {id:D5} [SKIP] vHkx={hasVanillaHkx} vTae={hasVanillaTae} trans=[{transStr}] upd='{OneLine(onUpdate)}'");
        }
        Console.WriteLine($"Total skipped EventCommonFunction(TRUE) slots: {skippedCount}");

        // Also check clean a000 W_Event IDs with NO HKS functions at all or different EventCommonFunction(FALSE)
        Console.WriteLine("\n--- W_Event IDs with NO vanilla HKX and other HKS patterns (e.g. EventCommonFunction(FALSE) or no HKS) ---");
        foreach (int id in allEventIds)
        {
            if (!hkxWEventIds.Contains(id)) continue;
            if (vanillaHkxIds.Contains(id)) continue;
            if (W02d1UsedA000.Contains(id) || W02d1ReservedA000.Contains(id) || cleanCandidates.Contains(id)) continue;
            hksFuncs.TryGetValue(id, out var fns);
            string onUpdate = fns != null && fns.TryGetValue("onUpdate", out var u) ? u : "<none>";
            hkxTransitions.TryGetValue(id, out var trans);
            string transStr = trans != null ? string.Join(",", trans.Take(2)) : "";
            Console.WriteLine($"  {id:D5} state={hkxEventStates.Contains(id)} vTae={vanillaTaeIds.Contains(id)} trans=[{transStr}] upd='{OneLine(onUpdate)}'");
        }
    }

    private static void AuditSheatheTae(string c0000Path)
    {
        Console.WriteLine("\n=====================================================================");
        Console.WriteLine("PART 2: Vanilla c0000.anibnd.dcx Native Sheathe / Unsheathe TAE Audit");
        Console.WriteLine("=====================================================================");

        var c0000 = BND4.Read(c0000Path);
        var taeFiles = c0000.Files.Where(f => f.Name.EndsWith(".tae", StringComparison.OrdinalIgnoreCase)).ToList();
        Console.WriteLine($"Total .tae files in c0000.anibnd.dcx: {taeFiles.Count}");

        // 1. Inspect a614.tae (Skill: Unsheathe) and a778.tae (Skill: Transient Moonlight) IN FULL!
        foreach (var targetName in new[] { "a614.tae", "a778.tae" })
        {
            var tf = taeFiles.FirstOrDefault(f => f.Name.EndsWith(targetName, StringComparison.OrdinalIgnoreCase));
            if (tf == null) { Console.WriteLine($"  {targetName}: NOT FOUND"); continue; }
            var t = TAE.Read(tf.Bytes);
            Console.WriteLine($"\n=== FULL NATIVE DUMP: {targetName} ({t.Animations.Count} animations) ===");
            foreach (var anim in t.Animations)
            {
                Console.WriteLine($"  [{targetName}] anim={anim.ID:D6} file='{anim.AnimFileName}' events={anim.Events.Count}:");
                foreach (var ev in anim.Events.OrderBy(e => e.StartTime).ThenBy(e => e.Type))
                {
                    if (ev.Type is 710 or 711 or 712 or 713 or 715 or 32 or 33 or 233 or 235 or 770 or 771 or 700 or 701 or 702 or 703 or 704 or 705 or 706 or 707 or 708 or 709 or 714 or 716 or 720 or 721 or 730 or 740 or 760 or 780 or 790 or 0)
                    {
                        if (ev.Type == 0)
                        {
                            var b = ev.GetParameterBytes(t.BigEndian);
                            int fid = b.Length >= 4 ? BitConverter.ToInt32(b, 0) : -1;
                            if (fid is 4 or 16 or 22 or 31 or 32 or 67 or 68 or 69 or 70 or 72 or 73 or 74 or 75 or 76 or 77 or 78 or 79 or 80 or 81 or 82 or 83 or 84 or 85 or 86 or 87 or 88 or 89 or 90 or 91 or 92 or 93 or 94 or 95 or 96 or 97 or 98 or 99 or 100 or 101 or 102 or 103 or 104 or 105 or 106 or 107 or 108 or 109 or 110 or 111 or 112 or 113 or 114 or 115 or 116 or 117 or 118 or 119 or 120 or 130 or 131 or 132 or 133 or 134 or 135 or 136 or 137 or 138 or 139 or 140 or 141 or 142 or 143 or 144 or 145)
                                Console.WriteLine($"    Action 0 (ChrActionFlag={fid}) [{ev.StartTime:F3}..{ev.EndTime:F3}s]");
                        }
                        else
                        {
                            PrintEventDetail(t, ev);
                        }
                    }
                }
                // Also list distinct event types in this anim
                var types = anim.Events.Select(e => e.Type).Distinct().OrderBy(x => x);
                Console.WriteLine($"    (all types: {string.Join(", ", types)})");
            }
        }

        // 1b. Inspect a29.tae (Katana) in full detail for Action 712, 715, 710, 32, and all animations >= 38000 or containing 712
        var a29File = taeFiles.First(f => f.Name.EndsWith("a29.tae", StringComparison.OrdinalIgnoreCase));
        var a29 = TAE.Read(a29File.Bytes);
        Console.WriteLine($"\n--- a29.tae (Katana): {a29.Animations.Count} animations ---");
        foreach (var anim in a29.Animations)
        {
            var rel = anim.Events.Where(e => e.Type == 712 || e.Type == 715 || e.Type == 710 || e.Type == 32).ToList();
            if (rel.Count > 0 || anim.ID >= 38000 || (anim.ID >= 30000 && anim.ID <= 30050))
            {
                if (rel.Count == 0 && anim.ID < 38000) continue;
                Console.WriteLine($"  a29_{anim.ID:D6} (file='{anim.AnimFileName}', events={anim.Events.Count}):");
                foreach (var ev in rel)
                    PrintEventDetail(a29, ev);
            }
        }

        // 2. Scan ALL .tae files for Unsheathe / Iai / SwordArt (a600..a899 or any anim with Action 712 ChangeType==3 Sheathed)
        Console.WriteLine("\n--- Scanning ALL .tae files in c0000.anibnd.dcx for Action 712 with ChangeType==3 (Sheathed) or Katana Sword Arts ---");
        foreach (var tf in taeFiles)
        {
            var tae = TAE.Read(tf.Bytes);
            string shortName = Path.GetFileName(tf.Name);
            int hits712 = 0;
            foreach (var anim in tae.Animations)
            {
                var evs712 = anim.Events.Where(e => e.Type == 712 || e.Type == 715).ToList();
                if (evs712.Count == 0) continue;
                bool hasSheathe = evs712.Any(e =>
                {
                    if (e.Type != 712) return false;
                    var b = e.GetParameterBytes(tae.BigEndian);
                    return b.Length >= 16 && (b[1] == 3 || b[3] == 3 || b[5] == 3 || b[7] == 3 || b[9] == 3 || b[11] == 3);
                });
                if (hasSheathe || shortName == "a29.tae" || shortName == "a600.tae" || shortName == "a605.tae" || shortName == "a629.tae" || shortName == "a800.tae" || (shortName.StartsWith("a6") || shortName.StartsWith("a7") || shortName.StartsWith("a8")))
                {
                    if (!hasSheathe && hits712 >= 3) continue;
                    hits712++;
                    if (hits712 <= 12 || shortName == "a29.tae" || shortName == "a00.tae")
                    {
                        Console.WriteLine($"  [{shortName}] anim={anim.ID:D6} file='{anim.AnimFileName}' (totalEv={anim.Events.Count}):");
                        foreach (var ev in evs712)
                            PrintEventDetail(tae, ev);
                    }
                }
            }
            if (hits712 > 12 && shortName != "a29.tae" && shortName != "a00.tae")
                Console.WriteLine($"  [{shortName}] ... total matching anims with 712/715: {hits712}");
        }

        // 3. Specifically search for Unsheathe (居合) Sword Art IDs in Elden Ring (Sword Art 390xx / 400xx / a600 / a629 / etc.)
        Console.WriteLine("\n--- Summary of all .tae files containing any Action 712 (Sheathe=3) ---");
        foreach (var tf in taeFiles)
        {
            var tae = TAE.Read(tf.Bytes);
            var sheatheAnims = new List<long>();
            foreach (var anim in tae.Animations)
            {
                bool hasSheathe = anim.Events.Any(e =>
                {
                    if (e.Type != 712) return false;
                    var b = e.GetParameterBytes(tae.BigEndian);
                    return b.Length >= 16 && (b[1] == 3 || b[3] == 3 || b[5] == 3 || b[7] == 3);
                });
                if (hasSheathe) sheatheAnims.Add(anim.ID);
            }
            if (sheatheAnims.Count > 0)
                Console.WriteLine($"  {Path.GetFileName(tf.Name),-12}: {sheatheAnims.Count,3} anims with RH ChangeType=3 (Sheathed): {string.Join(", ", sheatheAnims.Take(15))}");
        }
    }

    private static void PrintEventDetail(TAE tae, TAE.Event ev)
    {
        byte[] b = ev.GetParameterBytes(tae.BigEndian);
        string hex = Convert.ToHexString(b);
        if (ev.Type == 712 && b.Length >= 20)
        {
            string rh = $"RH[0=({b[0]},{(sbyte)b[1]}), 1=({b[2]},{(sbyte)b[3]}), 2=({b[4]},{(sbyte)b[5]}), 3=({b[6]},{(sbyte)b[7]})]";
            string lh = $"LH[0=({b[8]},{(sbyte)b[9]}), 1=({b[10]},{(sbyte)b[11]}), 2=({b[12]},{(sbyte)b[13]}), 3=({b[14]},{(sbyte)b[15]})]";
            string en = $"1H={b[16]} 2HR={b[17]} 2HL={b[18]}";
            Console.WriteLine($"    Action 712 [{ev.StartTime:F3}..{ev.EndTime:F3}s] {rh} {lh} {en} | hex={hex}");
        }
        else if (ev.Type == 715 && b.Length >= 20)
        {
            int m0 = BitConverter.ToInt32(b, 4);
            int m1 = BitConverter.ToInt32(b, 8);
            int m2 = BitConverter.ToInt32(b, 12);
            int m3 = BitConverter.ToInt32(b, 16);
            Console.WriteLine($"    Action 715 [{ev.StartTime:F3}..{ev.EndTime:F3}s] wepType={b[0]} dmy=[{m0},{m1},{m2},{m3}] | hex={hex}");
        }
        else
        {
            Console.WriteLine($"    Action {ev.Type} [{ev.StartTime:F3}..{ev.EndTime:F3}s] len={b.Length} hex={hex}");
        }
    }

    private static string OneLine(string s) => Regex.Replace(s, @"\s+", " ").Trim();
}
