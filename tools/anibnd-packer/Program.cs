using System.Globalization;
using System.Security.Cryptography;
using SoulsFormats;

if (AnibndPackerCli.TryRunCleanroom(args))
    return;

if (args.FirstOrDefault() == "--replace-members" || args.FirstOrDefault() == "--upsert-members")
{
    bool allowInsert = args[0] == "--upsert-members";
    if (args.Length < 4)
        throw new ArgumentException($"Usage: {args[0]} <base.anibnd.dcx> <out.anibnd.dcx> <id=path.hkx>...");
    string basePath = Path.GetFullPath(args[1]);
    string outPath = Path.GetFullPath(args[2]);
    var replacements = new List<(int Id, string FilePath)>();
    var seenIds = new HashSet<int>();
    for (int i = 3; i < args.Length; i++)
    {
        int eq = args[i].IndexOf('=');
        if (eq <= 0 || eq == args[i].Length - 1)
            throw new ArgumentException($"Invalid member spec '{args[i]}', expected <id=path>");
        int memberId = int.Parse(args[i][..eq], CultureInfo.InvariantCulture);
        string memberPath = Path.GetFullPath(args[i][(eq + 1)..]);
        if (!seenIds.Add(memberId))
            throw new ArgumentException($"Duplicate member ID {memberId}");
        if (!File.Exists(memberPath))
            throw new FileNotFoundException($"Payload missing: {memberPath}");
        replacements.Add((memberId, memberPath));
    }

    Environment.CurrentDirectory = AppContext.BaseDirectory;
    if (!File.Exists(basePath))
        throw new FileNotFoundException($"Base archive missing: {basePath}");
    var bnd = BND4.Read(basePath);
    var baseSnapshot = bnd.Files.ToDictionary(
        f => f.ID,
        f => (f.Name, f.Flags, Bytes: f.Bytes.ToArray())
    );
    var byId = bnd.Files.ToDictionary(f => f.ID);

    // Template for newly inserted a000 HKX entries (matches existing 1000701046 / 1000702066 entries verbatim)
    var templateEntry = bnd.Files.FirstOrDefault(f => f.ID == 1000702066)
        ?? bnd.Files.FirstOrDefault(f => f.ID == 1000701046)
        ?? bnd.Files.First(f => f.Name.EndsWith(".hkx", StringComparison.OrdinalIgnoreCase));
    int slashIdx = templateEntry.Name.LastIndexOfAny(['\\', '/']);
    string dirPrefix = slashIdx >= 0 ? templateEntry.Name[..(slashIdx + 1)] : string.Empty;

    int replacedCount = 0;
    int insertedCount = 0;
    foreach (var (memberId, memberPath) in replacements)
    {
        byte[] payload = File.ReadAllBytes(memberPath);
        string sha = Convert.ToHexString(SHA256.HashData(payload)).ToLowerInvariant();
        if (byId.TryGetValue(memberId, out var entry))
        {
            entry.Bytes = payload;
            replacedCount++;
            Console.WriteLine($"  [*] Replaced id={memberId} ({entry.Name}, {payload.Length} B, sha256={sha[..12]}...)");
        }
        else if (allowInsert)
        {
            if (memberId < 1000000000 || memberId >= 1001000000)
                throw new ArgumentException($"Unsupported new a000 member ID {memberId}");
            int animId = memberId - 1000000000;
            string entryName = $"{dirPrefix}a000_{animId:D6}.hkx";
            var newFile = new BinderFile(templateEntry.Flags, memberId, entryName, payload);
            bnd.Files.Add(newFile);
            byId[memberId] = newFile;
            insertedCount++;
            Console.WriteLine($"  [+] Inserted id={memberId} ({entryName}, flags={templateEntry.Flags}, {payload.Length} B, sha256={sha[..12]}...)");
        }
        else
        {
            throw new KeyNotFoundException($"Member ID {memberId} not found in {basePath}");
        }
    }
    if (insertedCount > 0)
        bnd.Files.Sort((a, b) => a.ID.CompareTo(b.ID));

    string? outDir = Path.GetDirectoryName(outPath);
    if (!string.IsNullOrEmpty(outDir))
        Directory.CreateDirectory(outDir);
    bnd.Write(outPath, bnd.Compression);

    var verify = BND4.Read(outPath);
    if (verify.Files.Count != baseSnapshot.Count + insertedCount)
        throw new InvalidDataException($"Read-back file count mismatch: {verify.Files.Count} != {baseSnapshot.Count + insertedCount}");
    var verifyById = verify.Files.ToDictionary(f => f.ID);
    foreach (var (memberId, memberPath) in replacements)
    {
        byte[] expected = File.ReadAllBytes(memberPath);
        if (!verifyById[memberId].Bytes.Span.SequenceEqual(expected))
            throw new InvalidDataException($"Read-back byte mismatch for member ID {memberId}");
    }
    int untouchedVerified = 0;
    foreach (var (id, orig) in baseSnapshot)
    {
        if (seenIds.Contains(id))
            continue;
        var cur = verifyById[id];
        if (cur.Name != orig.Name || cur.Flags != orig.Flags || !cur.Bytes.Span.SequenceEqual(orig.Bytes))
            throw new InvalidDataException($"Untouched base member changed: id={id} ({orig.Name})");
        untouchedVerified++;
    }
    Console.WriteLine(
        $"  [PASS] Wrote {outPath} ({new FileInfo(outPath).Length} B, replaced={replacedCount}, " +
        $"inserted={insertedCount}, untouched={untouchedVerified}/{baseSnapshot.Count - replacedCount}, compression={bnd.Compression})"
    );
    return;
}

