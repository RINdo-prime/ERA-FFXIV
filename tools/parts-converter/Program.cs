using System.Diagnostics;
using PartsConverter;
using SoulsFormats;

return PartsConverterCli.Run(args);

public static class PartsConverterCli
{
    public static int Run(string[] args)
    {
        string? command = args.FirstOrDefault();
        bool cleanBuild = command == "build-w14a-parts";
        string repoRoot = cleanBuild
            ? Environment.CurrentDirectory
            : FindRepository() ?? throw new DirectoryNotFoundException("Run parts-converter from the ERA-FFXIV checkout.");
        using var archive = cleanBuild && args.Length >= 2
            ? new ErGameArchiveSource(args[1])
            : Environment.GetEnvironmentVariable("ERA_ELDEN_RING_GAME") is string game
                ? new ErGameArchiveSource(game)
                : null;

        static string? FindRepository()
        {
            foreach (string start in new[] { Environment.CurrentDirectory, AppContext.BaseDirectory })
                for (var dir = new DirectoryInfo(start); dir != null; dir = dir.Parent)
                    if (File.Exists(Path.Combine(dir.FullName, "tools", "parts-converter", "PartsConverter.csproj")))
                        return dir.FullName;
            return null;
        }

        ErGameArchiveSource RequireArchive() => archive ?? throw new InvalidOperationException(
            "Set ERA_ELDEN_RING_GAME to the Elden Ring Game folder.");

        BinderInput ReadPart(string name) => RequireArchive().ReadRequiredFile("/parts/" + name);

        /// Read-only inspect Elden Ring `.sl2` save file active character gender, `FACE + 0x0C` `faceGeoId`
        /// (e.g. `121` -> `fg_a_0121`), and `ChrCustomize` skin RGB (`FACE + 0xB3..0xB5`, verified `(189, 148, 123)`
        /// on `mapo` in `ER0000.ff14_samurai_native.sl2`). Strictly read-only, never modifies any save file.
        static (bool isFemale, (byte R, byte G, byte B) skinRgb, int faceGeoId) DetectSaveProfileReadOnly()
        {
            var defaultSkin = ((byte)189, (byte)148, (byte)123);
            int defaultFaceGeoId = 100;
            var candidates = new List<string>();
            string appData = Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
            string erSaveRoot = Path.Combine(appData, "EldenRing");
            if (Directory.Exists(erSaveRoot))
            {
                foreach (string sub in Directory.GetDirectories(erSaveRoot))
                {
                    candidates.Add(Path.Combine(sub, "ER0000.ff14_samurai_native.sl2"));
                    candidates.Add(Path.Combine(sub, "ER0000.sl2"));
                }
            }

            foreach (string savePath in candidates)
            {
                if (!File.Exists(savePath)) continue;
                try
                {
                    byte[] raw = File.ReadAllBytes(savePath);
                    if (raw.Length < 0x40000 || raw[0] != 'B' || raw[1] != 'N' || raw[2] != 'D' || raw[3] != '4')
                        continue;
                    // Search slot 0 active character area (0x310 .. 0x30000) for 'FACE' struct magic (0x46,0x41,0x43,0x45)
                    ReadOnlySpan<byte> faceMagic = "FACE"u8;
                    int searchEnd = Math.Min(raw.Length - 0x100, 0x30000);
                    int idx = raw.AsSpan(0x310, searchEnd - 0x310).IndexOf(faceMagic);
                    if (idx >= 0)
                    {
                        int faceOff = 0x310 + idx;
                        int fgId = BitConverter.ToInt32(raw, faceOff + 0x0C);
                        if (fgId < 100 || fgId > 9999) fgId = defaultFaceGeoId;
                        byte sr = raw[faceOff + 0xB3];
                        byte sg = raw[faceOff + 0xB4];
                        byte sb = raw[faceOff + 0xB5];
                        if (sr > 10 || sg > 10 || sb > 10)
                            return (false, (sr, sg, sb), fgId);
                    }
                }
                catch
                {
                    // Ignore read errors; continue to fallback
                }
            }
            return (false, defaultSkin, defaultFaceGeoId);
        }

        /// Read-only load a pair of vanilla `.partsbnd.dcx` files (Hi + optional `_l` Lo) purely into memory
        /// from Elden Ring's local BHD5 archives without ever touching game installation files.
        (byte[]? Hi, byte[]? Lo) ReadVanillaPartsBndPairReadOnly(
            string hiVPath, string loVPath, string? hiFallbackVPath = null, string? loFallbackVPath = null)
        {
            byte[]? Fetch(string? path) => !string.IsNullOrEmpty(path)
                && RequireArchive().TryReadFile(path, out var bytes) ? bytes : null;
            return (Fetch(hiVPath) ?? Fetch(hiFallbackVPath), Fetch(loVPath) ?? Fetch(loFallbackVPath));
        }

        /// Read-only load vanilla `fg_a_XXXX.partsbnd.dcx` (and `_l`) purely into memory from Elden Ring's
        /// local BHD5 archives so open-face helms (`hd_m_1360` Myochin Jingasa) can stitch `#01#` (`Skin_LowerJaw`)
        /// without ever writing or overriding any native `fg_*` / `fc_*` FaceGen file on disk (Red Line #8).
        (byte[]? Hi, byte[]? Lo) ReadVanillaFgFacePartsBndReadOnly(int faceGeoId)
            => ReadVanillaPartsBndPairReadOnly(
                $"/parts/fg_a_{faceGeoId:D4}.partsbnd.dcx",
                $"/parts/fg_a_{faceGeoId:D4}_l.partsbnd.dcx",
                "/parts/fg_a_0100.partsbnd.dcx",
                "/parts/fg_a_0100_l.partsbnd.dcx");

        string FindAssetExtract()
        {
            if (Environment.GetEnvironmentVariable("ERA_MDL_READER") is { Length: > 0 } overridePath)
                return Path.GetFullPath(overridePath);

            string exeDirectory = Environment.ProcessPath is { } processPath
                ? Path.GetDirectoryName(processPath)!
                : AppContext.BaseDirectory;
            string sibling = Path.Combine(exeDirectory, "era-asset-extract.exe");
            if (File.Exists(sibling))
                return sibling;

            if (FindRepository() is { } repository)
                return Path.Combine(repository, "target", "release", "era-asset-extract.exe");

            return sibling;
        }

        void RunMdlReader(string repoRoot, params string[] readerArgs)
        {
            string exePath = cleanBuild ? FindAssetExtract() : Environment.GetEnvironmentVariable("ERA_MDL_READER")
                ?? Path.Combine(repoRoot, "target", "release", "ffxiv-mdl-reader.exe");
            if (!File.Exists(exePath))
                throw new FileNotFoundException($"Model extraction tool not found: {exePath}", exePath);

            var psi = new ProcessStartInfo(exePath)
            {
                UseShellExecute = false,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };
            if (!readerArgs.Contains("--ffxiv-root") && cleanBuild)
            {
                psi.ArgumentList.Add("--ffxiv-root");
                psi.ArgumentList.Add(Path.GetFullPath(args[2]));
            }
            foreach (var a in readerArgs) psi.ArgumentList.Add(a);
            using var proc = Process.Start(psi)!;
            Task<string> stdoutTask = proc.StandardOutput.ReadToEndAsync();
            Task<string> stderrTask = proc.StandardError.ReadToEndAsync();
            proc.WaitForExit();
            string stdout = stdoutTask.GetAwaiter().GetResult();
            string stderr = stderrTask.GetAwaiter().GetResult();
            if (!string.IsNullOrWhiteSpace(stdout)) Console.Write(stdout);
            if (proc.ExitCode != 0)
                throw new InvalidOperationException($"ffxiv-mdl-reader failed (exit {proc.ExitCode}): {stderr}");
        }

        void RunBuildKatana(
            string repoRoot,
            string bladeModel = "w2201:b0012",
            string sayaModel = "w2254:b0001",
            string targetWp = "0550", string? output = null)
        {

            string outDir = output ?? Path.Combine(repoRoot, @"mod-assets\parts");
            string tempStage = Path.Combine(Path.GetTempPath(), $"w08b_katana_{Guid.NewGuid():N}");
            Directory.CreateDirectory(tempStage);
            try
            {
                var bp = bladeModel.Split(':');
                var sp = sayaModel.Split(':');
                string bladeWep = bp[0], bladeBody = bp[1];
                string sayaWep = sp[0], sayaBody = sp[1];

                RunMdlReader(repoRoot,
                    "--mdl", $"chara/weapon/{bladeWep}/obj/body/{bladeBody}/model/{bladeWep}{bladeBody}.mdl",
                    "--variant", "1",
                    "--out-dir", tempStage,
                    "--prefix", "blade");
                RunMdlReader(repoRoot,
                    "--mdl", $"chara/weapon/{sayaWep}/obj/body/{sayaBody}/model/{sayaWep}{sayaBody}.mdl",
                    "--variant", "1",
                    "--out-dir", tempStage,
                    "--prefix", "saya");

                BinderInput vanHi = ReadPart($"wp_a_{targetWp}.partsbnd.dcx");
                BinderInput vanLo = ReadPart($"wp_a_{targetWp}_l.partsbnd.dcx");
                string outHi = Path.Combine(outDir, $"wp_a_{targetWp}.partsbnd.dcx");
                string outLo = Path.Combine(outDir, $"wp_a_{targetWp}_l.partsbnd.dcx");

                FlverBuilder.BuildWeaponPartsBnd(
                    Path.Combine(tempStage, "blade_manifest.json"),
                    Path.Combine(tempStage, "saya_manifest.json"),
                    vanHi, vanLo, outHi, outLo,
                    weaponScale: 1.05f,
                    bladeTexStem: $"FFXIV_{bladeWep.ToUpperInvariant()}{bladeBody.ToUpperInvariant()}",
                    sayaTexStem: $"FFXIV_{sayaWep.ToUpperInvariant()}{sayaBody.ToUpperInvariant()}");

                SelfTests.VerifyWeaponPartsBndReadBack(vanHi, outHi);
                SelfTests.VerifyWeaponPartsBndReadBack(vanLo, outLo);
                Console.WriteLine($"[OK] Katana ({bladeModel}+{sayaModel}) written to {outHi} ({new FileInfo(outHi).Length} B) & {outLo} ({new FileInfo(outLo).Length} B)");
            }
            finally
            {
                if (Directory.Exists(tempStage))
                    Directory.Delete(tempStage, recursive: true);
            }
        }

        void RunBuildW12aCodex(string repoRoot, string scratch, string poseSpecPath, string output)
        {
            Directory.CreateDirectory(scratch);
            Directory.CreateDirectory(output);
            const string donorHi = "wp_a_0250.partsbnd.dcx";
            const string donorLo = "wp_a_0250_l.partsbnd.dcx";
            var (hi, lo) = ReadVanillaPartsBndPairReadOnly($"/parts/{donorHi}", $"/parts/{donorLo}");
            if (hi == null || lo == null)
                throw new InvalidDataException("Both vanilla wp_a_0250 binders are required as dual-model donors.");

            string bookManifest = Path.Combine(scratch, "book_manifest.json");
            if (!File.Exists(bookManifest))
            {
                RunMdlReader(repoRoot,
                    "--mdl", "chara/weapon/w1753/obj/body/b0001/model/w1753b0001.mdl",
                    "--imc", "chara/weapon/w1753/obj/body/b0001/b0001.imc",
                    "--variant", "1",
                    "--sklb", "chara/weapon/w1753/skeleton/base/b0001/skl_w1753b0001.sklb",
                    "--prefix", "book",
                    "--out-dir", scratch);
            }

            W12aCodexBuilder.Build(
                bookManifest,
                poseSpecPath,
                hi,
                lo,
                Path.Combine(output, "wp_a_9330.partsbnd.dcx"),
                Path.Combine(output, "wp_a_9330_l.partsbnd.dcx"));
        }

        void RunBuildW09aRapier(string repoRoot, string scratch, string output)
        {
            Directory.CreateDirectory(scratch);
            Directory.CreateDirectory(output);
            const string high = "wp_a_0250.partsbnd.dcx";
            const string low = "wp_a_0250_l.partsbnd.dcx";
            var (hi, lo) = ReadVanillaPartsBndPairReadOnly($"/parts/{high}", $"/parts/{low}");
            if (hi == null || lo == null)
                throw new InvalidDataException("Both vanilla Rapier binders are required.");
            var (chr, _) = ReadVanillaPartsBndPairReadOnly("/chr/c0000.chrbnd.dcx", "");
            if (chr == null)
                throw new InvalidDataException("The native character FLVER is required.");
            var player = BND4.Read(chr).Files.Single(f => f.Name.EndsWith("c0000.flver", StringComparison.OrdinalIgnoreCase));
            var dummies = FLVER2.Read(player.Bytes).Dummies.Where(d => d.ReferenceID is 20 or 21 or 30).OrderBy(d => d.ReferenceID)
                .Select(d => new
                {
                    id = d.ReferenceID,
                    position = new[] { d.Position.X, d.Position.Y, d.Position.Z },
                    forward = new[] { d.Forward.X, d.Forward.Y, d.Forward.Z },
                    upward = new[] { d.Upward.X, d.Upward.Y, d.Upward.Z },
                }).ToArray();
            if (dummies.Length != 3)
                throw new InvalidDataException("Expected native c0000 DummyPoly 20, 21 and 30.");
            File.WriteAllText(Path.Combine(scratch, "c0000-dummies.json"), System.Text.Json.JsonSerializer.Serialize(dummies));
            foreach (var (model, label) in new[] { ("w2301", "sword"), ("w2351", "crystal") })
            {
                string root = $"chara/weapon/{model}/obj/body/b0001";
                RunMdlReader(repoRoot, "--mdl", $"{root}/model/{model}b0001.mdl",
                    "--imc", $"{root}/b0001.imc", "--variant", "1", "--prefix", label, "--out-dir", scratch);
            }
            FlverBuilder.BuildWeaponPartsBnd(Path.Combine(scratch, "sword_manifest.json"),
                Path.Combine(scratch, "crystal_manifest.json"), hi, lo,
                Path.Combine(output, high), Path.Combine(output, low), weaponScale: 0.9008f,
                bladeTexStem: "FFXIV_W2301B0001", sayaTexStem: "FFXIV_W2351B0001");
            foreach (var file in new[] { high, low })
                SelfTests.VerifyWeaponPartsBndReadBack(file == high ? hi : lo, Path.Combine(output, file), 847, 588);
        }

        void RunBuildSamuraiAttireSet(
            string repoRoot,
            string equipId = "e0377",
            string bodyType = "a",
            int genderMode = 4,
            bool includeUnalteredBd = true,
            bool verifyDualGenderSandbox = true,
            string clothMode = "donor",
            (byte R, byte G, byte B)? skinRgbOverride = null,
            bool bindStormbloodWolHead = true, string? output = null)
        {

            string outDir = output ?? Path.Combine(repoRoot, @"mod-assets\parts");
            string tempStage = Path.Combine(Path.GetTempPath(), $"w08b_attire_{Guid.NewGuid():N}");
            Directory.CreateDirectory(tempStage);

            var (detectedFemale, detectedSkinRgb, detectedFaceGeoId) = cleanBuild ? (false, ((byte)189, (byte)148, (byte)123), 100) : DetectSaveProfileReadOnly();
            var skinRgb = skinRgbOverride ?? detectedSkinRgb;
            string skinRgbArg = $"{skinRgb.R},{skinRgb.G},{skinRgb.B}";
            Console.WriteLine($"[INFO] Calibrated player skin RGB = ({skinRgb.R}, {skinRgb.G}, {skinRgb.B}), faceGeoId = fg_a_{detectedFaceGeoId:D4} (read-only SL2 / CLI)");

            bool isFemale = bodyType.Equals("b", StringComparison.OrdinalIgnoreCase)
                || (bodyType.Equals("auto", StringComparison.OrdinalIgnoreCase) && detectedFemale);

            BinderInput templateBdPath = ReadPart("bd_m_1361.partsbnd.dcx");
            Action<SoulsFormats.BND4, SoulsFormats.FLVER2, ArmorSlot, bool>? customClothHook =
                clothMode.Equals("havok", StringComparison.OrdinalIgnoreCase)
                    ? (bnd, flv, slot, isLod) => HavokClothBuilder.InjectCustomHavokCloth(bnd, flv, slot, isFemale, templateBdPath)
                    : null;
            bool allowAddedClothNodes = customClothHook != null;

            try
            {
                string race = isFemale ? "c0201" : "c0101";
                string eqUpper = equipId.ToUpperInvariant();
                string raceUpper = race.ToUpperInvariant();
                string imcPath = $"chara/equipment/{equipId}/{equipId}.imc";
                BinderInput vanFc = ReadPart(isFemale ? "fc_f_0000.partsbnd.dcx" : "fc_m_0000.partsbnd.dcx");

                // Extract met (part 0) & top (part 1) without FFXIV neck ring (ER #03#/#04#/#05# used for head/collar),
                // and extract glv (part 2), dwn (part 3), sho (part 4) WITH `--keep-skin-meshes` so FFXIV's own
                // zero-clipping fingers, shins, and split-toe feet on wooden geta sandals are baked into C[AMSN]!
                RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/{race}{equipId}_met.mdl", "--imc", imcPath, "--imc-part", "0", "--variant", "1", "--out-dir", tempStage, "--prefix", "met");
                RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/{race}{equipId}_top.mdl", "--imc", imcPath, "--imc-part", "1", "--variant", "1", "--out-dir", tempStage, "--prefix", "top");
                RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/{race}{equipId}_glv.mdl", "--imc", imcPath, "--imc-part", "2", "--variant", "1", "--keep-skin-meshes", "--skin-rgb", skinRgbArg, "--out-dir", tempStage, "--prefix", "glv");
                RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/{race}{equipId}_dwn.mdl", "--imc", imcPath, "--imc-part", "3", "--variant", "1", "--keep-skin-meshes", "--skin-rgb", skinRgbArg, "--out-dir", tempStage, "--prefix", "dwn");
                RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/{race}{equipId}_sho.mdl", "--imc", imcPath, "--imc-part", "4", "--variant", "1", "--keep-skin-meshes", "--skin-rgb", skinRgbArg, "--out-dir", tempStage, "--prefix", "sho");

                // 0. Head (`hd_m_1360` Land of Reeds Helm -> FFXIV Myochin Jingasa `e0377_met` + Stormblood 4.0 Samurai WoL
                //    Midlander stubble face `c0101f0007` + swept-bangs short hair `c0101h0149` with Jingasa inner-cone clamp!)
                {
                    BinderInput vanHi = ReadPart("hd_m_1360.partsbnd.dcx");
                    BinderInput vanLo = ReadPart("hd_m_1360_l.partsbnd.dcx");
                    if (vanHi.Exists)
                    {
                        string outHi = Path.Combine(outDir, "hd_m_1360.partsbnd.dcx");
                        string outLo = Path.Combine(outDir, "hd_m_1360_l.partsbnd.dcx");

                        if (bindStormbloodWolHead && !isFemale)
                        {
                            // Reverse-engineered CN 7.x Stormblood 4.0 CG Samurai WoL (Meteor) head assets:
                            // - Face: `c0101f0007` (Midlander male stubble face with brows/lashes/3D stubble & steel grey-blue iris;
                            //   filter out optional CC tribal tattoos/scars `atr_fv_a..g`).
                            // - Hair: `c0101h0149` (right-swept diagonal bangs short fluffy hair) with native `shp_hib` hat shape
                            //   + inner-cone ceiling clamp (`y <= 1.764 - 0.45 * r`) guaranteeing 0.0mm crown pokethrough!
                            RunMdlReader(repoRoot, AppearanceAttireBuilder.WolFaceReaderArgs(tempStage, skinRgbArg));
                            RunMdlReader(repoRoot,
                                "--mdl", "chara/human/c0101/obj/hair/h0149/model/c0101h0149_hir.mdl",
                                "--variant", "1",
                                "--apply-shape", "shp_hib",
                                "--clip-cone", "1.750,0.48",
                                "--hair-rgb", "74,38,26",
                                "--out-dir", tempStage,
                                "--prefix", "wol_hair");

                            FlverBuilder.BuildSlotArmorPartsBnd(
                                [
                                    new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "met_manifest.json"), $"FFXIV_{raceUpper}{eqUpper}_MET"),
                                    new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "wol_face_manifest.json"), "FFXIV_C0101F0007_FAC"),
                                    new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "wol_hair_manifest.json"), "FFXIV_C0101H0149_HIR"),
                                ],
                                ArmorSlot.Head, vanHi, vanLo.Exists ? vanLo : null, vanFc, outHi, vanLo.Exists ? outLo : null,
                                isFemale: false, customClothHook: null, skinCustomizeRgb: skinRgb);

