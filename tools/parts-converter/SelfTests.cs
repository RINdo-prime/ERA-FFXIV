using System.Buffers.Binary;
using System.Numerics;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

namespace PartsConverter;

public static class SelfTests
{
    private static void Assert(bool cond, string msg)
    {
        if (!cond) throw new InvalidOperationException($"[SELF-TEST FAIL] {msg}");
    }

    internal static void RunScholarEducationSelfTests(string repoRoot) =>
        ScholarEducationReadback.VerifyLocal(repoRoot, required: Environment.GetEnvironmentVariable("ERA_REQUIRE_LOCAL_ASSETS") == "1");

    public static void RunGateASelfTests(string repoRoot)
    {
        Console.WriteLine("=== Running W04c Gate a Self-Tests ===");

        // 1. BC7 Mode 6 round-trip accuracy test on normal+smoothness+AO block
        byte[] srcRgba = new byte[16 * 4];
        for (int i = 0; i < 16; i++)
        {
            srcRgba[i * 4 + 0] = (byte)(120 + i);       // Nx
            srcRgba[i * 4 + 1] = (byte)(135 - i);       // Ny
            srcRgba[i * 4 + 2] = (byte)(180 + i * 2);   // Smoothness
            srcRgba[i * 4 + 3] = (byte)(200 + i * 3);   // AO
        }
        var (nDds, nMips, nFmt) = DdsEncoder.EncodeNormalBc7Dds(srcRgba, 4, 4);
        Assert(nFmt == DdsEncoder.TpfFormatBc7Unorm, $"expected TPF format 0x6A, got 0x{nFmt:X2}");
        Assert(nMips == 3, $"4x4 mip chain should have 3 levels (4x4,2x2,1x1), got {nMips}");
        Assert(nDds.Length == 148 + 16 * 3, $"unexpected DX10 BC7 DDS length {nDds.Length}");
        uint dxgiFmt = BinaryPrimitives.ReadUInt32LittleEndian(nDds.AsSpan(128, 4));
        Assert(dxgiFmt == 98u, $"expected DXGI_FORMAT_BC7_UNORM (98), got {dxgiFmt}");

        Span<byte> decRgba = stackalloc byte[64];
        DdsEncoder.DecodeBc7Mode6Block(nDds.AsSpan(148, 16), decRgba);
        Span<byte> decAllModes = stackalloc byte[64];
        DdsEncoder.DecodeBc7Block(nDds.AsSpan(148, 16), decAllModes);
        for (int i = 0; i < 64; i++)
        {
            int err = Math.Abs(srcRgba[i] - decRgba[i]);
            Assert(err <= 3, $"BC7 Mode 6 channel error too large at byte {i}: src={srcRgba[i]} dec={decRgba[i]}");
            Assert(decRgba[i] == decAllModes[i], $"DecodeBc7Block Mode 6 mismatch at byte {i}");
        }
        // Also verify BC7 Mode 1 (prefix 0x02, 2-subset opaque, used in FG_A_XXXX_a) expands alpha to 255!
        Span<byte> blkMode1 = stackalloc byte[16];
        blkMode1.Clear();
        blkMode1[0] = 0x02;
        DdsEncoder.DecodeBc7Block(blkMode1, decAllModes);
        Assert(decAllModes[3] == 255 && decAllModes[63] == 255, "BC7 Mode 1 must expand opaque alpha to 255");

        // 2. BC1_UNORM_SRGB (DX10 dxgi=72) Albedo (opaque 0x00 + 1-bit alpha 0x01) & BC4 Metallic header + size tests
        var (aDdsOpaque, aMips, aFmt) = DdsEncoder.EncodeAlbedoDds(srcRgba, 4, 4, alphaCutout: false);
        Assert(aFmt == DdsEncoder.TpfFormatDxt1 && aMips == 3 && aDdsOpaque.Length == 148 + 8 * 3, "BC1_UNORM_SRGB opaque DDS layout mismatch");
        Assert(BinaryPrimitives.ReadUInt32LittleEndian(aDdsOpaque.AsSpan(128, 4)) == 72u, "opaque albedo must use DXGI_FORMAT_BC1_UNORM_SRGB (72)");

        byte[] cutRgba = (byte[])srcRgba.Clone();
        cutRgba[0 * 4 + 3] = 0; // pixel 0 transparent
        var (aDdsCut, _, aFmtCut) = DdsEncoder.EncodeAlbedoDds(cutRgba, 4, 4, alphaCutout: true);
        Assert(aFmtCut == DdsEncoder.TpfFormatDxt1Alpha && aDdsCut.Length == 148 + 8 * 3, "BC1_UNORM_SRGB 1-bit alpha DDS layout mismatch");
        Assert(BinaryPrimitives.ReadUInt32LittleEndian(aDdsCut.AsSpan(128, 4)) == 72u, "cutout albedo must use DXGI_FORMAT_BC1_UNORM_SRGB (72)");
        ushort bc1C0 = BinaryPrimitives.ReadUInt16LittleEndian(aDdsCut.AsSpan(148, 2));
        ushort bc1C1 = BinaryPrimitives.ReadUInt16LittleEndian(aDdsCut.AsSpan(150, 2));
        uint bc1Idx = BinaryPrimitives.ReadUInt32LittleEndian(aDdsCut.AsSpan(152, 4));
        Assert(bc1C0 <= bc1C1, $"BC1 1-bit alpha block must have c0 <= c1, got {bc1C0} > {bc1C1}");
        Assert((bc1Idx & 3u) == 3u, $"transparent pixel 0 must map to BC1 alpha index 3, got {bc1Idx & 3u}");

        byte[] srcR8 = Enumerable.Range(0, 16).Select(i => (byte)(i * 17)).ToArray();
        var (mDds, mMips, mFmt) = DdsEncoder.EncodeMetallicBc4Dds(srcR8, 4, 4);
        Assert(mFmt == DdsEncoder.TpfFormatBc4Unorm && mMips == 3 && mDds.Length == 148 + 8 * 3, "BC4 DDS layout mismatch");

        // 2b. ER analytical tangent basis test: Tangent.XYZ == +dP/dv and Tangent.W == sign((N x T).dP/du)
        Vector3[] tPos = [new(0, 0, 0), new(1, 0, 0), new(0, 1, 0)];
        Vector3[] tNrm = [Vector3.UnitZ, Vector3.UnitZ, Vector3.UnitZ];
        Vector2[] tUv = [new(0, 0), new(1, 0), new(0, 1)];
        var tans = FlverBuilder.ComputeErAnalyticalTangents(tPos, tNrm, tUv, [0, 1, 2]);
        Assert(Vector3.Dot(new Vector3(tans[0].X, tans[0].Y, tans[0].Z), Vector3.UnitY) > 0.99f, $"ER tangent must align with +dP/dv (+Y), got {tans[0]}");
        // (UnitZ x UnitY) . UnitX = (-UnitX) . UnitX = -1
        Assert(tans[0].W < 0f, $"ER tangent handedness must match sign((N x T).dP/du) = -1, got {tans[0].W}");

        // 3. Weapon coordinate handedness & LH triangle winding invariant:
        // FFXIV RH triangle with dot((p1-p0)x(p2-p0), n0) > 0 MUST map under M_wep = diag(1,-1,1)
        // to ER LH triangle with dot((p1'-p0')x(p2'-p0'), n0') < 0 without index reversal!
        var p0 = new Vector3(-0.02f, 0.60f, 0.00f);
        var p1 = new Vector3(0.01f, 0.60f, 0.004f);
        var p2 = new Vector3(0.00f, 0.65f, 0.002f);
        var n0 = Vector3.Normalize(Vector3.Cross(p1 - p0, p2 - p0));
        Assert(Vector3.Dot(Vector3.Cross(p1 - p0, p2 - p0), n0) > 0f, "FFXIV source must be RH CCW");

        var ep0 = FlverBuilder.TransformWeaponPosition(p0, 1.05f);
        var ep1 = FlverBuilder.TransformWeaponPosition(p1, 1.05f);
        var ep2 = FlverBuilder.TransformWeaponPosition(p2, 1.05f);
        var en0 = FlverBuilder.TransformWeaponDirection(n0);
        float erDot = Vector3.Dot(Vector3.Cross(ep1 - ep0, ep2 - ep0), en0);
        Assert(erDot < 0f, $"ER LH front-facing triangle must have negative RH cross dot, got {erDot}");
        Assert(ep0.Y < -0.60f && ep0.X < 0f, "Katana tip must point to -Y and sharp Ha edge must stay at -X");

        Console.WriteLine("[PASS] All Gate a unit assertions passed.");
    }