if (args.FirstOrDefault() == "--extend-w09d-rdm")
{
    if (args.Length != 4)
        throw new ArgumentException("Usage: --extend-w09d-rdm <base.behbnd.dcx> <out.behbnd.dcx> <anibnd.dcx>");
    string baseBehbnd = Path.GetFullPath(args[1]);
    string outBehbnd = Path.GetFullPath(args[2]);
    string anibndPath = Path.GetFullPath(args[3]);
    Environment.CurrentDirectory = AppContext.BaseDirectory;
    W09dBehbndExtender.Run(baseBehbnd, outBehbnd, anibndPath);
    return;
}

if (args.FirstOrDefault() is "--extend-w12a-sch" or "--extend-w13a-drk")
{
    if (args.Length != 4)
        throw new ArgumentException($"Usage: {args[0]} <base.behbnd.dcx> <out.behbnd.dcx> <anibnd.dcx>");
    string baseBehbnd = Path.GetFullPath(args[1]);
    string outBehbnd = Path.GetFullPath(args[2]);
    string anibndPath = Path.GetFullPath(args[3]);
    Environment.CurrentDirectory = AppContext.BaseDirectory;
    W09dBehbndExtender.AppendGroundPose(baseBehbnd, outBehbnd, anibndPath, args[0] == "--extend-w13a-drk");
    return;
}

if (args.FirstOrDefault() == "--strip-w08c-movement-cancel")
{
    if (args.Length != 3)
        throw new ArgumentException("Usage: --strip-w08c-movement-cancel <source> <new-candidate>");
    string source = Path.GetFullPath(args[1]);
    string candidate = Path.GetFullPath(args[2]);
    Environment.CurrentDirectory = AppContext.BaseDirectory;
    W08cTaePatch.Run(source, candidate);
    return;
}

Environment.CurrentDirectory = AppContext.BaseDirectory;

var repoRoot = Environment.GetEnvironmentVariable("ERA_DEV_ROOT") ?? throw new InvalidOperationException("Set ERA_DEV_ROOT to use legacy audit commands.");
if (args.Contains("--audit-w07a"))
{
    int hi = Array.IndexOf(args, "--hks");
    string? hksPath = (hi >= 0 && hi + 1 < args.Length) ? args[hi + 1] : null;
    W07aAuditor.Run(repoRoot, hksPath);
    return;
}
if (args.Contains("--inspect-behbnd"))
{
    BehbndInspector.DumpApiAndInspect(repoRoot);
    return;
}
var vanillaChrDir = Path.Combine(repoRoot, @"backups\W02b-before\vanilla-c0000\chr");
var baseChrDir = vanillaChrDir;
var outChrDir = Path.Combine(repoRoot, @"mod-assets\chr");
string? appendBase = null;
string? appendOutput = null;
bool replaceExisting = args.Contains("--replace-existing");

var slots = new List<SamuraiSlotSpec>();