                            SelfTests.VerifyArmorPartsBndReadBack(vanHi, outHi, expectCollarSkin: false);
                            SelfTests.VerifyStormbloodWolHeadReadBack(outHi, $"FFXIV_{raceUpper}{eqUpper}_MET");
                            if (vanLo.Exists)
                            {
                                SelfTests.VerifyArmorPartsBndReadBack(vanLo, outLo, expectCollarSkin: false);
                                SelfTests.VerifyStormbloodWolHeadReadBack(outLo, $"FFXIV_{raceUpper}{eqUpper}_MET");
                            }
                            SelfTests.VerifyNoFaceGenFilesModified(outDir);
                            Console.WriteLine($"[OK] Head hd_m_1360 ({equipId} Jingasa + Stormblood 4.0 WoL c0101f0007 + c0101h0149) -> {outHi} ({new FileInfo(outHi).Length} B)");

                            // 0b. Bare/unarmored default male head (`hd_m_0000`, EquipParamProtector Row `10000`, Approved Plan A):
                            //     NOTE: Vanilla `/parts/hd_m_0000.partsbnd.dcx` is a 0-mesh placeholder whose 116 nodes are ALL
                            //     `NodeFlags.Disabled` (causing vertices to collapse onto disabled Node[0] and disappear in-game!).
                            //     Use `hd_m_1360` as the live-bone skeleton donor (`Spine2 -> Neck -> Head` all `NodeFlags.Bone`)
                            //     and rename internal BND paths to `HD_M_0000\HD_M_0000(.flver/.tpf)` (+ `_L`), with full unclipped
                            //     `c0101h0149` hair + `c0101f0007` face + integrated neck skirt tucked into native ER `#04#`.
                            {
                                RunMdlReader(repoRoot,
                                    "--mdl", "chara/human/c0101/obj/hair/h0149/model/c0101h0149_hir.mdl",
                                    "--variant", "1",
                                    "--hair-rgb", "74,38,26",
                                    "--out-dir", tempStage,
                                    "--prefix", "wol_hair_bare");

                                string outHd0Hi = Path.Combine(outDir, "hd_m_0000.partsbnd.dcx");
                                string? outHd0Lo = vanLo.Exists ? Path.Combine(outDir, "hd_m_0000_l.partsbnd.dcx") : null;
                                FlverBuilder.BuildSlotArmorPartsBnd(
                                    [
                                        new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "wol_face_manifest.json"), "FFXIV_C0101F0007_FAC"),
                                        new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "wol_hair_bare_manifest.json"), "FFXIV_C0101H0149_HIR"),
                                    ],
                                    ArmorSlot.Head, vanHi, vanLo.Exists ? vanLo : null, vanFc, outHd0Hi, outHd0Lo,
                                    isFemale: false, customClothHook: null, skinCustomizeRgb: skinRgb,
                                    renameInternalPartStem: "HD_M_0000");

                                SelfTests.VerifyArmorPartsBndReadBack(vanHi, outHd0Hi, expectCollarSkin: false);
                                SelfTests.VerifyStormbloodWolHeadReadBack(outHd0Hi, expectedMetMatName: null);
                                if (vanLo.Exists && outHd0Lo != null)
                                {
                                    SelfTests.VerifyArmorPartsBndReadBack(vanLo, outHd0Lo, expectCollarSkin: false);
                                    SelfTests.VerifyStormbloodWolHeadReadBack(outHd0Lo, expectedMetMatName: null);
                                }
                                SelfTests.VerifyNoFaceGenFilesModified(outDir);
                                Console.WriteLine($"[OK] Bare Head hd_m_0000 (live-bone donor + Stormblood 4.0 WoL c0101f0007 + full c0101h0149) -> {outHd0Hi} ({new FileInfo(outHd0Hi).Length} B)");
                            }
                        }
                        else
                        {
                            var fgFaceBytes = ReadVanillaFgFacePartsBndReadOnly(detectedFaceGeoId);
                            string? extraJawCheck = fgFaceBytes.Hi != null ? "Skin_LowerJaw" : null;
                            FlverBuilder.BuildSlotArmorPartsBnd(
                                [new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "met_manifest.json"), $"FFXIV_{raceUpper}{eqUpper}_MET")],
                                ArmorSlot.Head, vanHi, vanLo.Exists ? vanLo : null, vanFc, outHi, vanLo.Exists ? outLo : null,
                                isFemale: isFemale, customClothHook: null, skinCustomizeRgb: skinRgb, fgFaceBndBytes: fgFaceBytes);
                            SelfTests.VerifyArmorPartsBndReadBack(vanHi, outHi, expectCollarSkin: true, expectedSkinName: "Skin_Neck", expectedExtraSkinName: extraJawCheck);
                            if (vanLo.Exists)
                                SelfTests.VerifyArmorPartsBndReadBack(vanLo, outLo, expectCollarSkin: true, expectedSkinName: "Skin_Neck", expectedExtraSkinName: extraJawCheck);
                            SelfTests.VerifyNoFaceGenFilesModified(outDir);
                            Console.WriteLine($"[OK] Head hd_m_1360 ({equipId} {race} Jingasa + fg_a_{detectedFaceGeoId:D4} Skin_LowerJaw) -> {outHi} ({new FileInfo(outHi).Length} B)");
                        }
                    }
                }

                // 1. Body (`bd_m_1361` Altered + optional `bd_m_1360` Unaltered)
                var bdTargets = includeUnalteredBd ? new[] { "bd_m_1361", "bd_m_1360" } : new[] { "bd_m_1361" };
                foreach (string bdName in bdTargets)
                {
                    BinderInput vanHi = ReadPart($"{bdName}.partsbnd.dcx");
                    BinderInput vanLo = ReadPart($"{bdName}_l.partsbnd.dcx");
                    string outHi = Path.Combine(outDir, $"{bdName}.partsbnd.dcx");
                    string outLo = Path.Combine(outDir, $"{bdName}_l.partsbnd.dcx");
                    FlverBuilder.BuildSlotArmorPartsBnd(
                        [new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "top_manifest.json"), $"FFXIV_{raceUpper}{eqUpper}_TOP")],
                        ArmorSlot.Body, vanHi, vanLo, vanFc, outHi, outLo, isFemale: isFemale, customClothHook: customClothHook,
                        skinCustomizeRgb: skinRgb, allowDonorMeshNodes: cleanBuild);
                    SelfTests.VerifyArmorPartsBndReadBack(vanHi, outHi, expectCollarSkin: true, expectedSkinName: "Skin_Collar", allowAddedClothNodes: allowAddedClothNodes);
                    SelfTests.VerifyArmorPartsBndReadBack(vanLo, outLo, expectCollarSkin: true, expectedSkinName: "Skin_Collar", allowAddedClothNodes: allowAddedClothNodes);
                    if (allowAddedClothNodes)
                    {
                        SelfTests.VerifyHavokClothReadBack(outHi, expectedMinClothDatas: 3, expectedMinCollidables: 5);
                        SelfTests.VerifyHavokClothReadBack(outLo, expectedMinClothDatas: 3, expectedMinCollidables: 5);
                    }
                    Console.WriteLine($"[OK] Body {bdName} ({equipId} {race}, cloth={clothMode}) -> {outHi} ({new FileInfo(outHi).Length} B)");
                }

                // 2. Arms (`am_m_1360` Land of Reeds Gauntlets + FFXIV sculpted fingers baked into C[AMSN])
                {
                    BinderInput vanHi = ReadPart("am_m_1360.partsbnd.dcx");
                    BinderInput vanLo = ReadPart("am_m_1360_l.partsbnd.dcx");
                    string outHi = Path.Combine(outDir, "am_m_1360.partsbnd.dcx");
                    string outLo = Path.Combine(outDir, "am_m_1360_l.partsbnd.dcx");
                    FlverBuilder.BuildSlotArmorPartsBnd(
                        [new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "glv_manifest.json"), $"FFXIV_{raceUpper}{eqUpper}_GLV")],
                        ArmorSlot.Arms, vanHi, vanLo, vanFc, outHi, outLo, isFemale: isFemale, customClothHook: null, skinCustomizeRgb: skinRgb);
                    SelfTests.VerifyArmorPartsBndReadBack(vanHi, outHi, expectCollarSkin: true, expectedSkinName: $"FFXIV_{raceUpper}{eqUpper}_GLV_1");
                    SelfTests.VerifyArmorPartsBndReadBack(vanLo, outLo, expectCollarSkin: true, expectedSkinName: $"FFXIV_{raceUpper}{eqUpper}_GLV_1");
                    Console.WriteLine($"[OK] Arms am_m_1360 ({equipId} {race}) -> {outHi} ({new FileInfo(outHi).Length} B)");
                }

                // 3. Legs (`lg_m_1360` Land of Reeds Greaves = merged FFXIV `dwn` Hakama+Shins + `sho` Split-Toe Feet+Geta)
                {
                    BinderInput vanHi = ReadPart("lg_m_1360.partsbnd.dcx");
                    BinderInput vanLo = ReadPart("lg_m_1360_l.partsbnd.dcx");
                    string outHi = Path.Combine(outDir, "lg_m_1360.partsbnd.dcx");
                    string outLo = Path.Combine(outDir, "lg_m_1360_l.partsbnd.dcx");
                    FlverBuilder.BuildSlotArmorPartsBnd(
                        [
                            new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "dwn_manifest.json"), $"FFXIV_{raceUpper}{eqUpper}_DWN"),
                            new FlverBuilder.SlotBundleInput(Path.Combine(tempStage, "sho_manifest.json"), $"FFXIV_{raceUpper}{eqUpper}_SHO"),
                        ],
                        ArmorSlot.Legs, vanHi, vanLo, vanFc, outHi, outLo, isFemale: isFemale, customClothHook: customClothHook, skinCustomizeRgb: skinRgb);
                    SelfTests.VerifyArmorPartsBndReadBack(vanHi, outHi, expectCollarSkin: true, expectedSkinName: $"FFXIV_{raceUpper}{eqUpper}_SHO_0", allowAddedClothNodes: allowAddedClothNodes);
                    SelfTests.VerifyArmorPartsBndReadBack(vanLo, outLo, expectCollarSkin: true, expectedSkinName: $"FFXIV_{raceUpper}{eqUpper}_SHO_0", allowAddedClothNodes: allowAddedClothNodes);
                    if (allowAddedClothNodes)
                    {
                        SelfTests.VerifyHavokClothReadBack(outHi, expectedMinClothDatas: 1, expectedMinCollidables: 5);
                        SelfTests.VerifyHavokClothReadBack(outLo, expectedMinClothDatas: 1, expectedMinCollidables: 5);
                    }
                    Console.WriteLine($"[OK] Legs lg_m_1360 ({equipId} {race} dwn+sho, cloth={clothMode}) -> {outHi} ({new FileInfo(outHi).Length} B)");
                }

                // 4. Dual-Gender Type B (`c0201` + `fc_f_0000`) verification in temp sandbox (or output if genderMode == 3)
                if (verifyDualGenderSandbox || genderMode == 3)
                {
                    RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/c0201{equipId}_top.mdl", "--imc", imcPath, "--imc-part", "1", "--variant", "1", "--out-dir", tempStage, "--prefix", "top_f");
                    RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/c0201{equipId}_glv.mdl", "--imc", imcPath, "--imc-part", "2", "--variant", "1", "--keep-skin-meshes", "--skin-rgb", skinRgbArg, "--out-dir", tempStage, "--prefix", "glv_f");
                    RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/c0201{equipId}_dwn.mdl", "--imc", imcPath, "--imc-part", "3", "--variant", "1", "--keep-skin-meshes", "--skin-rgb", skinRgbArg, "--out-dir", tempStage, "--prefix", "dwn_f");
                    RunMdlReader(repoRoot, "--mdl", $"chara/equipment/{equipId}/model/c0201{equipId}_sho.mdl", "--imc", imcPath, "--imc-part", "4", "--variant", "1", "--keep-skin-meshes", "--skin-rgb", skinRgbArg, "--out-dir", tempStage, "--prefix", "sho_f");

                    BinderInput vanFcF = ReadPart("fc_f_0000.partsbnd.dcx");
                    BinderInput vanBdF = ReadPart("bd_f_0000.partsbnd.dcx");
                    BinderInput vanAmF = ReadPart("am_f_0000.partsbnd.dcx");
                    BinderInput vanLgF = ReadPart("lg_f_0000.partsbnd.dcx");
                    string tmpBdF = Path.Combine(tempStage, "bd_f_sandbox.partsbnd.dcx");
                    string tmpAmF = Path.Combine(tempStage, "am_f_sandbox.partsbnd.dcx");
                    string tmpLgF = Path.Combine(tempStage, "lg_f_sandbox.partsbnd.dcx");

                    FlverBuilder.BuildSlotArmorPartsBnd([new(Path.Combine(tempStage, "top_f_manifest.json"), $"FFXIV_C0201{eqUpper}_TOP")], ArmorSlot.Body, vanBdF, null, vanFcF, tmpBdF, null, isFemale: true, skinCustomizeRgb: skinRgb);
                    FlverBuilder.BuildSlotArmorPartsBnd([new(Path.Combine(tempStage, "glv_f_manifest.json"), $"FFXIV_C0201{eqUpper}_GLV")], ArmorSlot.Arms, vanAmF, null, vanFcF, tmpAmF, null, isFemale: true, skinCustomizeRgb: skinRgb);
                    FlverBuilder.BuildSlotArmorPartsBnd(
                        [new(Path.Combine(tempStage, "dwn_f_manifest.json"), $"FFXIV_C0201{eqUpper}_DWN"), new(Path.Combine(tempStage, "sho_f_manifest.json"), $"FFXIV_C0201{eqUpper}_SHO")],
                        ArmorSlot.Legs, vanLgF, null, vanFcF, tmpLgF, null, isFemale: true, skinCustomizeRgb: skinRgb);

                    SelfTests.VerifyArmorPartsBndReadBack(vanBdF, tmpBdF, expectCollarSkin: true, expectedSkinName: "Skin_Collar");
                    SelfTests.VerifyArmorPartsBndReadBack(vanAmF, tmpAmF, expectCollarSkin: true, expectedSkinName: $"FFXIV_C0201{eqUpper}_GLV_1");
                    SelfTests.VerifyArmorPartsBndReadBack(vanLgF, tmpLgF, expectCollarSkin: true, expectedSkinName: $"FFXIV_C0201{eqUpper}_SHO_0");
                    Console.WriteLine($"[PASS] Dual-gender Type B ({equipId} c0201 top+glv+dwn+sho + fc_f_0000) full-set pipeline verified.");
                }
            }
            finally
            {
                if (Directory.Exists(tempStage))
                    Directory.Delete(tempStage, recursive: true);
            }
        }

        void RunBuildStrikingDummy(
            string repoRoot,
            string dummyStyle = "oriental",
            string targetChr = "c4351", string? output = null)
        {
            var source = RequireArchive();
            BinderInput vanChr = source.ReadRequiredFile($"/chr/{targetChr}.chrbnd.dcx");
            BinderInput vanHighTex = source.ReadRequiredFile($"/chr/{targetChr}_h.texbnd.dcx");
            BinderInput? vanLowTex = source.TryReadFile($"/chr/{targetChr}_l.texbnd.dcx", out var low) ? (BinderInput)low : null;

            string mdlSqPath = dummyStyle.ToLowerInvariant() switch
            {
                "classic" => "bgcommon/hou/outdoor/general/0044/bgparts/gar_b0_m0044.mdl",
                _ => "bgcommon/hou/outdoor/general/0086/bgparts/gar_b0_m0086.mdl", // 东方木人 (Oriental Striking Dummy)
            };

            string outChrDir = output ?? Path.Combine(repoRoot, @"mod-assets\chr");
            string outChr = Path.Combine(outChrDir, $"{targetChr}.chrbnd.dcx");
            string outHighTex = Path.Combine(outChrDir, $"{targetChr}_h.texbnd.dcx");
            string? outLowTex = vanLowTex != null ? Path.Combine(outChrDir, $"{targetChr}_l.texbnd.dcx") : null;

            string tempStage = Path.Combine(Path.GetTempPath(), $"w08b_dummy_{Guid.NewGuid():N}");
            Directory.CreateDirectory(tempStage);
            try
            {
                RunMdlReader(repoRoot,
                    "--mdl", mdlSqPath,
                    "--variant", "1",
                    "--out-dir", tempStage,
                    "--prefix", "dummy");

                DummyChrBuilder.BuildStrikingDummyChr(
                    Path.Combine(tempStage, "dummy_manifest.json"),
                    vanChr,
                    vanHighTex,
                    vanLowTex,
                    outChr,
                    outHighTex,
                    outLowTex,
                    chrId: targetChr);

                SelfTests.VerifyDummyChrReadBack(vanChr, outChr, outHighTex, outLowTex);
                Console.WriteLine($"[OK] Striking Dummy ({dummyStyle} -> {targetChr}) written to {outChr} ({new FileInfo(outChr).Length} B) + _h/_l.texbnd.dcx");
            }
            finally
            {
                if (Directory.Exists(tempStage))
                    Directory.Delete(tempStage, recursive: true);
            }
        }

        int RunCleanBuild(string ffxiv, string output, string rigDir)
        {
            if (!File.Exists(Path.Combine(rigDir, "dummy.tsv")))
                throw new FileNotFoundException("The codex requires --rig-dir with the cleanroom rig dummy.tsv.");
            output = Path.GetFullPath(output);
            if (!Directory.Exists(output) || Directory.EnumerateFileSystemEntries(output).Any())
                throw new IOException($"Provide an existing empty output directory: {output}");
            string parts = Directory.CreateDirectory(Path.Combine(output, "parts")).FullName;
            string chr = Directory.CreateDirectory(Path.Combine(output, "chr")).FullName;
            string scratch = NewStage();
            int failures = 0;
            void Build(string label, Action job)
            {
                var timer = Stopwatch.StartNew();
                try
                {
                    job();
                    Console.WriteLine($"[PASS] {label} ({timer.Elapsed.TotalSeconds:F1}s)");
                }
                catch (Exception ex)
                {
                    Interlocked.Increment(ref failures);
                    Console.Error.WriteLine($"[FAIL] {label}: {ex}");
                }
            }

            try
            {
                // Red Mage attire reads the Samurai attire outputs. The other jobs use distinct outputs.
                Parallel.Invoke(new ParallelOptions { MaxDegreeOfParallelism = 4 },
                    () =>
                    {
                        Build("SAM attire", () => RunBuildSamuraiAttireSet(repoRoot, verifyDualGenderSandbox: false, output: parts));
                        Build("RDM attire", () => AppearanceAttireBuilder.Build(parts, parts, Path.Combine(scratch, "rdm-attire"), ReadPart("fc_m_0000.partsbnd.dcx"),
                            readerArgs => RunMdlReader(repoRoot, readerArgs)));
                    },
                    () => Build("Dark Knight", () =>
                        DarkKnightChaosBuilder.Build(Directory.CreateDirectory(Path.Combine(scratch, "chaos")).FullName,
                            parts, ffxiv, Path.Combine(RequireArchive().GameDir, "regulation.bin"),
                            readerArgs => RunMdlReader(repoRoot, readerArgs), (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo))),
                    () => Build("Seraphism", () =>
                        SeraphismAttireBuilder.Build(Directory.CreateDirectory(Path.Combine(scratch, "seraphism")).FullName,
                            parts, ffxiv, readerArgs => RunMdlReader(repoRoot, readerArgs), (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo))),
                    () => Build("Education", () =>
                        ScholarEducationBuilder.BuildParts(Directory.CreateDirectory(Path.Combine(scratch, "education")).FullName,
                            parts, ffxiv, readerArgs => RunMdlReader(repoRoot, readerArgs), (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo))),
                    () => Build("SAM weapon", () =>
                    {
                        RunBuildKatana(repoRoot, output: parts);
                        foreach (string lod in new[] { "", "_l" })
                            W14aPartsReadback.Rename(Path.Combine(parts, $"wp_a_0550{lod}.partsbnd.dcx"),
                                Path.Combine(parts, $"wp_a_9550{lod}.partsbnd.dcx"), "WP_A_0550", "WP_A_9550");
                    }),
                    () => Build("RDM weapon", () =>
                    {
                        string rapier = Directory.CreateDirectory(Path.Combine(scratch, "rapier")).FullName;
                        RunBuildW09aRapier(repoRoot, rapier, rapier);
                        string mdl = Path.Combine(rapier, "crystal.mdl");
                        RunMdlReader(repoRoot, "--extract", $"chara/weapon/w2351/obj/body/b0001/model/w2351b0001.mdl={mdl}");
                        foreach (string lod in new[] { "", "_l" })
                        {
                            string patched = Path.Combine(rapier, $"patched{lod}.dcx");
                            W09bCrystalBindPoints.Patch(mdl, Path.Combine(rapier, $"wp_a_0250{lod}.partsbnd.dcx"), patched);
                            W14aPartsReadback.Rename(patched, Path.Combine(parts, $"wp_a_9250{lod}.partsbnd.dcx"),
                                "WP_A_0250", "WP_A_9250");
                        }
                    }),
                    () => Build("Codex", () =>
                    {
                        string helper = Path.Combine(Path.GetDirectoryName(FindAssetExtract())!, "era-asset-extract.exe");
                        string pose = Path.Combine(scratch, "codex-pose.json");
                        var codexCommand = new ProcessStartInfo(helper) { UseShellExecute = false };
                        foreach (string arg in new[] { "codex", ffxiv, pose, Path.Combine(rigDir, "dummy.tsv") })
                            codexCommand.ArgumentList.Add(arg);
                        using var process = Process.Start(codexCommand) ?? throw new IOException($"Could not start {helper}");
                        process.WaitForExit();
                        if (process.ExitCode != 0)
                            throw new IOException($"Codex pose extraction exited {process.ExitCode}.");
                        RunBuildW12aCodex(repoRoot, Directory.CreateDirectory(Path.Combine(scratch, "codex")).FullName, pose, parts);
                    }),
                    () => Build("Dummy", () => RunBuildStrikingDummy(repoRoot, output: chr)));
                // Education verifies the 9380 face and neck against the completed 9399 robes.
                if (failures == 0)
                    Build("Education readback", () => ScholarEducationReadback.Verify(parts, parts));
            }
            finally
            {
                Directory.Delete(scratch, recursive: true);
            }
            return failures == 0 ? 0 : 1;
        }

        static string NewStage() => Directory.CreateTempSubdirectory("era-parts-").FullName;

        static void WithStage(Action<string> build)
        {
            string stage = NewStage();
            try
            {
                build(stage);
            }
            finally
            {
                Directory.Delete(stage, recursive: true);
            }
        }

        // Parse optional CLI flags
        string cmd = args.Length > 0 ? args[0] : "";
        string equipOpt = "e0377";
        string bodyTypeOpt = "a";
        int genderModeOpt = 4;
        string bladeOpt = "w2201:b0012";
        string sayaOpt = "w2254:b0001";
        string clothModeOpt = "donor"; // Safe default (2-round fuse fallback): uses battle-tested vanilla donor Havok bone-cloth (`--cloth-mode havok` keeps experimental custom hclSimClothData opt-in)
        string dummyStyleOpt = "oriental";
        string dummyChrOpt = "c4351";
        bool wolHeadOpt = true;
        (byte R, byte G, byte B)? skinRgbOpt = null;
        for (int i = 1; i + 1 < args.Length; i++)
        {
            switch (args[i])
            {
                case "--equip": equipOpt = args[++i]; break;
                case "--body-type": bodyTypeOpt = args[++i]; break;
                case "--gender-mode": genderModeOpt = int.Parse(args[++i]); break;
                case "--blade": bladeOpt = args[++i]; break;
                case "--saya": sayaOpt = args[++i]; break;
                case "--cloth-mode": clothModeOpt = args[++i]; break;
                case "--dummy": dummyStyleOpt = args[++i]; break;
                case "--chr": dummyChrOpt = args[++i]; break;
                case "--wol-head": wolHeadOpt = !args[++i].Equals("off", StringComparison.OrdinalIgnoreCase); break;
                case "--skin-rgb":
                {
                    var sp = args[++i].Split(',');
                    if (sp.Length == 3)
                        skinRgbOpt = (byte.Parse(sp[0].Trim()), byte.Parse(sp[1].Trim()), byte.Parse(sp[2].Trim()));
                    break;
                }
            }
        }

        switch (cmd)
        {
            case "build-w14a-parts" when args.Length == 6 && args[4] == "--rig-dir":
                return RunCleanBuild(Path.GetFullPath(args[2]), args[3], Path.GetFullPath(args[5]));
            case "verify-w14a-parts" when args.Length == 4:
                ErGameArchiveSource.EnsureOodleLoaded(args[1]);
                return W14aPartsReadback.Compare(Path.Combine(repoRoot, "profiles", "v2.3.1-local.sha256.txt"), args[2], args[3]);
            case "inspect-w13a-greatsword" when args.Length == 2:
                GreatswordBuilder.InspectAttachments(Path.GetFullPath(args[1], repoRoot));
                return 0;
            case "build-w13a-greatsword" when args.Length == 5:
                GreatswordBuilder.Build(
                    Path.GetFullPath(args[1], repoRoot), Path.GetFullPath(args[2], repoRoot),
                    Path.GetFullPath(args[3], repoRoot), Path.GetFullPath(args[4], repoRoot),
                    (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo));
                return 0;
            case "--self-test":
                SelfTests.RunGateASelfTests(repoRoot);
                SelfTests.RunGateBSelfTests(repoRoot);
                SelfTests.RunW08bFullAttireSelfTests(repoRoot);
                SelfTests.RunW08bHavokClothSelfTests(repoRoot);
                SeraphismAttireBuilder.VerifyLocal(repoRoot);
                SelfTests.RunScholarEducationSelfTests(repoRoot);
                DarkKnightChaosReadback.VerifyLocal(repoRoot);
                return 0;
            case "inspect-cloth":
                ClothInspector.InspectAllVanillaDonors(repoRoot);
                return 0;
            case "inspect-cloth-deep":
                ClothInspector.InspectClothDeep(repoRoot);
                ClothInspector.InspectMatbins(repoRoot);
                return 0;
            case "inspect-chr":
                ClothInspector.InspectVanillaChrs(repoRoot);
                return 0;
            case "build-katana":
                SelfTests.RunGateASelfTests(repoRoot);
                RunBuildKatana(repoRoot, bladeOpt, sayaOpt);
                return 0;
            case "build-w09a-rapier" when args.Length == 3:
                RunBuildW09aRapier(repoRoot, Path.GetFullPath(args[1]), Path.GetFullPath(args[2]));
                return 0;
            case "build-w12a-codex" when args.Length == 4:
                RunBuildW12aCodex(repoRoot, Path.GetFullPath(args[1]), Path.GetFullPath(args[2]), Path.GetFullPath(args[3]));
                return 0;
            case "rebuild-w12c-codex" when args.Length == 3:
                W12aCodexBuilder.RebuildLocalAttachments(Path.GetFullPath(args[1]), Path.GetFullPath(args[2]));
                return 0;
            case "rebuild-w12c-codex" when args.Length == 1:
                W12aCodexBuilder.RebuildLocalAttachmentsInPlace(Path.Combine(repoRoot, "mod-assets", "parts"));
                return 0;
            case "inspect-seal-absorp":
                W12aCodexBuilder.InspectSealAbsorp(Path.Combine(RequireArchive().GameDir, "regulation.bin"));
                return 0;
            case "build-appearance-attire" when args.Length == 1:
                string appearanceStage = Path.Combine(repoRoot, "mod-assets", "M9-appearance-attire-staging");
                WithStage(stage => AppearanceAttireBuilder.Build(Path.Combine(repoRoot, "mod-assets", "parts"),
                    Path.Combine(appearanceStage, "parts"), stage,
                    ReadPart("fc_m_0000.partsbnd.dcx"), readerArgs => RunMdlReader(repoRoot, readerArgs), appearanceStage));
                return 0;
            case "build-w12c-seraphism" when args.Length == 2:
                W12cR2Parts.BuildAndPublish(Path.Combine(repoRoot, "mod-assets", "parts"), SeraphismAttireBuilder.OutputNames(),
                    stage => SeraphismAttireBuilder.Build(stage, stage, args[1],
                    readerArgs => RunMdlReader(repoRoot, readerArgs),
                    (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo)));
                return 0;
            case "verify-w12c-seraphism" when args.Length == 1:
                SeraphismAttireBuilder.VerifyLocal(repoRoot, required: true);
                return 0;
            case "build-w12d-education" when args.Length == 2:
                string educationParts = Path.Combine(repoRoot, "mod-assets", "parts");
                W12cR2Parts.BuildAndPublish(educationParts, ScholarEducationBuilder.Names(),
                    stage => ScholarEducationBuilder.Build(stage, stage, args[1],
                    readerArgs => RunMdlReader(repoRoot, readerArgs),
                    (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo), educationParts), overwrite: false);
                return 0;
            case "verify-w12d-education" when args.Length == 1:
                ScholarEducationReadback.VerifyLocal(repoRoot, required: true);
                return 0;
            case "verify-w12d-education" when args.Length == 2:
                ScholarEducationReadback.Verify(Path.Combine(repoRoot, "mod-assets", "parts"), Path.GetFullPath(args[1], repoRoot));
                return 0;
            case "build-w13c-darkknight" when args.Length is 2 or 3:
                W12cR2Parts.BuildAndPublish(Path.Combine(repoRoot, "mod-assets", "parts"), DarkKnightChaosBuilder.AllNames(),
                    stage => DarkKnightChaosBuilder.Build(stage, stage,
                    args[1],
                    args.Length == 3 ? Path.GetFullPath(args[2], repoRoot) : Path.Combine(RequireArchive().GameDir, "regulation.bin"),
                    readerArgs => RunMdlReader(repoRoot, readerArgs),
                    (hi, lo) => ReadVanillaPartsBndPairReadOnly(hi, lo)));
                return 0;
            case "verify-w13c-darkknight" when args.Length == 1:
                DarkKnightChaosReadback.VerifyLocal(repoRoot, required: true);
                return 0;
            case "verify-w13c-darkknight" when args.Length == 2:
                DarkKnightChaosReadback.Verify(Path.GetFullPath(args[1], repoRoot));
                return 0;
            case "patch-crystal-bind-points" when args.Length == 4:
                W09bCrystalBindPoints.Patch(args[1], args[2], args[3]);
                return 0;
            case "build-haori":
            case "build-samurai-set":
                SelfTests.RunGateBSelfTests(repoRoot);
                SelfTests.RunW08bFullAttireSelfTests(repoRoot);
                SelfTests.RunW08bHavokClothSelfTests(repoRoot);
                RunBuildSamuraiAttireSet(repoRoot, equipOpt, bodyTypeOpt, genderModeOpt, clothMode: clothModeOpt, skinRgbOverride: skinRgbOpt, bindStormbloodWolHead: wolHeadOpt);
                return 0;
            case "build-dummy":
                RunBuildStrikingDummy(repoRoot, dummyStyleOpt, dummyChrOpt);
                return 0;
            case "build-all":
                SelfTests.RunGateASelfTests(repoRoot);
                SelfTests.RunGateBSelfTests(repoRoot);
                SelfTests.RunW08bFullAttireSelfTests(repoRoot);
                SelfTests.RunW08bHavokClothSelfTests(repoRoot);
                RunBuildKatana(repoRoot, bladeOpt, sayaOpt);
                RunBuildSamuraiAttireSet(repoRoot, equipOpt, bodyTypeOpt, genderModeOpt, clothMode: clothModeOpt, skinRgbOverride: skinRgbOpt, bindStormbloodWolHead: wolHeadOpt);
                RunBuildStrikingDummy(repoRoot, dummyStyleOpt, dummyChrOpt);
                return 0;
            default:
                Console.WriteLine("       parts-converter build-w14a-parts <er-game> <ffxiv-root> <empty-output> --rig-dir <rig-dir> | verify-w14a-parts <er-game> <reference-assets> <generated-assets>");
                Console.WriteLine("Usage: parts-converter --self-test | build-katana | build-samurai-set [--equip e0377|e0785] [--body-type a|b|auto] [--gender-mode 4|3] [--cloth-mode havok|donor|off] | build-dummy [--dummy oriental|classic] [--chr c4351] | build-all");
                Console.WriteLine("       parts-converter build-w12c-seraphism <ffxiv-root> | verify-w12c-seraphism | rebuild-w12c-codex [<source-parts> <output-parts>]");
                Console.WriteLine("       parts-converter build-w12d-education <ffxiv-root> | verify-w12d-education [parts-directory]");
                return 1;
        }
    }
}
