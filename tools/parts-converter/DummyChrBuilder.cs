using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

/// Clean-room FFXIV Striking Dummy (`木人`: Oriental `gar_b0_m0086` / Classic `gar_b0_m0044`)
/// -> Elden Ring standalone enemy `.chrbnd.dcx` + `_h.texbnd.dcx` + `_l.texbnd.dcx` converter (`W08b` Gate c).
///
/// Strict invariants:
/// - Target defaults to `c4351` (lone Gatefront Ruins Godrick Knight — low-frequency standalone humanoid,
///   strictly NOT `c3251` Tree Sentinel, NOT common mobs like `c4311`, NOT bosses, NOT friendly NPCs).
/// - 100% preserves vanilla `c4351.hkx` (hit capsules & skeleton), `c4351.hkxpwv`, `FLVER2.Nodes`,
///   and all 124 `FLVER2.Dummies` (lock-on point, `t0t` / hit spark VFX anchors).
/// - Removes mismatched cloth entries (`_c.hkx` / `_c.clm2`) cleanly.
public static class DummyChrBuilder
{
    public static void BuildStrikingDummyChr(
        string dummyManifestPath,
        BinderInput vanillaChrBndPath,
        BinderInput vanillaHighTexBndPath,
        BinderInput? vanillaLowTexBndPath,
        string outChrBndPath,
        string outHighTexBndPath,
        string? outLowTexBndPath,
        string chrId = "c4351",
        float targetHeightMeters = 2.35f)
    {
        string bundleDir = Path.GetDirectoryName(Path.GetFullPath(dummyManifestPath))!;
        var bundle = FlverBuilder.LoadManifest(dummyManifestPath);

        var bnd = vanillaChrBndPath.Read();
        var flvEntry = bnd.Files.First(f => f.Name.EndsWith(".flver", StringComparison.OrdinalIgnoreCase));
        var flv = FLVER2.Read(flvEntry.Bytes);

        // Remove vanilla knight cloth files (`_c.hkx` / `_c.clm2`) since the wooden dummy has rigid geometry
        // and we must not leave dangling mesh-cloth deformers pointing at replaced knight meshes.
        // Strictly keep `300: .hkx` (collision/hit capsules) and `500: .hkxpwv` byte-for-byte untouched!
        bnd.Files.RemoveAll(f =>
            f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase) ||
            f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase));

        // Find primary runtime root bone (`Pelvis` = index 0 on ER humanoids)
        int rootBoneIdx = flv.Nodes.FindIndex(n =>
            !n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled) &&
            !n.Flags.HasFlag(FLVER.Node.NodeFlags.DummyOwner) &&
            n.Name.Equals("Pelvis", StringComparison.OrdinalIgnoreCase));
        if (rootBoneIdx < 0) rootBoneIdx = 0;

        // First pass: load all FFXIV dummy meshes and compute source bounds to center X/Z, plant base at Y=0,
        // and scale uniformly to match target enemy hit-capsule height (~2.35m for c4351).
        var loadedMeshes = new List<(IntermediateMesh Spec, List<RawExportVertex> Verts, List<int> Indices)>();
        var srcMin = new Vector3(float.MaxValue);
        var srcMax = new Vector3(float.MinValue);
        foreach (var mSpec in bundle.Meshes)
        {
            var (verts, indices) = FlverBuilder.ReadGeomBin(Path.Combine(bundleDir, mSpec.GeomFile));
            loadedMeshes.Add((mSpec, verts, indices));
            foreach (var rv in verts)
            {
                // Apply M_chr = diag(1, 1, -1) in bounds measurement
                var p = new Vector3(rv.Position.X, rv.Position.Y, -rv.Position.Z);
                srcMin = Vector3.Min(srcMin, p);
                srcMax = Vector3.Max(srcMax, p);
            }
        }
        float srcHeight = MathF.Max(srcMax.Y - srcMin.Y, 0.01f);
        float scale = targetHeightMeters / srcHeight;
        float centerX = 0.5f * (srcMin.X + srcMax.X);
        float centerZ = 0.5f * (srcMin.Z + srcMax.Z);

        // Prepare High & Low texbnds (TPF inside BND4 entry ID 100)
        var highTexBnd = vanillaHighTexBndPath.Read();
        var highTpfEntry = highTexBnd.Files.First(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase));
        var highTpf = TPF.Read(highTpfEntry.Bytes);
        highTpf.Textures.Clear();

        BND4? lowTexBnd = null;
        BinderFile? lowTpfEntry = null;
        TPF? lowTpf = null;
        if (vanillaLowTexBndPath != null && outLowTexBndPath != null && vanillaLowTexBndPath.Exists)
        {
            lowTexBnd = vanillaLowTexBndPath.Read();
            lowTpfEntry = lowTexBnd.Files.First(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase));
            lowTpf = TPF.Read(lowTpfEntry.Bytes);
            lowTpf.Textures.Clear();
        }

        // Replace FLVER meshes/materials/layouts while keeping Nodes & Dummies 100% intact!
        flv.Materials.Clear();
        flv.GXLists.Clear();
        flv.BufferLayouts.Clear();
        flv.Meshes.Clear();

        flv.GXLists.Add(FlverBuilder.CreateStandardGxList());
        flv.BufferLayouts.Add(FlverBuilder.CreateSkinnedArmorLayout());

        var globalMin = new Vector3(float.MaxValue);
        var globalMax = new Vector3(float.MinValue);
        // Verified against vanilla `C[c4351]_AM.matbin` inside `allmaterial.matbinbnd.dcx`:
        // ER enemy `chr` material texture paths use `N:\GR\data\Model\chr\{chrId}\tex\{stem}.tif`!
        string chrTexDir = $@"N:\GR\data\Model\chr\{chrId}\tex";

        for (int mi = 0; mi < loadedMeshes.Count; mi++)
        {
            var (mSpec, rawVerts, rawIndices) = loadedMeshes[mi];
            string texStem = $"{chrId}_dummy_m{mi}";

            // Bake high-res & optional low-res textures into _h.texbnd and _l.texbnd
            byte[] aRgba = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.AlbedoFile));
            byte[] mR8 = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.MetallicFile));
            byte[] nRgba = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.NormalFile));
            int tw = mSpec.TexWidth;
            int th = mSpec.TexHeight;

            var (haDds, haMips, haFmt) = DdsEncoder.EncodeAlbedoDds(aRgba, tw, th, mSpec.AlphaCutout);
            var (hmDds, hmMips, hmFmt) = DdsEncoder.EncodeMetallicBc4Dds(mR8, tw, th);
            var (hnDds, hnMips, hnFmt) = DdsEncoder.EncodeNormalBc7Dds(nRgba, tw, th);
            highTpf.Textures.Add(new TPF.Texture($"{texStem}_a", haFmt, 0x00, haDds, TPF.TPFPlatform.PC) { Mipmaps = haMips });
            highTpf.Textures.Add(new TPF.Texture($"{texStem}_m", hmFmt, 0x00, hmDds, TPF.TPFPlatform.PC) { Mipmaps = hmMips });
            highTpf.Textures.Add(new TPF.Texture($"{texStem}_n", hnFmt, 0x00, hnDds, TPF.TPFPlatform.PC) { Mipmaps = hnMips });

            if (lowTpf != null)
            {
                int lw = tw, lh = th;
                byte[] la = aRgba, lm = mR8, ln = nRgba;
                if (lw >= 128 && lh >= 128)
                {
                    (la, lw, lh) = DdsEncoder.DownsampleRgba2x(la, tw, th, isNormal: false);
                    (lm, _, _) = DdsEncoder.DownsampleR82x(lm, tw, th);
                    (ln, _, _) = DdsEncoder.DownsampleRgba2x(ln, tw, th, isNormal: true);
                }
                var (laDds, laMips, laFmt) = DdsEncoder.EncodeAlbedoDds(la, lw, lh, mSpec.AlphaCutout);
                var (lmDds, lmMips, lmFmt) = DdsEncoder.EncodeMetallicBc4Dds(lm, lw, lh);
                var (lnDds, lnMips, lnFmt) = DdsEncoder.EncodeNormalBc7Dds(ln, lw, lh);
                lowTpf.Textures.Add(new TPF.Texture($"{texStem}_a_l", laFmt, 0x00, laDds, TPF.TPFPlatform.PC) { Mipmaps = laMips });
                lowTpf.Textures.Add(new TPF.Texture($"{texStem}_m_l", lmFmt, 0x00, lmDds, TPF.TPFPlatform.PC) { Mipmaps = lmMips });
                lowTpf.Textures.Add(new TPF.Texture($"{texStem}_n_l", lnFmt, 0x00, lnDds, TPF.TPFPlatform.PC) { Mipmaps = lnMips });
            }

            // Unconditionally visible material name (NO `#XX#` mask prefix!)
            flv.Materials.Add(FlverBuilder.CreateCamsnMaterial(
                $"FFXIV_StrikingDummy_M{mi}",
                texStem,
                mSpec.AlphaCutout,
                mi,
                chrTexDir));

            var erPos = new Vector3[rawVerts.Count];
            var erNrm = new Vector3[rawVerts.Count];
            var erUv = new Vector2[rawVerts.Count];
            for (int i = 0; i < rawVerts.Count; i++)
            {
                var rv = rawVerts[i];
                // M_chr = diag(1, 1, -1): maps FFXIV RH -> ER LH preserving outward winding without index reversal!
                erPos[i] = new Vector3(
                    (rv.Position.X - centerX) * scale,
                    (rv.Position.Y - srcMin.Y) * scale,
                    (-rv.Position.Z - centerZ) * scale);
                var n = new Vector3(rv.Normal.X, rv.Normal.Y, -rv.Normal.Z);
                erNrm[i] = n.LengthSquared() > 1e-8f ? Vector3.Normalize(n) : Vector3.UnitY;
                erUv[i] = rv.Uv0;
            }
            var erTan = FlverBuilder.ComputeErAnalyticalTangents(erPos, erNrm, erUv, rawIndices);

            var flvMesh = new FLVER2.Mesh
            {
                Dynamic = 1,
                MaterialIndex = mi,
                NodeIndex = rootBoneIdx,
                UseBoneWeights = true,
            };
            flvMesh.VertexBuffers.Add(new FLVER2.VertexBuffer(0));

            var meshMin = new Vector3(float.MaxValue);
            var meshMax = new Vector3(float.MinValue);
            for (int i = 0; i < rawVerts.Count; i++)
            {
                var p = erPos[i];
                meshMin = Vector3.Min(meshMin, p);
                meshMax = Vector3.Max(meshMax, p);

                var v = new FLVER.Vertex
                {
                    Position = p,
                    Normal = erNrm[i],
                    NormalW = 0,
                };
                v.Tangents.Add(erTan[i]);
                v.BoneIndices[0] = rootBoneIdx;
                v.BoneIndices[1] = 0;
                v.BoneIndices[2] = 0;
                v.BoneIndices[3] = 0;
                v.BoneWeights[0] = 1.0f;
                v.BoneWeights[1] = 0.0f;
                v.BoneWeights[2] = 0.0f;
                v.BoneWeights[3] = 0.0f;
                v.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
                v.UVs.Add(new Vector3(erUv[i].X, erUv[i].Y, 0f));
                v.UVs.Add(new Vector3(erUv[i].X, erUv[i].Y, 0f));
                flvMesh.Vertices.Add(v);
            }

            foreach (var fsFlag in new[]
            {
                FLVER2.FaceSet.FSFlags.None,
                FLVER2.FaceSet.FSFlags.LodLevel1,
                FLVER2.FaceSet.FSFlags.LodLevel2,
                FLVER2.FaceSet.FSFlags.MotionBlur,
                FLVER2.FaceSet.FSFlags.LodLevel1 | FLVER2.FaceSet.FSFlags.MotionBlur,
                FLVER2.FaceSet.FSFlags.LodLevel2 | FLVER2.FaceSet.FSFlags.MotionBlur,
            })
            {
                flvMesh.FaceSets.Add(new FLVER2.FaceSet
                {
                    Flags = fsFlag,
                    TriangleStrip = false,
                    CullBackfaces = !mSpec.DoubleSided,
                    Unk06 = 1,
                    Indices = new List<int>(rawIndices),
                });
            }
            flvMesh.BoundingBox = new FLVER2.Mesh.BoundingBoxes { Min = meshMin, Max = meshMax };
            flv.Meshes.Add(flvMesh);

            globalMin = Vector3.Min(globalMin, meshMin);
            globalMax = Vector3.Max(globalMax, meshMax);
        }

        flv.Header.BoundingBoxMin = globalMin;
        flv.Header.BoundingBoxMax = globalMax;
        flvEntry.Bytes = flv.Write();
        highTpfEntry.Bytes = highTpf.Write();

        Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(outChrBndPath))!);
        bnd.Write(outChrBndPath, bnd.Compression);
        highTexBnd.Write(outHighTexBndPath, highTexBnd.Compression);
        if (lowTexBnd != null && lowTpfEntry != null && lowTpf != null && outLowTexBndPath != null)
        {
            lowTpfEntry.Bytes = lowTpf.Write();
            lowTexBnd.Write(outLowTexBndPath, lowTexBnd.Compression);
        }
    }
}