    public static void VerifyWeaponPartsBndReadBack(BinderInput vanillaPartsBndPath, string generatedPartsBndPath,
        int expectedPrimaryVertices = 624, int expectedSecondaryVertices = 656)
    {
        var vanBnd = vanillaPartsBndPath.Read();
        var genBnd = BND4.Read(generatedPartsBndPath);

        var vanFlv = FLVER2.Read(vanBnd.Files.First(f => f.ID == 200).Bytes);
        var genFlv = FLVER2.Read(genBnd.Files.First(f => f.ID == 200).Bytes);
        var genSayaFlv = FLVER2.Read(genBnd.Files.First(f => f.ID == 201).Bytes);
        var genTpf = TPF.Read(genBnd.Files.First(f => f.ID == 100).Bytes);

        Assert(genFlv.Header.Version == 0x2001A, $"expected FLVER ver 0x2001A, got 0x{genFlv.Header.Version:X}");
        Assert(genFlv.Nodes.Count == vanFlv.Nodes.Count, $"weapon node count changed: {genFlv.Nodes.Count} != {vanFlv.Nodes.Count}");
        Assert(genFlv.Dummies.Count == vanFlv.Dummies.Count, $"Dummy Poly count changed: {genFlv.Dummies.Count} != {vanFlv.Dummies.Count}");

        for (int i = 0; i < vanFlv.Dummies.Count; i++)
        {
            Assert(genFlv.Dummies[i].ReferenceID == vanFlv.Dummies[i].ReferenceID, $"Dummy[{i}] RefID mismatch");
            Assert(Vector3.Distance(genFlv.Dummies[i].Position, vanFlv.Dummies[i].Position) < 1e-6f, $"Dummy[{i}] Position drifted");
        }
        Assert(genFlv.Meshes.Count >= 1 && genFlv.Meshes[0].Vertices.Count == expectedPrimaryVertices, $"unexpected primary vertex count {genFlv.Meshes[0].Vertices.Count}");
        Assert(MathF.Abs(genFlv.Meshes[0].Vertices[0].Normal.Length() - 1f) < 0.03f, "read-back weapon normal not unit length");
        Assert(genSayaFlv.Meshes.Count >= 1 && genSayaFlv.Meshes[0].Vertices.Count == expectedSecondaryVertices, $"unexpected secondary vertex count {genSayaFlv.Meshes[0].Vertices.Count}");
        Assert(genTpf.Textures.Count == 6, $"expected 6 TPF textures (blade a/m/n + saya a/m/n), got {genTpf.Textures.Count}");

        Console.WriteLine($"[PASS] SoulsFormats read-back verified '{Path.GetFileName(generatedPartsBndPath)}': {genFlv.Nodes.Count} nodes, {genFlv.Dummies.Count} DummyPolys intact, {genTpf.Textures.Count} TPF textures.");
    }