// Optional CLI overrides:
//   --clear                      drop legacy defaults
//   --base-chr <dir>             read starting c0000/c0000_a2x/c0000_a00_hi from <dir> instead of vanilla
//   --manifest <file>            load pipe-delimited lines `[a000:|a029:]<localId>|<hkxPath>|<durationSec>|<label>[|<loop:0/1>[|sheathe=<st>-<en|END>,...]]`
//   --extra [a000:|a029:]<localId>|<hkxPath>|<durationSec>[|<label>[|<loop:0/1>[|sheathe=...]]]
List<SheatheWindow> ParseWindowTokens(string rawRange, string spec)
{
    var list = new List<SheatheWindow>();
    foreach (var seg in rawRange.Split(',', StringSplitOptions.RemoveEmptyEntries))
    {
        var dash = seg.IndexOf('-');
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

(List<SheatheWindow> Sheathe, List<SheatheWindow> ScabbardLh, string? BehEventName) ParseTaeOptionSpec(string spec)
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

void AddSlotLine(string line)
{
    var trimmed = line.Trim();
    if (string.IsNullOrEmpty(trimmed) || trimmed.StartsWith('#'))
        return;
    var parts = trimmed.Split('|');
    if (parts.Length < 3)
        throw new ArgumentException($"Expected [a000:|a029:]<localId>|<hkxPath>|<durationSec>[|<label>[|<loop:0/1>[|sheathe=...;scabbard_lh=...;beh=...]]], got: {trimmed}");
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
    slots.RemoveAll(s => s.Category == category && s.LocalId == localId);
    slots.Add(new SamuraiSlotSpec(localId, hkxPath, dur, label, isLoop, category, sheathe, scabbardLh, behEvent));
}

for (int i = 0; i < args.Length; i++)
{
    if (args[i] == "--clear")
    {
        slots.Clear();
    }
    else if (args[i] == "--append-base" && i + 1 < args.Length)
    {
        appendBase = Path.GetFullPath(args[++i]);
        baseChrDir = Path.Combine(appendBase, "chr");
    }
    else if (args[i] == "--out-root" && i + 1 < args.Length)
    {
        appendOutput = Path.GetFullPath(args[++i]);
        outChrDir = Path.Combine(appendOutput, "chr");
    }
    else if (args[i] == "--base-chr" && i + 1 < args.Length)
    {
        baseChrDir = args[++i];
    }
    else if (args[i] == "--manifest" && i + 1 < args.Length)
    {
        string manifestPath = args[++i];
        foreach (var line in File.ReadAllLines(manifestPath))
            AddSlotLine(line);
    }
    else if (args[i] == "--extra" && i + 1 < args.Length)
    {
        AddSlotLine(args[++i]);
    }
}

Directory.CreateDirectory(outChrDir);

var a29Slots = slots.Where(s => s.Category == 29).ToList();
var a00Slots = slots.Where(s => s.Category == 0).ToList();

// 1a. Pack c0000_a2x.anibnd.dcx only if legacy a029 slots are present; otherwise remove any stale file
// so Elden Ring loads 100% untouched vanilla Katana a029 animations (all FFXIV jobs live in FFXIV_Action_SM!).
var expectedShaA2x = new Dictionary<int, string>();
if ((appendBase is null) != (appendOutput is null))
    throw new ArgumentException("--append-base requires a distinct --out-root.");
if (replaceExisting && appendBase == null)
    throw new ArgumentException("--replace-existing requires --append-base and --out-root.");
if (appendBase != null)
{
    if (appendBase.Equals(appendOutput, StringComparison.OrdinalIgnoreCase) ||
        !Path.GetDirectoryName(baseChrDir)!.Equals(appendBase, StringComparison.OrdinalIgnoreCase) ||
        !File.Exists(Path.Combine(baseChrDir, "c0000_a00_hi.anibnd.dcx")) || a29Slots.Count != 0 ||
        a00Slots.Count == 0 || a00Slots.Any(s => s.BehEventName == null || s.LocalId is < 700000 or >= 900000))
        throw new ArgumentException("Append mode requires a complete distinct mod baseline and only named custom a000 slots.");
    Directory.CreateDirectory(outChrDir);
}

var outA2xPath = Path.Combine(outChrDir, "c0000_a2x.anibnd.dcx");
if (appendBase == null && a29Slots.Count == 0 && File.Exists(outA2xPath))
{
    File.Delete(outA2xPath);
    Console.WriteLine($"  [-] Removed legacy {outA2xPath} (0 a029 slots; all FFXIV animations live in FFXIV_Action_SM).");
}
if (a29Slots.Count > 0)
{
    Console.WriteLine($"=== [1a/3] Packing mod-assets/chr/c0000_a2x.anibnd.dcx ({a29Slots.Count} a029 slots, base={baseChrDir}) ===");
    var baseA2xPath = Path.Combine(baseChrDir, "c0000_a2x.anibnd.dcx");
    var a2x = BND4.Read(baseA2xPath);
    var templateHkxFile = a2x.Files.First(f => f.Name.EndsWith("a029_030000.hkx", StringComparison.OrdinalIgnoreCase));
    var hkxDirPrefix = templateHkxFile.Name[..^"a029_030000.hkx".Length];
    Console.WriteLine($"  Template HKX entry: id={templateHkxFile.ID} flags={templateHkxFile.Flags} prefix='{hkxDirPrefix}'");

    foreach (var slot in a29Slots)
    {
        if (!File.Exists(slot.HkxPath))
            throw new FileNotFoundException($"Clean-room HKX missing: {slot.HkxPath}");
        byte[] hkxBytes = File.ReadAllBytes(slot.HkxPath);
        string sha = Convert.ToHexString(SHA256.HashData(hkxBytes)).ToLowerInvariant();
        int entryId = 1029000000 + slot.LocalId;
        string entryName = $"{hkxDirPrefix}a029_{slot.LocalId:D6}.hkx";

        a2x.Files.RemoveAll(f => f.ID == entryId || f.Name.Equals(entryName, StringComparison.OrdinalIgnoreCase));
        a2x.Files.Add(new BinderFile(templateHkxFile.Flags, entryId, entryName, hkxBytes));
        expectedShaA2x[entryId] = sha;
        Console.WriteLine($"  [+] Injected {entryName} (id={entryId}, {hkxBytes.Length} B, sha256={sha[..12]}...) <- {slot.Label}");
    }
    a2x.Files.Sort((a, b) => a.ID.CompareTo(b.ID));
    a2x.Write(outA2xPath, a2x.Compression);
    Console.WriteLine($"  Wrote {outA2xPath} ({new FileInfo(outA2xPath).Length} B)");
}

// 1b. Pack c0000_a00_hi.anibnd.dcx with clean-room a000 HKX entries (if any)
var expectedShaA00 = new Dictionary<int, string>();
var outA00Path = Path.Combine(outChrDir, "c0000_a00_hi.anibnd.dcx");
if (a00Slots.Count > 0)
{
    Console.WriteLine($"=== [1b/3] Packing mod-assets/chr/c0000_a00_hi.anibnd.dcx ({a00Slots.Count} a000 slots) ===");
    var baseA00Path = Path.Combine(baseChrDir, "c0000_a00_hi.anibnd.dcx");
    if (!File.Exists(baseA00Path))
        baseA00Path = Path.Combine(vanillaChrDir, "c0000_a00_hi.anibnd.dcx");
    var a00 = BND4.Read(baseA00Path);
    var baseEntries = appendBase == null ? null : a00.Files.ToDictionary(f => f.ID, f => (f.Name, f.Flags, f.Bytes));
    var templateA00File = a00.Files.First(f => f.Name.EndsWith("a000_060500.hkx", StringComparison.OrdinalIgnoreCase));
    var a00Prefix = templateA00File.Name[..^"a000_060500.hkx".Length];
    Console.WriteLine($"  Template a000 HKX entry: id={templateA00File.ID} flags={templateA00File.Flags} prefix='{a00Prefix}'");

    foreach (var slot in a00Slots)
    {
        if (!File.Exists(slot.HkxPath))
            throw new FileNotFoundException($"Clean-room a000 HKX missing: {slot.HkxPath}");
        byte[] hkxBytes = File.ReadAllBytes(slot.HkxPath);
        string sha = Convert.ToHexString(SHA256.HashData(hkxBytes)).ToLowerInvariant();
        int entryId = 1000000000 + slot.LocalId;
        string entryName = $"{a00Prefix}a000_{slot.LocalId:D6}.hkx";

        if (appendBase != null)
        {
            var existing = a00.Files.Where(f => f.ID == entryId || f.Name.Equals(entryName, StringComparison.OrdinalIgnoreCase)).ToArray();
            if (replaceExisting ? existing.Length != 1 || existing[0].ID != entryId || existing[0].Name != entryName : existing.Length != 0)
                throw new InvalidOperationException($"Unexpected animation slot occupancy: {entryName}");
        }
        a00.Files.RemoveAll(f => f.ID == entryId || f.Name.Equals(entryName, StringComparison.OrdinalIgnoreCase));
        a00.Files.Add(new BinderFile(templateA00File.Flags, entryId, entryName, hkxBytes));
        expectedShaA00[entryId] = sha;
        Console.WriteLine($"  [+] Injected {entryName} (id={entryId}, {hkxBytes.Length} B, sha256={sha[..12]}...) <- {slot.Label}");
    }
    a00.Files.Sort((a, b) => a.ID.CompareTo(b.ID));
    a00.Write(outA00Path, a00.Compression);
    if (baseEntries != null)
    {
        var readback = BND4.Read(outA00Path).Files.ToDictionary(f => f.ID);
        if (readback.Count != baseEntries.Count + (replaceExisting ? 0 : a00Slots.Count))
            throw new InvalidDataException("Unexpected animation binder count.");
        foreach (var (id, original) in baseEntries)
        {
            if (replaceExisting && expectedShaA00.ContainsKey(id)) continue;
            var current = readback[id];
            if (current.Name != original.Name || current.Flags != original.Flags || !current.Bytes.Span.SequenceEqual(original.Bytes.Span))
                throw new InvalidDataException($"Baseline animation entry changed: {original.Name}.");
        }
        Console.WriteLine($"  [PASS] {baseEntries.Count - (replaceExisting ? a00Slots.Count : 0)} untouched binder entries byte-identical.");
    }
    Console.WriteLine($"  Wrote {outA00Path} ({new FileInfo(outA00Path).Length} B)");
}

// 2. Pack c0000.anibnd.dcx (a29.tae & a00.tae cloned from a29_030000, single-slot mute, full roll-cancel!)
Console.WriteLine($"=== [2/3] Packing mod-assets/chr/c0000.anibnd.dcx (a29.tae + a00.tae, base={baseChrDir}) ===");
var baseC0000Path = Path.Combine(baseChrDir, "c0000.anibnd.dcx");
var outC0000Path = Path.Combine(outChrDir, "c0000.anibnd.dcx");
var c0000 = BND4.Read(baseC0000Path);
var a29Entry = c0000.Files.First(f => f.Name.EndsWith("a29.tae", StringComparison.OrdinalIgnoreCase));
var a00Entry = c0000.Files.First(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase));
var taeA29 = TAE.Read(a29Entry.Bytes);
var taeA00 = TAE.Read(a00Entry.Bytes);
var templateAnim = taeA29.Animations.First(a => a.ID == 30000);
int vanilla30000EventCount = templateAnim.Events.Count;

// Action 0 ChrActionFlag IDs governing roll/dodge/step/general cancels (open early so roll cancels anytime!)
var earlyRollCancelFlags = new HashSet<int> { 4, 16, 22, 26, 29, 31, 32, 103, 104, 107 };
// Paired Action 300 ActivateJumpTableEarly IDs (u16 jumpTableId in low 16 bits of param[0])
var earlyJumpTableIds = new HashSet<int> { 4, 16, 22, 26, 29, 31, 32, 103, 104, 107 };

void InjectTaeSlot(TAE targetTae, SamuraiSlotSpec slot)
{
    if (appendBase != null && targetTae.Animations.Count(a => a.ID == slot.LocalId) != (replaceExisting ? 1 : 0))
        throw new InvalidOperationException($"Unexpected TAE slot occupancy: {slot.LocalId}");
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
        if (g.GroupType == 1 || g.GroupType == 96)
            continue;
        var ng = new TAE.EventGroup(g.GroupType) { GroupData = g.GroupData };
        groupMap[g] = ng;
        newAnim.EventGroups.Add(ng);
    }

    int removed96 = 0, removed1 = 0, rollCancelsTuned = 0;
    foreach (var ev in templateAnim.Events)
    {
        if (ev.Type == 96) { removed96++; continue; }
        if (ev.Type == 1) { removed1++; continue; }

        byte[] pBytes = ev.GetParameterBytes(targetTae.BigEndian);
        if (slot.Category == 0 && W08cTaePatch.IsSlot(slot.LocalId)
            && W08cTaePatch.IsMovementCancel(ev.Type, pBytes, targetTae.BigEndian))
            continue;
        float st = ev.StartTime;
        float en = ev.EndTime;

        if (ev.Type == 0 && pBytes.Length >= 4)
        {
            int flagId = BitConverter.ToInt32(pBytes, 0);
            if (earlyRollCancelFlags.Contains(flagId))
            {
                st = MathF.Min(st, 0.167f);
                en = tailEnd;
                rollCancelsTuned++;
            }
            else if (en >= 2.9f && en < 1e10f)
            {
                en = tailEnd;
            }
        }
        else if (ev.Type == 300 && pBytes.Length >= 4)
        {
            int raw0 = BitConverter.ToInt32(pBytes, 0);
            int jtId = raw0 & 0xFFFF;
            if (earlyJumpTableIds.Contains(jtId))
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
        {
            cloned.Group = mappedGroup;
        }
        else
        {
            var g = new TAE.EventGroup(ev.Type);
            newAnim.EventGroups.Add(g);
            cloned.Group = g;
        }
        newAnim.Events.Add(cloned);
    }

    // Insert Action 790 (DisableDefaultWeaponTrail) across entire animation duration
    var trailGroup = new TAE.EventGroup(790);
    newAnim.EventGroups.Add(trailGroup);
    newAnim.Events.Add(new TAE.Event(0.0f, tailEnd, 790, 0, new byte[8], targetTae.BigEndian)
    {
        Group = trailGroup,
    });

    // W07a native Iaijutsu sheathe/unsheathe: inject Action 712 (Override Weapon Model Locations)
    // Audited from vanilla ER 1.16 c0000.anibnd.dcx (a00/a10/a718/a801) & TAE.Template.ER.xml:
    //   RH[0]=(0, 3) Move Right-Hand blade to Sheathed Location (waist scabbard)
    //   RH[1..3]=(0, -1) Keep scabbard at Default hip location
    //   LH[0]=(0, 3), LH[1]=(2, 3) Sheathe offhand weapon/shield during two-handed Iaijutsu
    //   Enabled: 1H=1, 2HR=1, 2HL=1; strictly duration-scoped so draw / roll-cancel auto-restores RH[0].
    int sheatheInjected = 0;
    int scabbardLhInjected = 0;
    TAE.EventGroup? group712 = null;
    if (slot.SheatheWindows != null && slot.SheatheWindows.Count > 0)
    {
        group712 = new TAE.EventGroup(712);
        newAnim.EventGroups.Add(group712);
        byte[] sheatheBytes = new byte[32]
        {
            0x00, 0x03, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0xFF,
            0x00, 0x03, 0x02, 0x03, 0x00, 0xFF, 0x00, 0xFF,
            0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        };
        foreach (var w in slot.SheatheWindows)
        {
            float wEnd = w.EndSec ?? tailEnd;
            newAnim.Events.Add(new TAE.Event(w.StartSec, wEnd, 712, 0, (byte[])sheatheBytes.Clone(), targetTae.BigEndian)
            {
                Group = group712,
            });
            sheatheInjected++;
        }
    }

    // W07a LB3 original vertical left-hand sheathe: inject native ER Action 712 (Override Weapon Model Locations)
    // Audited directly from eldenring.exe 1.16 disassembly (`0x1409EF32D..0x1409EF3CD` + `0x140D56580` + `0x140D565D0`)
    // and vanilla regulation.bin WepAbsorpPosParam[29] (Katana: wepInvisibleType_0=0, wepInvisibleType_1=1):
    //   NOTE: Smithbox `TAE.Template.ER.xml` has ChangeType 0 and 1 swapped!
    //   In real eldenring.exe 1.16 (`0x1409EF359 -> 0x1409EF392`):
    //     ChangeType 0 -> stance={hand=0 (Left),  style=1 (1H)} -> reads WepAbsorpPosParam.left_1  (+0x14 = 21 in RAM during LB3)
    //     ChangeType 1 -> stance={hand=1 (Right), style=1 (1H)} -> reads WepAbsorpPosParam.right_1 (+0x12 = 2069 hip)
    //   RH[0]=(0,-1) keep katana blade in right hand (Dummy 20)
    //   RH[1]=(1, 0) move katana scabbard (inv=1) to Left-Hand 1H Location (`left_1=21`, `disp_left_1=1` in RAM during LB3!)
    if (slot.ScabbardLhWindows != null && slot.ScabbardLhWindows.Count > 0)
    {
        if (group712 == null)
        {
            group712 = new TAE.EventGroup(712);
            newAnim.EventGroups.Add(group712);
        }
        byte[] scabbardLhBytes = new byte[32]
        {
            0x00, 0xFF, 0x01, 0x00, 0x00, 0xFF, 0x00, 0xFF,
            0x00, 0x03, 0x02, 0x03, 0x00, 0xFF, 0x00, 0xFF,
            0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        };
        foreach (var w in slot.ScabbardLhWindows)
        {
            float wEnd = w.EndSec ?? tailEnd;
            newAnim.Events.Add(new TAE.Event(w.StartSec, wEnd, 712, 0, (byte[])scabbardLhBytes.Clone(), targetTae.BigEndian)
            {
                Group = group712,
            });
            scabbardLhInjected++;
        }
    }

    targetTae.Animations.RemoveAll(a => a.ID == slot.LocalId);
    targetTae.Animations.Add(newAnim);
    string sheatheTag = sheatheInjected > 0 ? $", +{sheatheInjected}xType712(sheathe)" : "";
    string scabTag = scabbardLhInjected > 0 ? $", +{scabbardLhInjected}xType712(scabbard->LH)" : "";
    Console.WriteLine($"  [+] Built TAE a{slot.Category:D2}_{slot.LocalId:D6} ('{animFileName}'): events={newAnim.Events.Count} (-{removed96}xType96, -{removed1}xType1, +1xType790{sheatheTag}{scabTag}, {rollCancelsTuned} roll/cancel flags @0.167..{tailEnd:F2}s)");
}

foreach (var slot in a29Slots) InjectTaeSlot(taeA29, slot);
foreach (var slot in a00Slots) InjectTaeSlot(taeA00, slot);

if (appendBase == null)
{
    taeA29.Animations.Sort((a, b) => a.ID.CompareTo(b.ID));
    a29Entry.Bytes = taeA29.Write();
}
if (a00Slots.Count > 0)
{
    taeA00.Animations.Sort((a, b) => a.ID.CompareTo(b.ID));
    a00Entry.Bytes = taeA00.Write();
}
c0000.Write(outC0000Path, c0000.Compression);
Console.WriteLine($"  Wrote {outC0000Path} ({new FileInfo(outC0000Path).Length} B)");

// 3. Automated Read-Back Verification
Console.WriteLine("=== [VERIFY 3/3] Read-back integrity check ===");
if (expectedShaA2x.Count > 0)
{
    var vA2x = BND4.Read(outA2xPath);
    foreach (var (eid, expSha) in expectedShaA2x)
    {
        var f = vA2x.Files.FirstOrDefault(x => x.ID == eid)
            ?? throw new Exception($"VERIFY FAILED: missing HKX entry {eid} in {outA2xPath}");
        string gotSha = Convert.ToHexString(SHA256.HashData(f.Bytes.Span)).ToLowerInvariant();
        if (gotSha != expSha)
            throw new Exception($"VERIFY FAILED: SHA mismatch for {eid} (expected {expSha}, got {gotSha})");
    }
    Console.WriteLine($"  [PASS] c0000_a2x.anibnd.dcx read-back: {expectedShaA2x.Count}/{expectedShaA2x.Count} HKX entries byte-exact SHA-256 verified.");
}
if (expectedShaA00.Count > 0)
{
    var vA00 = BND4.Read(outA00Path);
    foreach (var (eid, expSha) in expectedShaA00)
    {
        var f = vA00.Files.FirstOrDefault(x => x.ID == eid)
            ?? throw new Exception($"VERIFY FAILED: missing a000 HKX entry {eid} in {outA00Path}");
        string gotSha = Convert.ToHexString(SHA256.HashData(f.Bytes.Span)).ToLowerInvariant();
        if (gotSha != expSha)
            throw new Exception($"VERIFY FAILED: SHA mismatch for {eid} (expected {expSha}, got {gotSha})");
    }
    Console.WriteLine($"  [PASS] c0000_a00_hi.anibnd.dcx read-back: {expectedShaA00.Count}/{expectedShaA00.Count} HKX entries byte-exact SHA-256 verified.");
}

var vC0000 = BND4.Read(outC0000Path);
var vA29 = TAE.Read(vC0000.Files.First(f => f.Name.EndsWith("a29.tae", StringComparison.OrdinalIgnoreCase)).Bytes);
var vA00Tae = TAE.Read(vC0000.Files.First(f => f.Name.EndsWith("a00.tae", StringComparison.OrdinalIgnoreCase)).Bytes);
if (appendBase != null)
{
    var expected = BND4.Read(baseC0000Path);
    foreach (var entry in expected.Files.Where(f => f.ID != a00Entry.ID))
        if (!entry.Bytes.Span.SequenceEqual(vC0000.Files.Single(f => f.ID == entry.ID).Bytes.Span))
            throw new InvalidDataException($"Baseline binder entry changed: {entry.Name}.");
    var oldTae = TAE.Read(expected.Files.Single(f => f.ID == a00Entry.ID).Bytes);
    var addedSlots = a00Slots.Select(s => (long)s.LocalId).ToHashSet();
    var oldReadback = TAE.Read(vC0000.Files.Single(f => f.ID == a00Entry.ID).Bytes);
    if (replaceExisting)
        oldTae.Animations.RemoveAll(a => addedSlots.Contains(a.ID));
    oldReadback.Animations.RemoveAll(a => addedSlots.Contains(a.ID));
    if (!oldTae.Write().AsSpan().SequenceEqual(oldReadback.Write()))
        throw new InvalidDataException("Existing a00.tae animations changed.");
    Console.WriteLine($"  [PASS] {oldTae.Animations.Count} baseline a00.tae animations and all other character binder entries preserved.");
}
var v30000 = vA29.Animations.First(a => a.ID == 30000);
if (v30000.Events.Count != vanilla30000EventCount || !v30000.Events.Any(e => e.Type == 96))
    throw new Exception("VERIFY FAILED: vanilla a29_030000 was unexpectedly modified!");

void VerifyTaeSlots(TAE t, List<SamuraiSlotSpec> list, string tag)
{
    int sheatheVerified = 0;
    int scabbardLhVerified = 0;
    foreach (var slot in list)
    {
        var a = t.Animations.FirstOrDefault(x => x.ID == slot.LocalId)
            ?? throw new Exception($"VERIFY FAILED: missing {tag} TAE anim {slot.LocalId}");
        if (a.MiniHeader is not TAE.Animation.AnimMiniHeader.Standard std || std.ImportsHKX ||
            std.ImportHKXSourceAnimID != -1 || std.IsLoopByDefault != slot.IsLoop)
            throw new Exception($"VERIFY FAILED: {tag} anim {slot.LocalId} MiniHeader is not Standard self-owned HKX!");
        if (a.Events.Any(e => e.Type == 96) || a.Events.Any(e => e.Type == 1))
            throw new Exception($"VERIFY FAILED: {tag} anim {slot.LocalId} still contains vanilla VFX/hitbox Type 96 or Type 1!");
        if (!a.Events.Any(e => e.Type == 790))
            throw new Exception($"VERIFY FAILED: {tag} anim {slot.LocalId} missing Action 790 DisableDefaultWeaponTrail!");
        int expectedSheathe = slot.SheatheWindows?.Count ?? 0;
        int expectedScab = slot.ScabbardLhWindows?.Count ?? 0;
        var evs712 = a.Events.Where(e => e.Type == 712).ToList();
        if (evs712.Count != expectedSheathe + expectedScab)
            throw new Exception($"VERIFY FAILED: {tag} anim {slot.LocalId} expected {expectedSheathe + expectedScab} Action 712 events, got {evs712.Count}!");
        int gotSheathe = 0, gotScab = 0;
        foreach (var ev in evs712)
        {
            byte[] pb = ev.GetParameterBytes(t.BigEndian);
            if (pb.Length >= 19 && pb[0] == 0 && pb[1] == 3 && pb[16] == 1 && pb[17] == 1 && pb[18] == 1)
            {
                gotSheathe++;
                sheatheVerified++;
            }
            else if (pb.Length >= 19 && pb[0] == 0 && pb[1] == 0xFF && pb[2] == 1 && pb[3] == 0 && pb[16] == 1 && pb[17] == 1 && pb[18] == 1)
            {
                float tail = MathF.Max(3.033f, slot.DurationSec + 0.50f);
                if (slot.ScabbardLhWindows == null || !slot.ScabbardLhWindows.Any(w =>
                    MathF.Abs(ev.StartTime - w.StartSec) < 0.0001f &&
                    MathF.Abs(ev.EndTime - (w.EndSec ?? tail)) < 0.0001f))
                    throw new InvalidDataException($"TAE {tag} {slot.LocalId} Action 712 timing changed.");
                gotScab++;
                scabbardLhVerified++;
            }
            else
            {
                throw new Exception($"VERIFY FAILED: {tag} anim {slot.LocalId} Action 712 payload mismatch!");
            }
        }
        if (gotSheathe != expectedSheathe || gotScab != expectedScab)
            throw new Exception($"VERIFY FAILED: {tag} anim {slot.LocalId} Action 712 split mismatch (sheathe {gotSheathe}/{expectedSheathe}, scabbard_lh {gotScab}/{expectedScab})!");
    }
    if (sheatheVerified > 0)
        Console.WriteLine($"  [PASS] {tag}.tae Action 712 native sheathe read-back verified ({sheatheVerified} windows, RH[0]=(0,3), 1H/2HR/2HL=1).");
    if (scabbardLhVerified > 0)
        Console.WriteLine($"  [PASS] {tag}.tae Action 712 left-hand scabbard read-back verified ({scabbardLhVerified} windows, RH[0]=(0,-1), RH[1]=(1,0), 1H/2HR/2HL=1).");
}
VerifyTaeSlots(vA29, a29Slots, "a29");
VerifyTaeSlots(vA00Tae, a00Slots, "a00");
Console.WriteLine($"  [PASS] c0000.anibnd.dcx read-back: a29={a29Slots.Count}, a00={a00Slots.Count} custom slots verified (Type96=0, Type1=0, Type790=1, roll-cancels intact; vanilla a29_030000 untouched={v30000.Events.Count} events).");

var customBehSlots = a00Slots
    .Where(s => !string.IsNullOrWhiteSpace(s.BehEventName))
    .Select(s => new CustomBehSlot(s.BehEventName!, s.LocalId, s.Label, s.IsLoop))
    .ToList();
if (customBehSlots.Count > 0)
{
    if (replaceExisting)
        BehbndBuilder.VerifyExistingSlots(appendBase!, customBehSlots);
    else
        BehbndBuilder.BuildAndVerify(repoRoot, customBehSlots, appendBase, appendOutput);
}

record SheatheWindow(float StartSec, float? EndSec);
record SamuraiSlotSpec(int LocalId, string HkxPath, float DurationSec, string Label, bool IsLoop = false, int Category = 29, List<SheatheWindow>? SheatheWindows = null, List<SheatheWindow>? ScabbardLhWindows = null, string? BehEventName = null);