    public static void RunGateBSelfTests(string repoRoot)
    {
        Console.WriteLine("=== Running W04c Gate b Self-Tests ===");
        string bdVanPath = Path.Combine(repoRoot, @"backups\W04c-before\vanilla-parts\parts\bd_m_1361.partsbnd.dcx");
        var bdBnd = BND4.Read(bdVanPath);
        var bdFlv = FLVER2.Read(bdBnd.Files.First(f => f.ID == 200).Bytes);

        // 1. Test 8-bone -> 4-bone collapse, skirt Pelvis/Thigh split, and exact 255 sum quantization
        string[] ffBones =
        [
            "j_sebo_c", "j_sako_l", "j_ude_a_l", "n_hkata_l",
            "j_ex_top_a_l", "j_sk_f_b_l", "j_sk_b_c_r", "n_hte_r"
        ];
        ushort[] idx8 = [0, 1, 2, 3, 4, 5, 6, 7];
        float[] wgt8 = [0.30f, 0.22f, 0.18f, 0.10f, 0.08f, 0.05f, 0.04f, 0.03f];

        var q = BoneMapper.MapAndQuantizeVertexWeights(ffBones, idx8, wgt8, bdFlv.Nodes);
        Assert(q.WeightSum == 255, $"quantized weights must sum to 255, got {q.WeightSum}");
        int[] qIdx = [q.Index0, q.Index1, q.Index2, q.Index3];
        byte[] qWgt = [q.Weight0, q.Weight1, q.Weight2, q.Weight3];
        for (int k = 0; k < 4; k++)
        {
            Assert(qIdx[k] >= 0 && qIdx[k] < bdFlv.Nodes.Count, $"bone index {qIdx[k]} out of bounds");
            string bName = bdFlv.Nodes[qIdx[k]].Name;
            Assert(!bdFlv.Nodes[qIdx[k]].Flags.HasFlag(FLVER.Node.NodeFlags.Disabled), $"mapped onto disabled bone '{bName}'");
            if (qWgt[k] == 0) Assert(qIdx[k] == 0, "zero-weight slot should have bone index 0");
        }

        // 1b. Verify hanging sleeve bones (`j_ex_top_a_l` / `j_ex_top_b_l`) NEVER pin to Spine2; they follow L_Forearm + live sleeve cloth!
        string[] exBones = ["j_ex_top_a_l", "j_ex_top_b_l"];
        var qExA = BoneMapper.MapAndQuantizeVertexWeights(exBones, [0], [1.0f], bdFlv.Nodes, enableHavokCloth: true);
        string[] exANames = [bdFlv.Nodes[qExA.Index0].Name, bdFlv.Nodes[qExA.Index1].Name, bdFlv.Nodes[qExA.Index2].Name];
        Assert(!exANames.Contains("Spine2"), $"j_ex_top_a_l must NOT map to Spine2! got [{string.Join(",", exANames)}]");
        Assert(exANames.Contains("L_Forearm") && exANames.Contains("[cloth]BD_M_1360_BD_ShoulderArmorRope_004"),
            $"j_ex_top_a_l should bind L_Forearm + sleeve cloth bone, got [{string.Join(",", exANames)}]");
        Assert(BoneMapper.ComputeSleeveFlapFactor(new Vector3(0.10f, 1.30f, 0.10f)) == 0f, "torso must have 0 sleeve flap drape");
        Assert(BoneMapper.ComputeSleeveFlapFactor(new Vector3(0.48f, 1.05f, -0.26f)) > 0.5f, "trailing sleeve flap must have >0.5 drape factor");

        // 2. Test skirt bone Pelvis + Thigh + optional Havok Tasset split
        ushort[] skIdx = [5, 0, 0, 0, 0, 0, 0, 0];
        float[] skWgt = [1.0f, 0f, 0f, 0f, 0f, 0f, 0f, 0f];
        var qSkirt = BoneMapper.MapAndQuantizeVertexWeights(ffBones, skIdx, skWgt, bdFlv.Nodes);
        Assert(qSkirt.WeightSum == 255 && qSkirt.Weight0 > 0 && qSkirt.Weight1 > 0, "j_sk_f_b_l should split across Pelvis, L_Thigh, and Tasset");

        // 3. Test character LH reflection M_chr = diag(1, 1, -1) preserves ER front-facing winding (dot < 0)
        var cp0 = new Vector3(-0.10f, 1.30f, 0.15f);
        var cp1 = new Vector3(0.10f, 1.30f, 0.15f);
        var cp2 = new Vector3(0.00f, 1.40f, 0.14f);
        var cn0 = Vector3.Normalize(Vector3.Cross(cp1 - cp0, cp2 - cp0));
        var ep0 = BoneMapper.TransformArmorPosition(cp0, q, bdFlv.Nodes, isFemale: false);
        var ep1 = BoneMapper.TransformArmorPosition(cp1, q, bdFlv.Nodes, isFemale: false);
        var ep2 = BoneMapper.TransformArmorPosition(cp2, q, bdFlv.Nodes, isFemale: false);
        var en0 = BoneMapper.TransformArmorDirection(cn0);
        Assert(Vector3.Dot(Vector3.Cross(ep1 - ep0, ep2 - ep0), en0) < 0f, "Armor triangle must be front-facing in ER LH");

        Console.WriteLine("[PASS] All Gate b unit assertions passed.");
    }

    public static void VerifyArmorPartsBndReadBack(
        BinderInput vanillaPartsBndPath,
        string generatedPartsBndPath,
        bool expectCollarSkin,
        string expectedSkinName = "Skin_Collar",
        bool allowAddedClothNodes = false,
        string? expectedExtraSkinName = null)
    {
        var vanBnd = vanillaPartsBndPath.Read();
        var genBnd = BND4.Read(generatedPartsBndPath);

        var vanFlv = FLVER2.Read(vanBnd.Files.First(f => f.ID == 200).Bytes);
        var genFlv = FLVER2.Read(genBnd.Files.First(f => f.ID == 200).Bytes);
        var genTpf = TPF.Read(genBnd.Files.First(f => f.ID == 100).Bytes);

        // Verify pure bone-driven Havok cloth (_c.hkx + empty-entry CLM2 matched 1:1 to FLVER mesh count)
        var genClmEntry = genBnd.Files.FirstOrDefault(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase));
        var genHkxEntry = genBnd.Files.FirstOrDefault(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));
        string clothSummary = "0 cloth files";
        if (genClmEntry != null || genHkxEntry != null)
        {
            Assert(genClmEntry != null && genHkxEntry != null, "Havok cloth must keep BOTH .clm2 and _c.hkx together");
            var genClm = CLM2.Read(genClmEntry!.Bytes);
            Assert(genClm.Meshes.Count == genFlv.Meshes.Count, $"CLM2 mesh count ({genClm.Meshes.Count}) must equal FLVER mesh count ({genFlv.Meshes.Count})");
            Assert(genClm.Meshes.All(m => m.Entries.Count == 0), "CLM2 must contain 0 vertex-cloth entries (pure bone-driven _c.hkx only)");
            clothSummary = $"bone-driven Havok cloth (_c.hkx + {genClm.Meshes.Count}-mesh empty CLM2)";
        }

        Assert(genFlv.Header.Version == 0x2001A, $"expected FLVER ver 0x2001A, got 0x{genFlv.Header.Version:X}");
        if (!allowAddedClothNodes)
            Assert(genFlv.Nodes.Count == vanFlv.Nodes.Count, $"armor node count changed: {genFlv.Nodes.Count} != {vanFlv.Nodes.Count}");
        else
            Assert(genFlv.Nodes.Count >= vanFlv.Nodes.Count, $"armor node count shrunk: {genFlv.Nodes.Count} < {vanFlv.Nodes.Count}");
        Assert(genFlv.Dummies.Count == vanFlv.Dummies.Count, $"armor DummyPoly count changed");
        Assert(genTpf.Textures.Count >= 3 && (genTpf.Textures.Count % 3) == 0, $"expected multiple of 3 TPF textures (a/m/n), got {genTpf.Textures.Count}");
        Assert(BinaryPrimitives.ReadUInt32LittleEndian(genTpf.Textures[0].Bytes.AsSpan(128, 4)) == 72u, "armor albedo TPF must be DXGI_FORMAT_BC1_UNORM_SRGB (72)");

        if (expectCollarSkin)
        {
            Assert(genFlv.Materials.Any(m => m.Name == expectedSkinName), $"expected {expectedSkinName} submesh for seamless player skin");
        }
        if (expectedExtraSkinName != null)
        {
            int jawIdx = genFlv.Meshes.FindIndex(m => genFlv.Materials[m.MaterialIndex].Name == expectedExtraSkinName);
            Assert(jawIdx >= 0, $"expected {expectedExtraSkinName} submesh in '{Path.GetFileName(generatedPartsBndPath)}'");
            Assert(genFlv.Meshes[jawIdx].Vertices.Count >= 500, $"expected >=500 vertices in {expectedExtraSkinName}, got {genFlv.Meshes[jawIdx].Vertices.Count}");
        }
        foreach (var mat in genFlv.Materials)
        {
            Assert(
                !mat.MTD.Contains("FC_", StringComparison.OrdinalIgnoreCase) &&
                !mat.MTD.Contains("FG_", StringComparison.OrdinalIgnoreCase) &&
                !mat.MTD.Contains("ChrCustomize", StringComparison.OrdinalIgnoreCase),
                $"armor material '{mat.Name}' must NEVER use unbound face shader '{mat.MTD}' (causes silver-white chrome skin!)");
            Assert(mat.Textures.Count >= 3 && !string.IsNullOrWhiteSpace(mat.Textures[0].Path),
                $"armor material '{mat.Name}' missing explicit C[AMSN] texture paths");
        }

        foreach (var mesh in genFlv.Meshes)
        {
            Assert(mesh.UseBoneWeights && mesh.Vertices.Count > 0, "armor mesh must be skinned and non-empty");
            foreach (var v in mesh.Vertices)
            {
                Assert(float.IsFinite(v.Position.X) && float.IsFinite(v.Position.Y) && float.IsFinite(v.Position.Z), "NaN/Inf vertex");
                Assert(MathF.Abs(v.Normal.Length() - 1f) < 0.03f, $"read-back armor normal not unit length: {v.Normal}");
                float wSum = v.BoneWeights[0] + v.BoneWeights[1] + v.BoneWeights[2] + v.BoneWeights[3];
                Assert(MathF.Abs(wSum - 1.0f) < 0.015f, $"unnormalized FLVER vertex weight sum {wSum}");
                for (int k = 0; k < 4; k++)
                {
                    int bi = v.BoneIndices[k];
                    Assert(bi >= 0 && bi < genFlv.Nodes.Count, $"invalid bone index {bi}");
                }
            }
        }

        Console.WriteLine($"[PASS] SoulsFormats read-back verified '{Path.GetFileName(generatedPartsBndPath)}': {genFlv.Meshes.Count} meshes, {genFlv.Nodes.Count} bones, {genTpf.Textures.Count} texs, {clothSummary}, all weights normalized.");
    }

    /// Verify Stormblood 4.0 Samurai Warrior of Light head bundle merged into `hd_m_1360.partsbnd.dcx`
    /// (with Jingasa) or `hd_m_0000.partsbnd.dcx` (bare head, `expectedMetMatName == null`):
    /// Face (`c0101f0007`: skin + steel-blue iris + 3D brows/stubble) + Hair (`c0101h0149` alpha cutout)
    /// + `Skin_Neck` bridge only.
    public static void VerifyStormbloodWolHeadReadBack(string generatedPartsBndPath, string? expectedMetMatName)
    {
        var genBnd = BND4.Read(generatedPartsBndPath);
        var genFlv = FLVER2.Read(genBnd.Files.First(f => f.ID == 200).Bytes);

        var matNames = genFlv.Materials.Select(m => m.Name).ToList();
        if (expectedMetMatName != null)
            Assert(matNames.Contains(expectedMetMatName), $"missing Jingasa material '{expectedMetMatName}'");
        Assert(matNames.Contains("FFXIV_C0101F0007_FAC_0"), "missing WoL face skin material FFXIV_C0101F0007_FAC_0");
        Assert(matNames.Contains("FFXIV_C0101F0007_FAC_1"), "missing WoL iris material FFXIV_C0101F0007_FAC_1");
        Assert(matNames.Contains("FFXIV_C0101F0007_FAC_2"), "missing WoL brows/stubble material FFXIV_C0101F0007_FAC_2");
        Assert(matNames.Contains("FFXIV_C0101H0149_HIR"), "missing WoL swept-bangs hair material FFXIV_C0101H0149_HIR");
        Assert(!matNames.Contains("Skin_Neck") && !matNames.Contains("Skin_HeadBack") && !matNames.Contains("Skin_LowerJaw"),
            "bundled WoL head must NOT duplicate vanilla ER Skin_Neck / Skin_HeadBack / Skin_LowerJaw (native #04# stays visible!)");

        // Verify integrated face neck skirt extends smoothly down into native ER #04# (front <= 1.495m, nape <= 1.522m)
        var facMesh = genFlv.Meshes.First(m => genFlv.Materials[m.MaterialIndex].Name == "FFXIV_C0101F0007_FAC_0");
        float facMinY = facMesh.Vertices.Min(v => v.Position.Y);
        float napeMinY = facMesh.Vertices.Where(v => v.Position.Z > 0.045f).Min(v => v.Position.Y);
        Assert(facMinY <= 1.495f, $"WoL face neck skirt front minY={facMinY:F4}m did not tuck into native ER #04#!");
        Assert(napeMinY <= 1.522f, $"WoL face neck skirt nape minY={napeMinY:F4}m leaves a gap above native ER #04# (1.535m)!");

        var hairMat = genFlv.Materials.First(m => m.Name == "FFXIV_C0101H0149_HIR");
        Assert(hairMat.MTD.Equals(FlverBuilder.ErCamsnAlphaEdgeMtd, StringComparison.OrdinalIgnoreCase),
            $"WoL hair must use C[AMSN]_e.matxml alpha cutout, got '{hairMat.MTD}'");
        var browMat = genFlv.Materials.First(m => m.Name == "FFXIV_C0101F0007_FAC_2");
        Assert(browMat.MTD.Equals(FlverBuilder.ErCamsnAlphaEdgeMtd, StringComparison.OrdinalIgnoreCase),
            $"WoL brows/stubble must use C[AMSN]_e.matxml alpha cutout, got '{browMat.MTD}'");

        // Guard against empty-shell Disabled bones (vanilla hd_m_0000 has all 116 nodes Disabled!):
        // Head MUST be an active Bone node, and ZERO weighted vertices may bind to any Disabled node!
        int headNodeIdx = genFlv.Nodes.FindIndex(n =>
            n.Name.Equals("Head", StringComparison.OrdinalIgnoreCase) &&
            !n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled));
        Assert(headNodeIdx >= 0, $"'{Path.GetFileName(generatedPartsBndPath)}' lacks an active non-Disabled Head bone!");
        int headBoundVerts = 0;
        foreach (var mesh in genFlv.Meshes)
        {
            foreach (var v in mesh.Vertices)
            {
                for (int k = 0; k < 4; k++)
                {
                    if (v.BoneWeights[k] > 0.001f)
                    {
                        var node = genFlv.Nodes[v.BoneIndices[k]];
                        Assert(!node.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled),
                            $"vertex in '{Path.GetFileName(generatedPartsBndPath)}' bound to Disabled bone '{node.Name}' (index {v.BoneIndices[k]})!");
                        if (v.BoneIndices[k] == headNodeIdx) headBoundVerts++;
                    }
                }
            }
        }
        Assert(headBoundVerts >= 1000, $"expected >=1000 vertices bound to active Head bone, got {headBoundVerts}");

        if (expectedMetMatName != null)
        {
            // Verify zero hair crown pokethrough above ER-transformed Jingasa inner ceiling:
            // In ER space, Head bind delta shifts Y by -0.020m and Z by +0.010m -> `y_er <= 1.730 - 0.48 * r_head + 0.008`.
            int hairMeshIdx = genFlv.Meshes.FindIndex(m => genFlv.Materials[m.MaterialIndex].Name == "FFXIV_C0101H0149_HIR");
            Assert(hairMeshIdx >= 0, "hair mesh missing");
            int poked = 0;
            foreach (var v in genFlv.Meshes[hairMeshIdx].Vertices)
            {
                float dx = v.Position.X;
                float dz = v.Position.Z - 0.010f;
                float r = MathF.Sqrt(dx * dx + dz * dz);
                float yCap = 1.730f - 0.48f * r + 0.008f;
                if (v.Position.Y > yCap) poked++;
            }
            Assert(poked == 0, $"WoL hair has {poked} vertices poking above the Jingasa inner cone!");
            Console.WriteLine($"[PASS] Stormblood 4.0 WoL head verified in '{Path.GetFileName(generatedPartsBndPath)}': Jingasa + f0007(skin/iris/brows+stubble+neck-skirt) + h0149(alpha cutout, 0 crown clip), native ER #04# kept.");
        }
        else
        {
            Console.WriteLine($"[PASS] Stormblood 4.0 WoL bare head verified in '{Path.GetFileName(generatedPartsBndPath)}': f0007(skin/iris/brows+stubble+neck-skirt) + full unclipped h0149(alpha cutout), native ER #04# kept.");
        }
    }

    public static void VerifyNoFaceGenFilesModified(string modPartsDir)
    {
        if (!Directory.Exists(modPartsDir)) return;
        foreach (string f in Directory.GetFiles(modPartsDir))
        {
            string fn = Path.GetFileName(f);
            Assert(
                !fn.StartsWith("fg_", StringComparison.OrdinalIgnoreCase) &&
                !fn.StartsWith("fc_", StringComparison.OrdinalIgnoreCase),
                $"Red Line #8 violation: native FaceGen file '{fn}' must NEVER exist in {modPartsDir}!");
        }
    }

    public static void RunW08bFullAttireSelfTests(string repoRoot)
    {
        Console.WriteLine("=== Running W08b Gate a Full-Attire (Legs/Arms/Fingers/7.0) Self-Tests ===");
        string vanDir = Directory.Exists(Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\parts"))
            ? Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\parts")
            : Path.Combine(repoRoot, @"backups\W04c-before\vanilla-parts\parts");

        // 1. Lower-body leg & foot mapping (5-bone exact 1:1 `j_asi_a/b/c/d/e` -> Thigh/Knee/Calf/Foot/Toe0)
        string lgPath = Path.Combine(vanDir, "lg_m_1360.partsbnd.dcx");
        if (File.Exists(lgPath))
        {
            var lgFlv = FLVER2.Read(BND4.Read(lgPath).Files.First(f => f.ID == 200).Bytes);
            string[] legBones = ["j_asi_a_l", "j_asi_b_l", "j_asi_c_l", "j_asi_d_l", "j_asi_e_l", "j_asi_a_r", "j_asi_b_r", "j_asi_c_r", "j_asi_d_r", "j_asi_e_r"];
            string[] expectedEr = ["L_Thigh", "L_Knee", "L_Calf", "L_Foot", "L_Toe0", "R_Thigh", "R_Knee", "R_Calf", "R_Foot", "R_Toe0"];
            for (int i = 0; i < legBones.Length; i++)
            {
                var q = BoneMapper.MapAndQuantizeVertexWeights(legBones, [(ushort)i], [1.0f], lgFlv.Nodes, enableHavokCloth: false, slot: ArmorSlot.Legs);
                Assert(q.WeightSum == 255, $"leg bone {legBones[i]} weight sum != 255");
                Assert(lgFlv.Nodes[q.Index0].Name == expectedEr[i], $"expected {legBones[i]} -> {expectedEr[i]}, got {lgFlv.Nodes[q.Index0].Name}");
            }
        }

        // 2. Hand & 5-finger bone mapping (`j_oya/hito/naka/kusu/ko_{a,b}_{l,r}`)
        string amPath = Path.Combine(vanDir, "am_m_1360.partsbnd.dcx");
        if (File.Exists(amPath))
        {
            var amFlv = FLVER2.Read(BND4.Read(amPath).Files.First(f => f.ID == 200).Bytes);
            string[] fingerBones = ["j_te_l", "j_oya_a_l", "j_oya_b_l", "j_hito_a_l", "j_naka_b_r", "j_kusu_a_r", "j_ko_b_r"];
            string[] expectedEr = ["L_Hand", "L_Finger0", "L_Finger01", "L_Finger1", "R_Finger21", "R_Finger3", "R_Finger41"];
            for (int i = 0; i < fingerBones.Length; i++)
            {
                var q = BoneMapper.MapAndQuantizeVertexWeights(fingerBones, [(ushort)i], [1.0f], amFlv.Nodes, enableHavokCloth: false, slot: ArmorSlot.Arms);
                Assert(q.WeightSum == 255, $"finger bone {fingerBones[i]} weight sum != 255");
                Assert(amFlv.Nodes[q.Index0].Name == expectedEr[i], $"expected {fingerBones[i]} -> {expectedEr[i]}, got {amFlv.Nodes[q.Index0].Name}");
            }
        }

        Console.WriteLine("[PASS] All W08b Gate a full-attire bone & slot assertions passed.");
    }

    public static void RunW08bHavokClothSelfTests(string repoRoot)
    {
        Console.WriteLine("=== Running W08b Gate b Havok Cloth 2018 Math & Serialization Self-Tests ===");

        // 1. Exact hkPackedVector3 round-trip vs empirically verified vanilla BD_RearRope values!
        var samplePos = new Vector3(-983f / 16384f, 16701f / 16384f, 3128f / 16384f);
        var packedPos = HavokClothBuilder.PackVector3(samplePos);
        Assert(packedPos.m_values[3] == 12416, $"expected hkPackedVector3 exp16=12416, got {packedPos.m_values[3]}");
        Assert(Math.Abs(packedPos.m_values[0] - (-983)) <= 1 && Math.Abs(packedPos.m_values[1] - 16701) <= 1 && Math.Abs(packedPos.m_values[2] - 3128) <= 1,
            $"hkPackedVector3 pos mantissa mismatch: ({packedPos.m_values[0]},{packedPos.m_values[1]},{packedPos.m_values[2]})");
        var unpackedPos = HavokClothBuilder.UnpackVector3(packedPos);
        Assert(Vector3.Distance(samplePos, unpackedPos) < 1e-4f, "hkPackedVector3 pos round-trip error > 1e-4");

        var sampleNrm = Vector3.Normalize(new Vector3(0f, 1447f / 32768f, 32736f / 32768f));
        var packedNrm = HavokClothBuilder.PackVector3(sampleNrm);
        Assert(packedNrm.m_values[3] == 12288, $"expected unit normal exp16=12288, got {packedNrm.m_values[3]}");
        Assert(Vector3.Distance(sampleNrm, HavokClothBuilder.UnpackVector3(packedNrm)) < 1e-4f, "hkPackedVector3 nrm round-trip error > 1e-4");

        // 2. Verify hclSimpleMeshBoneDeformOperator exact triangle-frame inversion invariant:
        //    `LocalBoneTransform * TriangleFrame(v0,v1,v2) == BoneWorldBind`!
        var v0 = new Vector3(0.30f, 1.15f, 0.08f);
        var v1 = new Vector3(0.30f, 1.05f, 0.14f);
        var v2 = new Vector3(0.40f, 1.13f, 0.09f);
        var boneBind = Matrix4x4.CreateTranslation((v0 + v1 + v2) / 3f);
        var localBone = HavokClothBuilder.ComputeLocalBoneTransform(boneBind, v0, v1, v2);
        var triFrame = HavokClothBuilder.ComputeHavokTriangleFrame(v0, v1, v2);
        var reconstructed = localBone * triFrame;
        Assert(Vector3.Distance(reconstructed.Translation, boneBind.Translation) < 1e-5f, "Havok triangle-frame bind reconstruction drifted");

        // 3. Cross-check against real vanilla BD_RearRope localBoneXform[0] from bd_m_1361_c.hkx!
        string vanBd = Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\parts\bd_m_1361.partsbnd.dcx");
        if (File.Exists(vanBd))
        {
            var bnd = BND4.Read(vanBd);
            var ser = new HavokBinarySerializer();
            using var ms = new MemoryStream(bnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
            var root = (hkRootLevelContainer)ser.Read(ms);
            var skel = root.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!;
            var rr = root.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First().m_clothDatas.First(c => c?.m_name == "BD_RearRope")!;
            var rrSk = rr.m_operators.OfType<hclObjectSpaceSkinPNOperator>().First();
            var rrMb = rr.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
            var worldMats = HavokClothBuilder.ComputeSkeletonBindWorldMatrices(skel);

            // Reconstruct the 10 rest particle positions from BD_RearRope's LocalBlockPN
            var pRest = new Vector3[10];
            var tb0 = rrSk.m_objectSpaceDeformer.m_threeBlendEntries[0];
            for (int lane = 0; lane < 10; lane++)
                pRest[tb0.m_vertexIndices[lane]] = HavokClothBuilder.UnpackVector3(rrSk.m_localPNs[0].m_localPosition[lane]);
            int bIdx0 = rrMb.m_triangleBonePairs[0].m_boneOffset / 64;
            int tIdx0 = rrMb.m_triangleBonePairs[0].m_triangleOffset / 6;
            var sim = rr.m_simClothDatas[0]!;
            var computedLocal = HavokClothBuilder.ComputeLocalBoneTransform(
                worldMats[bIdx0],
                pRest[sim.m_triangleIndices[tIdx0 * 3]],
                pRest[sim.m_triangleIndices[tIdx0 * 3 + 1]],
                pRest[sim.m_triangleIndices[tIdx0 * 3 + 2]]);
            var vanillaLocal = rrMb.m_localBoneTransforms[0];
            // Compare ALL 16 matrix elements against vanilla FromSoft binary!
            float tErr = Vector3.Distance(computedLocal.Translation, vanillaLocal.Translation);
            float m33Ratio = MathF.Abs(computedLocal.M33 / vanillaLocal.M33);
            float[] cElems = [computedLocal.M11, computedLocal.M12, computedLocal.M13, computedLocal.M14,
                              computedLocal.M21, computedLocal.M22, computedLocal.M23, computedLocal.M24,
                              computedLocal.M31, computedLocal.M32, computedLocal.M33, computedLocal.M34,
                              computedLocal.M41, computedLocal.M42, computedLocal.M43, computedLocal.M44];
            float[] vElems = [vanillaLocal.M11, vanillaLocal.M12, vanillaLocal.M13, vanillaLocal.M14,
                              vanillaLocal.M21, vanillaLocal.M22, vanillaLocal.M23, vanillaLocal.M24,
                              vanillaLocal.M31, vanillaLocal.M32, vanillaLocal.M33, vanillaLocal.M34,
                              vanillaLocal.M41, vanillaLocal.M42, vanillaLocal.M43, vanillaLocal.M44];
            float maxElemErr = Enumerable.Range(0, 16).Max(i => MathF.Abs(cElems[i] - vElems[i]));
            Console.WriteLine($"  [VERIFY] Vanilla BD_RearRope vs Computed: transErr={tErr:F5}, maxElemErr={maxElemErr:F4}, M33={computedLocal.M33:F2} vs vanilla={vanillaLocal.M33:F2} (ratio={m33Ratio:F4})");
            Assert(tErr < 0.005f && maxElemErr < 0.10f && m33Ratio > 0.99f && m33Ratio < 1.01f,
                $"Havok localBoneTransform formula mismatch vs vanilla BD_RearRope! transErr={tErr}, maxElemErr={maxElemErr}, M33={computedLocal.M33} vs {vanillaLocal.M33}");
        }

        Console.WriteLine("[PASS] All W08b Gate b Havok Cloth 2018 math assertions passed.");
    }

    public static void VerifyHavokClothReadBack(string generatedPartsBndPath, int expectedMinClothDatas, int expectedMinCollidables)
    {
        var genBnd = BND4.Read(generatedPartsBndPath);
        var flv = FLVER2.Read(genBnd.Files.First(f => f.ID == 200).Bytes);
        var clm = CLM2.Read(genBnd.Files.First(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase)).Bytes);
        var hkxEntry = genBnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));

        var ser = new HavokBinarySerializer();
        using var ms = new MemoryStream(hkxEntry.Bytes.ToArray());
        var root = (hkRootLevelContainer)ser.Read(ms);
        var skel = root.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!;
        var cc = root.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();

        Assert(clm.Meshes.Count == flv.Meshes.Count, $"CLM2 mesh count {clm.Meshes.Count} != FLVER mesh count {flv.Meshes.Count}");
        Assert(cc.m_clothDatas.Count >= expectedMinClothDatas, $"expected >= {expectedMinClothDatas} clothDatas, got {cc.m_clothDatas.Count}");
        if (flv.Skeletons != null)
        {
            Assert(flv.Skeletons.BaseSkeleton.Count == flv.Nodes.Count,
                $"FLVER BaseSkeleton count ({flv.Skeletons.BaseSkeleton.Count}) != Nodes count ({flv.Nodes.Count}) — causes vertex explosion!");
            Assert(flv.Skeletons.AllSkeletons.Count == flv.Nodes.Count,
                $"FLVER AllSkeletons count ({flv.Skeletons.AllSkeletons.Count}) != Nodes count ({flv.Nodes.Count}) — causes vertex explosion!");
        }
        var skelWorldCheck = HavokClothBuilder.ComputeSkeletonBindWorldMatrices(skel);
        for (int ni = 0; ni < flv.Nodes.Count; ni++)
        {
            if (flv.Nodes[ni].Name.StartsWith("[cloth]SAM_", StringComparison.OrdinalIgnoreCase))
            {
                Assert(flv.Nodes[ni].Flags == FLVER.Node.NodeFlags.Bone, $"[cloth]SAM_* node '{flv.Nodes[ni].Name}' must have NodeFlags.Bone");
                int si = skel.m_bones.FindIndex(b => string.Equals(b.m_name, flv.Nodes[ni].Name, StringComparison.OrdinalIgnoreCase));
                Assert(si >= 0, $"[cloth]SAM_* node '{flv.Nodes[ni].Name}' missing in hkaSkeleton");
                var flvW = HavokClothBuilder.ComputeFlverNodeWorldMatrix(flv.Nodes, ni);
                float bindErr = Vector3.Distance(flvW.Translation, skelWorldCheck[si].Translation);
                Assert(bindErr < 0.002f, $"[cloth]SAM_* '{flv.Nodes[ni].Name}' FLVER vs HKX bind mismatch ({bindErr:F4}m)");
            }
        }

        int totalParticles = 0, totalTris = 0, totalCollidables = 0, totalDrivenBones = 0;
        var flvNodeNames = new HashSet<string>(flv.Nodes.Select(n => n.Name), StringComparer.OrdinalIgnoreCase);
        foreach (var cd in cc.m_clothDatas)
        {
            Assert(cd != null && cd.m_simClothDatas.Count == 1, "clothData must have 1 SimClothData");
            var sim = cd!.m_simClothDatas[0]!;
            Assert(sim.m_particleDatas.Count > 0 && sim.m_triangleIndices.Count >= 6, $"cloth '{cd.m_name}' empty sim");
            Assert(sim.m_fixedParticles.Count > 0, $"cloth '{cd.m_name}' has no fixed anchor particles");
            Assert(sim.m_staticConstraintSets.Count == 5, $"cloth '{cd.m_name}' expected 5 constraint sets");
            Assert(sim.m_collidablePinchingDatas.Count == sim.m_perInstanceCollidables.Count,
                $"cloth '{cd.m_name}' m_collidablePinchingDatas ({sim.m_collidablePinchingDatas.Count}) != m_perInstanceCollidables ({sim.m_perInstanceCollidables.Count}) — causes 0xC0000005 at eldenring.exe+0x015D3DF1!");
            Assert(sim.m_staticCollisionMasks.Count == sim.m_particleDatas.Count,
                $"cloth '{cd.m_name}' m_staticCollisionMasks count mismatch");
            Assert(sim.m_perParticlePinchDetectionEnabledFlags.Count == sim.m_particleDatas.Count,
                $"cloth '{cd.m_name}' m_perParticlePinchDetectionEnabledFlags count mismatch");
            Assert(sim.m_simClothPoses.Count >= 1 && sim.m_simClothPoses[0]!.m_positions.Count == sim.m_particleDatas.Count,
                $"cloth '{cd.m_name}' missing DefaultClothPose");
            for (int ciIdx = 0; ciIdx < sim.m_staticConstraintSets.Count; ciIdx++)
                Assert(sim.m_staticConstraintSets[ciIdx]!.m_constraintId.m_value == (uint)ciIdx, $"cloth '{cd.m_name}' constraint[{ciIdx}] ID mismatch");
            // PBD unconditional stability assertions (verified vs vanilla BD_PelvisFrontArmor & BD_M_1760 BD_cloth):
            foreach (var cs in sim.m_staticConstraintSets)
            {
                if (cs is hclStandardLinkConstraintSet st)
                {
                    foreach (var l in st.m_links)
                    {
                        float invSum = sim.m_particleDatas[l.m_particleA].m_invMass + sim.m_particleDatas[l.m_particleB].m_invMass;
                        float effGain = l.m_stiffness * invSum;
                        Assert(effGain > 0f && effGain <= 1.05f,
                            $"cloth '{cd.m_name}' StandardLink unstable PBD gain {effGain:F3} > 1.05 (causes exponential vertex explosion!)");
                    }
                }
                if (cs is hclBendStiffnessConstraintSet bs)
                {
                    foreach (var l in bs.m_links)
                    {
                        float wSum = l.m_weightA + l.m_weightB + l.m_weightC + l.m_weightD;
                        Assert(MathF.Abs(wSum) < 1e-4f,
                            $"cloth '{cd.m_name}' BendLink weight sum {wSum:F3} != 0 (causes explosive force!)");
                        float denom = sim.m_particleDatas[l.m_particleA].m_invMass * l.m_weightA * l.m_weightA
                                    + sim.m_particleDatas[l.m_particleB].m_invMass * l.m_weightB * l.m_weightB
                                    + sim.m_particleDatas[l.m_particleC].m_invMass * l.m_weightC * l.m_weightC
                                    + sim.m_particleDatas[l.m_particleD].m_invMass * l.m_weightD * l.m_weightD;
                        float effGain = -l.m_bendStiffness * denom;
                        Assert(l.m_bendStiffness < 0f && effGain > 0f && effGain <= 1.05f,
                            $"cloth '{cd.m_name}' BendLink unstable/wrong-sign stiffness {l.m_bendStiffness:F3} (effGain={effGain:F3})");
                    }
                }
            }
            foreach (uint ci in sim.m_collidableTransformMap.m_transformIndices)
                Assert(ci < (uint)skel.m_bones.Count, $"collidable bone index {ci} out of bounds");

            var mbOp = cd.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
            foreach (var pair in mbOp.m_triangleBonePairs)
            {
                int bIdx = pair.m_boneOffset / 64;
                int tIdx = pair.m_triangleOffset / 6;
                Assert(bIdx >= 0 && bIdx < skel.m_bones.Count, $"driven bone idx {bIdx} out of bounds");
                Assert(tIdx >= 0 && tIdx < sim.m_triangleIndices.Count / 3, $"driven tri idx {tIdx} out of bounds");
                string bName = skel.m_bones[bIdx].m_name ?? "";
                Assert(flvNodeNames.Contains(bName), $"driven cloth bone '{bName}' missing from FLVER2.Nodes");
                totalDrivenBones++;
            }
            totalParticles += sim.m_particleDatas.Count;
            totalTris += sim.m_triangleIndices.Count / 3;
            totalCollidables += sim.m_perInstanceCollidables.Count;
        }
        Assert(totalCollidables >= expectedMinCollidables, $"expected >= {expectedMinCollidables} body capsule collidables, got {totalCollidables}");

        // Verify at least some garment vertices in mesh[0] are actually weighted to `[cloth]SAM_*` bones!
        int clothWeightedVerts = flv.Meshes[0].Vertices.Count(v =>
        {
            for (int k = 0; k < 4; k++)
                if (v.BoneWeights[k] > 0.01f && flv.Nodes[v.BoneIndices[k]].Name.StartsWith("[cloth]SAM_", StringComparison.OrdinalIgnoreCase))
                    return true;
            return false;
        });
        Assert(clothWeightedVerts >= 100, $"expected >=100 vertices bound to [cloth]SAM_* bones, got {clothWeightedVerts}");

        Console.WriteLine($"[PASS] Havok Cloth 2018 read-back verified '{Path.GetFileName(generatedPartsBndPath)}': {cc.m_clothDatas.Count} sheets, {totalParticles} particles, {totalTris} tris, {totalCollidables} capsule colliders, {totalDrivenBones} [cloth]SAM_* bones, {clothWeightedVerts} soft-cloth verts.");
    }

    public static void VerifyDummyChrReadBack(
        BinderInput vanillaChrBndPath,
        string generatedChrBndPath,
        string generatedHighTexBndPath,
        string? generatedLowTexBndPath)
    {
        var vanBnd = vanillaChrBndPath.Read();
        var genBnd = BND4.Read(generatedChrBndPath);
        var vanFlv = FLVER2.Read(vanBnd.Files.First(f => f.Name.EndsWith(".flver", StringComparison.OrdinalIgnoreCase)).Bytes);
        var genFlv = FLVER2.Read(genBnd.Files.First(f => f.Name.EndsWith(".flver", StringComparison.OrdinalIgnoreCase)).Bytes);

        // Collision/skeleton HKX & HKXPWV must be preserved byte-for-byte!
        var vanHkx = vanBnd.Files.First(f => f.ID == 300);
        var genHkx = genBnd.Files.First(f => f.ID == 300);
        Assert(vanHkx.Bytes.Span.SequenceEqual(genHkx.Bytes.Span), "dummy cXXXX.hkx hit-capsule/skeleton file was altered!");
        Assert(!genBnd.Files.Any(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase) || f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase)),
            "stale enemy cloth (_c.hkx/.clm2) must be removed from striking dummy chrbnd");

        Assert(genFlv.Header.Version == 0x2001A, $"expected FLVER ver 0x2001A, got 0x{genFlv.Header.Version:X}");
        Assert(genFlv.Nodes.Count == vanFlv.Nodes.Count, $"dummy node count changed: {genFlv.Nodes.Count} != {vanFlv.Nodes.Count}");
        Assert(genFlv.Dummies.Count == vanFlv.Dummies.Count, $"dummy DummyPoly count changed: {genFlv.Dummies.Count} != {vanFlv.Dummies.Count}");
        for (int i = 0; i < vanFlv.Dummies.Count; i++)
        {
            Assert(genFlv.Dummies[i].ReferenceID == vanFlv.Dummies[i].ReferenceID, $"DummyPoly[{i}] RefID drifted");
            Assert(Vector3.Distance(genFlv.Dummies[i].Position, vanFlv.Dummies[i].Position) < 1e-6f, $"DummyPoly[{i}] Position drifted");
        }

        Assert(genFlv.Meshes.Count >= 1 && genFlv.Meshes[0].Vertices.Count >= 1000, $"unexpected striking dummy vertex count {genFlv.Meshes[0].Vertices.Count}");
        foreach (var mat in genFlv.Materials)
        {
            Assert(!mat.Name.Contains('#'), $"striking dummy material '{mat.Name}' must not have a #XX# model mask prefix");
            Assert(mat.Textures.All(t => t.Path.StartsWith(@"N:\GR\data\Model\chr\", StringComparison.OrdinalIgnoreCase)),
                $"striking dummy material '{mat.Name}' texture path must use N:\\GR\\data\\Model\\chr\\ prefix");
        }

        float minY = float.MaxValue, maxY = float.MinValue;
        foreach (var m in genFlv.Meshes)
        {
            foreach (var v in m.Vertices)
            {
                Assert(float.IsFinite(v.Position.X) && float.IsFinite(v.Position.Y) && float.IsFinite(v.Position.Z), "NaN/Inf vertex in dummy");
                Assert(MathF.Abs(v.Normal.Length() - 1f) < 0.03f, "dummy normal not unit length");
                float wSum = v.BoneWeights[0] + v.BoneWeights[1] + v.BoneWeights[2] + v.BoneWeights[3];
                Assert(MathF.Abs(wSum - 1f) < 0.015f, $"dummy unnormalized weight sum {wSum}");
                Assert(v.BoneIndices[0] >= 0 && v.BoneIndices[0] < genFlv.Nodes.Count, "dummy bone index out of range");
                minY = MathF.Min(minY, v.Position.Y);
                maxY = MathF.Max(maxY, v.Position.Y);
            }
        }
        Assert(MathF.Abs(minY) < 0.05f && maxY > 1.8f && maxY < 2.8f, $"dummy height bounds [{minY:F2}..{maxY:F2}] outside expected [0..2.4m]");

        var hTpf = TPF.Read(BND4.Read(generatedHighTexBndPath).Files.First(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase)).Bytes);
        Assert(hTpf.Textures.Count >= 3 && (hTpf.Textures.Count % 3) == 0, $"expected multiple of 3 dummy textures in _h.texbnd, got {hTpf.Textures.Count}");
        int lowTexCount = 0;
        if (generatedLowTexBndPath != null && File.Exists(generatedLowTexBndPath))
        {
            var lTpf = TPF.Read(BND4.Read(generatedLowTexBndPath).Files.First(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase)).Bytes);
            Assert(lTpf.Textures.Count == hTpf.Textures.Count, "low texbnd texture count mismatch");
            lowTexCount = lTpf.Textures.Count;
        }

        Console.WriteLine($"[PASS] Striking Dummy read-back verified '{Path.GetFileName(generatedChrBndPath)}': {genFlv.Meshes.Count} meshes ({genFlv.Meshes.Sum(m => m.Vertices.Count)} verts, y=[{minY:F2}..{maxY:F2}]), {genFlv.Nodes.Count} nodes, {genFlv.Dummies.Count} DummyPolys + .hkx capsules intact, {hTpf.Textures.Count} high + {lowTexCount} low TPF texs.");
    }
}
