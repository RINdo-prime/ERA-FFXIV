using System.Buffers.Binary;
using System.Numerics;
using System.Text.Json;
using SoulsFormats;

namespace PartsConverter;

public record IntermediateMesh(
    int MeshIndex,
    string MtrlPath,
    bool DoubleSided,
    bool AlphaCutout,
    int TexWidth,
    int TexHeight,
    int VertexCount,
    int IndexCount,
    string GeomFile,
    string AlbedoFile,
    string MetallicFile,
    string NormalFile);

public record IntermediateBundle(
    string MdlPath,
    string MdlVersion,
    int MatVariant,
    string? SklbFile,
    IReadOnlyList<string> Bones,
    IReadOnlyList<IntermediateMesh> Meshes);

public readonly record struct RawExportVertex(
    Vector3 Position,
    Vector3 Normal,
    Vector4 Tangent,
    Vector4 Color,
    Vector2 Uv0,
    Vector2 Uv1,
    ushort[] BoneIndices,
    float[] BoneWeights);

public static class FlverBuilder
{
    public const string ErCamsnOpaqueMtd = @"N:\GR\data\Material\mtd\Chr_Base\matxml\C[AMSN].matxml";
    public const string ErCamsnAlphaEdgeMtd = @"N:\GR\data\Material\mtd\Chr_Base\matxml\C[AMSN]_e.matxml";
    internal const string ErCamsnAlphaBlendMtd = @"N:\GR\data\Material\mtd\Chr\matxml\C[c2180]_Eyebrow_Transparence.matxml";

    internal static readonly FLVER2.FaceSet.FSFlags[] StandardWeaponArmorFaceSetFlags =
    [
        FLVER2.FaceSet.FSFlags.None,
        FLVER2.FaceSet.FSFlags.LodLevel1,
        FLVER2.FaceSet.FSFlags.LodLevel2,
        FLVER2.FaceSet.FSFlags.MotionBlur,
        FLVER2.FaceSet.FSFlags.LodLevel1 | FLVER2.FaceSet.FSFlags.MotionBlur,
        FLVER2.FaceSet.FSFlags.LodLevel2 | FLVER2.FaceSet.FSFlags.MotionBlur,
    ];

    /// Transform FFXIV weapon vertex `(x, y, z)` to Elden Ring `WP_A_0550` space:
    /// `M_wep = diag(+1, -1, +1)` with uniform `scale`.
    public static Vector3 TransformWeaponPosition(Vector3 ffxivPos, float scale = 1.05f)
        => new(ffxivPos.X * scale, -ffxivPos.Y * scale, ffxivPos.Z * scale);

    public static Vector3 TransformWeaponDirection(Vector3 ffxivDir)
        => Vector3.Normalize(new Vector3(ffxivDir.X, -ffxivDir.Y, ffxivDir.Z));

    /// Compute exact Elden Ring `FLVER2.Vertex.Tangents[0]` directly in transformed ER space:
    /// Verified empirically against vanilla `WP_A_0550` (4024/4024 tris) and `BD_M_1361` (27319/27395 tris):
    /// - `Tangent.XYZ = +normalize(dP/dv)` (orthogonalized against `N`)
    /// - `Tangent.W   = sign((N x Tangent.XYZ) . dP/du)`
    public static Vector4[] ComputeErAnalyticalTangents(
        IReadOnlyList<Vector3> positions,
        IReadOnlyList<Vector3> normals,
        IReadOnlyList<Vector2> uvs,
        IReadOnlyList<int> indices)
    {
        int nVerts = positions.Count;
        var accumDu = new Vector3[nVerts];
        var accumDv = new Vector3[nVerts];

        for (int i = 0; i + 2 < indices.Count; i += 3)
        {
            int i0 = indices[i], i1 = indices[i + 1], i2 = indices[i + 2];
            if ((uint)i0 >= (uint)nVerts || (uint)i1 >= (uint)nVerts || (uint)i2 >= (uint)nVerts) continue;

            var e1 = positions[i1] - positions[i0];
            var e2 = positions[i2] - positions[i0];
            float du1 = uvs[i1].X - uvs[i0].X;
            float dv1 = uvs[i1].Y - uvs[i0].Y;
            float du2 = uvs[i2].X - uvs[i0].X;
            float dv2 = uvs[i2].Y - uvs[i0].Y;
            float det = du1 * dv2 - du2 * dv1;
            if (MathF.Abs(det) < 1e-10f) continue;

            float sign = det >= 0f ? 1f : -1f;
            var dpduW = (e1 * dv2 - e2 * dv1) * sign;
            var dpdvW = (e2 * du1 - e1 * du2) * sign;

            accumDu[i0] += dpduW; accumDu[i1] += dpduW; accumDu[i2] += dpduW;
            accumDv[i0] += dpdvW; accumDv[i1] += dpdvW; accumDv[i2] += dpdvW;
        }

        var result = new Vector4[nVerts];
        for (int i = 0; i < nVerts; i++)
        {
            var n = Vector3.Normalize(normals[i]);
            var dv = accumDv[i];
            var t = dv - n * Vector3.Dot(n, dv);
            if (t.LengthSquared() < 1e-10f)
            {
                var axis = MathF.Abs(n.Y) < 0.9f ? Vector3.UnitY : Vector3.UnitX;
                t = Vector3.Cross(n, axis);
            }
            t = Vector3.Normalize(t);
            float hand = Vector3.Dot(Vector3.Cross(n, t), accumDu[i]) >= 0f ? 1f : -1f;
            result[i] = new Vector4(t, hand);
        }
        return result;
    }

    public static IntermediateBundle LoadManifest(string manifestPath)
    {
        var opts = new JsonSerializerOptions { PropertyNameCaseInsensitive = true };
        return JsonSerializer.Deserialize<IntermediateBundle>(File.ReadAllText(manifestPath), opts)
            ?? throw new InvalidDataException($"Failed to parse manifest: {manifestPath}");
    }

    public static (List<RawExportVertex> vertices, List<int> indices) ReadGeomBin(string geomPath)
    {
        byte[] raw = File.ReadAllBytes(geomPath);
        int vtxCnt = (int)BinaryPrimitives.ReadUInt32LittleEndian(raw.AsSpan(0, 4));
        int idxCnt = (int)BinaryPrimitives.ReadUInt32LittleEndian(raw.AsSpan(4, 4));
        var verts = new List<RawExportVertex>(vtxCnt);
        int pos = 8;
        for (int i = 0; i < vtxCnt; i++)
        {
            var p = new Vector3(
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 0, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 4, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 8, 4)));
            var n = new Vector3(
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 12, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 16, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 20, 4)));
            var t = new Vector4(
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 24, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 28, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 32, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 36, 4)));
            var c = new Vector4(
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 40, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 44, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 48, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 52, 4)));
            var uv0 = new Vector2(
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 56, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 60, 4)));
            var uv1 = new Vector2(
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 64, 4)),
                BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 68, 4)));

            ushort[] bi = new ushort[8];
            for (int k = 0; k < 8; k++)
                bi[k] = BinaryPrimitives.ReadUInt16LittleEndian(raw.AsSpan(pos + 72 + k * 2, 2));
            float[] bw = new float[8];
            for (int k = 0; k < 8; k++)
                bw[k] = BinaryPrimitives.ReadSingleLittleEndian(raw.AsSpan(pos + 88 + k * 4, 4));

            verts.Add(new RawExportVertex(p, n, t, c, uv0, uv1, bi, bw));
            pos += 120;
        }
        var indices = new List<int>(idxCnt);
        for (int i = 0; i < idxCnt; i++)
            indices.Add(BinaryPrimitives.ReadUInt16LittleEndian(raw.AsSpan(pos + i * 2, 2)));
        return (verts, indices);
    }

    internal static FLVER2.BufferLayout CreateStaticWeaponLayout() =>
    [
        new FLVER.LayoutMember(FLVER.LayoutType.Float3, FLVER.LayoutSemantic.Position, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4, FLVER.LayoutSemantic.Normal, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4, FLVER.LayoutSemantic.Tangent, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4Norm, FLVER.LayoutSemantic.VertexColor, 1, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.Short4, FLVER.LayoutSemantic.UV, 0, 0),
    ];

    internal static FLVER2.BufferLayout CreateSkinnedArmorLayout() =>
    [
        new FLVER.LayoutMember(FLVER.LayoutType.Float3, FLVER.LayoutSemantic.Position, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4, FLVER.LayoutSemantic.Normal, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4, FLVER.LayoutSemantic.Tangent, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4, FLVER.LayoutSemantic.BoneIndices, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4Norm, FLVER.LayoutSemantic.BoneWeights, 0, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.UByte4Norm, FLVER.LayoutSemantic.VertexColor, 1, 0),
        new FLVER.LayoutMember(FLVER.LayoutType.Short4, FLVER.LayoutSemantic.UV, 0, 0),
    ];

    internal static FLVER2.GXList CreateStandardGxList()
    {
        byte[] gx00 = new byte[40];
        BinaryPrimitives.WriteUInt32LittleEndian(gx00.AsSpan(12, 4), 0xFFFFFFFFu);
        var list = new FLVER2.GXList();
        list.Add(new FLVER2.GXItem("GX00", 102, gx00));
        return list;
    }

    internal static FLVER2.Material CreateCamsnMaterial(
        string matName,
        string texStem,
        bool alphaCutout,
        int matIndex,
        string texDir = @"N:\GR\data\Model\parts\tex")
    {
        var mat = new FLVER2.Material
        {
            Name = matName,
            MTD = alphaCutout ? ErCamsnAlphaEdgeMtd : ErCamsnOpaqueMtd,
            GXIndex = 0,
            Index = matIndex,
        };
        mat.Textures.Add(new FLVER2.Texture(
            "C_AMSN__snp_Texture2D_2_AlbedoMap_0",
            $@"{texDir}\{texStem}_a.tif",
            Vector2.One,
            FLVER2.Texture.TilingType.Repeat,
            FLVER2.Texture.TilingType.Repeat,
            0f, 0f, 0f));
        mat.Textures.Add(new FLVER2.Texture(
            "C_AMSN__snp_Texture2D_0_MetallicMap_0",
            $@"{texDir}\{texStem}_m.tif",
            Vector2.One,
            FLVER2.Texture.TilingType.Repeat,
            FLVER2.Texture.TilingType.Repeat,
            0f, 0f, 0f));
        mat.Textures.Add(new FLVER2.Texture(
            "C_AMSN__snp_Texture2D_7_NormalMap_4",
            $@"{texDir}\{texStem}_n.tif",
            Vector2.One,
            FLVER2.Texture.TilingType.Repeat,
            FLVER2.Texture.TilingType.Repeat,
            0f, 0f, 0f));
        return mat;
    }

    private static void PopulateWeaponFlver(
        FLVER2 flv,
        IntermediateBundle bundle,
        string bundleDir,
        string texStemPrefix,
        int attachNodeIndex,
        float scale,
        TPF outTpf,
        bool downsampleLod)
    {
        flv.Materials.Clear();
        flv.GXLists.Clear();
        flv.BufferLayouts.Clear();
        flv.Meshes.Clear();

        flv.GXLists.Add(CreateStandardGxList());
        flv.BufferLayouts.Add(CreateStaticWeaponLayout());

        var globalMin = new Vector3(float.MaxValue);
        var globalMax = new Vector3(float.MinValue);

        for (int mi = 0; mi < bundle.Meshes.Count; mi++)
        {
            var mSpec = bundle.Meshes[mi];
            string stem = bundle.Meshes.Count == 1 ? texStemPrefix : $"{texStemPrefix}_{mi}";

            byte[] rawA = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.AlbedoFile));
            byte[] rawM = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.MetallicFile));
            byte[] rawN = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.NormalFile));
            int tw = mSpec.TexWidth, th = mSpec.TexHeight;

            if (downsampleLod)
            {
                (rawA, tw, th) = DdsEncoder.DownsampleRgba2x(rawA, mSpec.TexWidth, mSpec.TexHeight, isNormal: false);
                (rawM, _, _) = DdsEncoder.DownsampleR82x(rawM, mSpec.TexWidth, mSpec.TexHeight);
                (rawN, _, _) = DdsEncoder.DownsampleRgba2x(rawN, mSpec.TexWidth, mSpec.TexHeight, isNormal: true);
            }

            var (ddsA, mipsA, fmtA) = DdsEncoder.EncodeAlbedoDds(rawA, tw, th, mSpec.AlphaCutout);
            var (ddsM, mipsM, fmtM) = DdsEncoder.EncodeMetallicBc4Dds(rawM, tw, th);
            var (ddsN, mipsN, fmtN) = DdsEncoder.EncodeNormalBc7Dds(rawN, tw, th);

            outTpf.Textures.Add(new TPF.Texture($"{stem}_a", fmtA, 0x00, ddsA, TPF.TPFPlatform.PC) { Mipmaps = mipsA });
            outTpf.Textures.Add(new TPF.Texture($"{stem}_m", fmtM, 0x00, ddsM, TPF.TPFPlatform.PC) { Mipmaps = mipsM });
            outTpf.Textures.Add(new TPF.Texture($"{stem}_n", fmtN, 0x00, ddsN, TPF.TPFPlatform.PC) { Mipmaps = mipsN });

            flv.Materials.Add(CreateCamsnMaterial(stem, stem, mSpec.AlphaCutout, mi));

            var (rawVerts, rawIndices) = ReadGeomBin(Path.Combine(bundleDir, mSpec.GeomFile));
            var flvMesh = new FLVER2.Mesh
            {
                MaterialIndex = mi,
                UseBoneWeights = false,
                Dynamic = 0,
                NodeIndex = attachNodeIndex,
                VertexBuffers = [new FLVER2.VertexBuffer(0)],
                Vertices = new List<FLVER.Vertex>(rawVerts.Count),
            };

            var meshMin = new Vector3(float.MaxValue);
            var meshMax = new Vector3(float.MinValue);

            var erPositions = new Vector3[rawVerts.Count];
            var erNormals = new Vector3[rawVerts.Count];
            var erUvs = new Vector2[rawVerts.Count];
            for (int vi = 0; vi < rawVerts.Count; vi++)
            {
                var rv = rawVerts[vi];
                erPositions[vi] = TransformWeaponPosition(rv.Position, scale);
                erNormals[vi] = TransformWeaponDirection(rv.Normal);
                erUvs[vi] = rv.Uv0;
            }
            var erTangents = ComputeErAnalyticalTangents(erPositions, erNormals, erUvs, rawIndices);

            for (int vi = 0; vi < rawVerts.Count; vi++)
            {
                var rv = rawVerts[vi];
                Vector3 pos = erPositions[vi];
                Vector3 nrm = erNormals[vi];

                meshMin = Vector3.Min(meshMin, pos);
                meshMax = Vector3.Max(meshMax, pos);

                var fv = new FLVER.Vertex
                {
                    Position = pos,
                    Normal = nrm,
                    NormalW = 0,
                };
                fv.Tangents.Add(erTangents[vi]);
                fv.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
                fv.UVs.Add(new Vector3(rv.Uv0.X, rv.Uv0.Y, 0f));
                fv.UVs.Add(new Vector3(rv.Uv1.X, rv.Uv1.Y, 0f));
                flvMesh.Vertices.Add(fv);
            }

            foreach (var fsFlag in StandardWeaponArmorFaceSetFlags)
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

        if (flv.Meshes.Count > 0)
        {
            flv.Header.BoundingBoxMin = Vector3.Min(flv.Header.BoundingBoxMin, globalMin);
            flv.Header.BoundingBoxMax = Vector3.Max(flv.Header.BoundingBoxMax, globalMax);
            if (attachNodeIndex >= 0 && attachNodeIndex < flv.Nodes.Count)
            {
                flv.Nodes[attachNodeIndex].BoundingBoxMin = globalMin;
                flv.Nodes[attachNodeIndex].BoundingBoxMax = globalMax;
            }
        }
    }

    public static void BuildWeaponPartsBnd(
        string bladeManifestPath,
        string? sayaManifestPath,
        BinderInput vanillaPartsBndPath,
        BinderInput vanillaLodPartsBndPath,
        string outPartsBndPath,
        string outLodPartsBndPath,
        float weaponScale = 1.05f,
        string bladeTexStem = "FFXIV_W2201B0012",
        string sayaTexStem = "FFXIV_W2254B0001")
    {
        string bundleDir = Path.GetDirectoryName(Path.GetFullPath(bladeManifestPath))!;
        var bladeBundle = LoadManifest(bladeManifestPath);
        var sayaBundle = sayaManifestPath != null ? LoadManifest(sayaManifestPath) : null;

        void BuildSingleVariant(BinderInput srcBndPath, string dstBndPath, bool isLod)
        {
            var bnd = srcBndPath.Read();
            var tpfEntry = bnd.Files.First(f => f.ID == 100);
            var bladeFlvEntry = bnd.Files.First(f => f.ID == 200);
            var sayaFlvEntry = bnd.Files.FirstOrDefault(f => f.ID == 201);

            var tpf = TPF.Read(tpfEntry.Bytes);
            tpf.Textures.Clear();

            var bladeFlv = FLVER2.Read(bladeFlvEntry.Bytes);
            PopulateWeaponFlver(
                bladeFlv,
                bladeBundle,
                bundleDir,
                texStemPrefix: bladeTexStem,
                attachNodeIndex: 0, // Node[0] == "Sword"
                scale: weaponScale,
                outTpf: tpf,
                downsampleLod: isLod);
            bladeFlvEntry.Bytes = bladeFlv.Write();

            if (sayaFlvEntry != null && sayaBundle != null)
            {
                var sayaFlv = FLVER2.Read(sayaFlvEntry.Bytes);
                PopulateWeaponFlver(
                    sayaFlv,
                    sayaBundle,
                    bundleDir,
                    texStemPrefix: sayaTexStem,
                    attachNodeIndex: 0, // Node[0] == "Case" in WP_A_0550_1.flver
                    scale: weaponScale,
                    outTpf: tpf,
                    downsampleLod: isLod);
                sayaFlvEntry.Bytes = sayaFlv.Write();
            }

            tpfEntry.Bytes = tpf.Write();
            Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(dstBndPath))!);
            bnd.Write(dstBndPath, bnd.Compression);
        }

        BuildSingleVariant(vanillaPartsBndPath, outPartsBndPath, isLod: false);
        BuildSingleVariant(vanillaLodPartsBndPath, outLodPartsBndPath, isLod: true);
    }

    /// Stitch a named native skin submesh (e.g. `#03#`/`#04#` head-back/neck on `hd_`, `#05#` collar on `bd_`)
    /// from `FC_M_0000` / `FC_F_0000` into `dstFlv` using `C[AMSN].matxml` + baked `FC_*_a` skin textures
    /// (NEVER `P[FC_M_0000]_Body.matxml` / `P[ChrCustomize][Skin].spx`, which is unbound outside `FC_M_0000`
    /// and renders bright silver-white chrome on armor slots!).
    internal static void AppendSkinSubmeshFromFace(
        FLVER2 dstFlv,
        FLVER2 fcFlv,
        string sourceMatName,
        string dstMatName,
        string sharedSkinTexStem,
        float? maxYFilter = null)
    {
        int fcMeshIdx = fcFlv.Meshes.FindIndex(m => fcFlv.Materials[m.MaterialIndex].Name == sourceMatName);
        if (fcMeshIdx < 0) return;

        var srcMesh = fcFlv.Meshes[fcMeshIdx];
        int fallbackBone = BoneMapper.FindActiveErNodeIndex(dstFlv.Nodes, "Neck", "Head", "Spine2", "Pelvis", "Spine");

        var baseFs = srcMesh.FaceSets.FirstOrDefault(fs => fs.Flags == FLVER2.FaceSet.FSFlags.None) ?? srcMesh.FaceSets[0];
        var rawTris = baseFs.Triangulate(true);

        var keepVertMap = new int[srcMesh.Vertices.Count];
        Array.Fill(keepVertMap, -1);
        var keptIndices = new List<int>(rawTris.Count);
        for (int i = 0; i + 2 < rawTris.Count; i += 3)
        {
            int i0 = rawTris[i], i1 = rawTris[i + 1], i2 = rawTris[i + 2];
            if (maxYFilter.HasValue)
            {
                float yCap = maxYFilter.Value;
                if (srcMesh.Vertices[i0].Position.Y > yCap ||
                    srcMesh.Vertices[i1].Position.Y > yCap ||
                    srcMesh.Vertices[i2].Position.Y > yCap)
                {
                    continue;
                }
            }
            keptIndices.Add(i0);
            keptIndices.Add(i1);
            keptIndices.Add(i2);
        }
        if (keptIndices.Count == 0) return;

        int newMatIdx = dstFlv.Materials.Count;
        dstFlv.Materials.Add(CreateCamsnMaterial(dstMatName, sharedSkinTexStem, alphaCutout: false, newMatIdx));

        var dstMesh = new FLVER2.Mesh
        {
            MaterialIndex = newMatIdx,
            UseBoneWeights = true,
            Dynamic = 1,
            NodeIndex = 0,
            VertexBuffers = [new FLVER2.VertexBuffer(0)],
            Vertices = new List<FLVER.Vertex>(srcMesh.Vertices.Count),
        };

        var min = new Vector3(float.MaxValue);
        var max = new Vector3(float.MinValue);

        void CopyVertex(FLVER.Vertex sv)
        {
            var dv = new FLVER.Vertex
            {
                Position = sv.Position,
                Normal = sv.Normal.LengthSquared() > 1e-8f ? Vector3.Normalize(sv.Normal) : Vector3.UnitY,
                NormalW = 0,
            };
            for (int k = 0; k < 4; k++)
            {
                float w = sv.BoneWeights[k];
                dv.BoneWeights[k] = w;
                if (w <= 0f)
                {
                    dv.BoneIndices[k] = 0;
                }
                else
                {
                    int sbi = sv.BoneIndices[k];
                    string bName = (sbi >= 0 && sbi < fcFlv.Nodes.Count) ? fcFlv.Nodes[sbi].Name : "Spine2";
                    int dbi = BoneMapper.FindActiveErNodeIndex(dstFlv.Nodes, bName);
                    dv.BoneIndices[k] = dbi > 0 || dstFlv.Nodes[0].Name.Equals(bName, StringComparison.OrdinalIgnoreCase) ? dbi : fallbackBone;
                }
            }
            dv.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
            var uv0 = sv.UVs.Count > 0 ? sv.UVs[0] : Vector3.Zero;
            var uv1 = sv.UVs.Count > 1 ? sv.UVs[1] : uv0;
            dv.UVs.Add(new Vector3(uv0.X, uv0.Y, 0f));
            dv.UVs.Add(new Vector3(uv1.X, uv1.Y, 0f));

            min = Vector3.Min(min, dv.Position);
            max = Vector3.Max(max, dv.Position);
            dstMesh.Vertices.Add(dv);
        }

        var remappedTris = new List<int>(keptIndices.Count);
        foreach (int oldIdx in keptIndices)
        {
            int newIdx = keepVertMap[oldIdx];
            if (newIdx < 0)
            {
                newIdx = dstMesh.Vertices.Count;
                keepVertMap[oldIdx] = newIdx;
                CopyVertex(srcMesh.Vertices[oldIdx]);
            }
            remappedTris.Add(newIdx);
        }

        var posArr = dstMesh.Vertices.Select(v => v.Position).ToArray();
        var nrmArr = dstMesh.Vertices.Select(v => v.Normal).ToArray();
        var uvArr = dstMesh.Vertices.Select(v => new Vector2(v.UVs[0].X, v.UVs[0].Y)).ToArray();
        var tans = ComputeErAnalyticalTangents(posArr, nrmArr, uvArr, remappedTris);
        for (int vi = 0; vi < dstMesh.Vertices.Count; vi++)
            dstMesh.Vertices[vi].Tangents.Add(tans[vi]);

        foreach (var fsFlag in StandardWeaponArmorFaceSetFlags)
        {
            dstMesh.FaceSets.Add(new FLVER2.FaceSet
            {
                Flags = fsFlag,
                TriangleStrip = false,
                CullBackfaces = true,
                Unk06 = 1,
                Indices = new List<int>(remappedTris),
            });
        }

        dstMesh.BoundingBox = new FLVER2.Mesh.BoundingBoxes { Min = min, Max = max };
        dstFlv.Meshes.Add(dstMesh);
    }

    /// Stitch the lower-jaw / under-chin `#01#` submesh from a read-only Elden Ring `FG_A_XXXX.partsbnd.dcx`
    /// (`Mesh` with `mat == "#01#"`, hidden on open-face helms like `hd_m_1360` by `EquipParamProtector`
    /// Row `870000` `invisibleFlag_sexVer01=1`) into `dstFlv` as `C[AMSN]` `"Skin_LowerJaw"` (`0` native
    /// `fg_a_*` / `fc_*` files modified, 100% Red Line #8 compliant!).
    internal static void AppendLowerJawFromFgFace(
        FLVER2 dstFlv,
        FLVER2 fgFlv,
        string dstMatName,
        string fgSkinTexStem)
    {
        int jawMeshIdx = fgFlv.Meshes.FindIndex(m => fgFlv.Materials[m.MaterialIndex].Name == "#01#");
        if (jawMeshIdx < 0) return;

        var srcMesh = fgFlv.Meshes[jawMeshIdx];
        var upperNeighbors = fgFlv.Meshes
            .Where((m, idx) => idx != jawMeshIdx &&
                (fgFlv.Materials[m.MaterialIndex].Name == "#00#" || fgFlv.Materials[m.MaterialIndex].Name == "#02#"))
            .SelectMany(m => m.Vertices.Select(v => v.Position))
            .ToArray();

        int headBone = BoneMapper.FindActiveErNodeIndex(dstFlv.Nodes, "Head", "Neck", "Spine2", "Pelvis");
        var baseFs = srcMesh.FaceSets.FirstOrDefault(fs => fs.Flags == FLVER2.FaceSet.FSFlags.None) ?? srcMesh.FaceSets[0];
        var rawTris = baseFs.Triangulate(true);
        if (rawTris.Count == 0) return;

        int newMatIdx = dstFlv.Materials.Count;
        dstFlv.Materials.Add(CreateCamsnMaterial(dstMatName, fgSkinTexStem, alphaCutout: false, newMatIdx));

        var dstMesh = new FLVER2.Mesh
        {
            MaterialIndex = newMatIdx,
            UseBoneWeights = true,
            Dynamic = 1,
            NodeIndex = 0,
            VertexBuffers = [new FLVER2.VertexBuffer(0)],
            Vertices = new List<FLVER.Vertex>(srcMesh.Vertices.Count),
        };

        var min = new Vector3(float.MaxValue);
        var max = new Vector3(float.MinValue);
        var keepVertMap = new int[srcMesh.Vertices.Count];
        Array.Fill(keepVertMap, -1);

        var accumWeights = new Dictionary<int, float>(4);
        void CopyJawVertex(FLVER.Vertex sv)
        {
            Vector3 pos = sv.Position;
            // Tuck upper `#01# <-> #00#/#02#` boundary rim 1.8mm upward and 0.6mm inward so FaceGen
            // `.egm` jaw slider offsets never expose a hairline sky crack under the chinstrap.
            bool isUpperSeam = false;
            for (int u = 0; u < upperNeighbors.Length; u++)
            {
                if (Vector3.DistanceSquared(pos, upperNeighbors[u]) < (0.0008f * 0.0008f))
                {
                    isUpperSeam = true;
                    break;
                }
            }
            if (isUpperSeam)
            {
                pos.Y += 0.0018f;
                pos.X *= 0.992f;
                pos.Z += 0.0006f;
            }

            var dv = new FLVER.Vertex
            {
                Position = pos,
                Normal = sv.Normal.LengthSquared() > 1e-8f ? Vector3.Normalize(sv.Normal) : -Vector3.UnitY,
                NormalW = 0,
            };

            accumWeights.Clear();
            for (int k = 0; k < 4; k++)
            {
                float w = sv.BoneWeights[k];
                if (w <= 0.0001f) continue;
                int sbi = sv.BoneIndices[k];
                string bName = (sbi >= 0 && sbi < fgFlv.Nodes.Count) ? fgFlv.Nodes[sbi].Name : "Head";
                // Facial sub-bones (`Jaw`, `Lips_Lower`, etc.) are children of `Head` absent on `hd_m_1360`
                int dbi = BoneMapper.FindActiveErNodeIndex(dstFlv.Nodes, bName);
                int resolved = (dbi > 0 || dstFlv.Nodes[0].Name.Equals(bName, StringComparison.OrdinalIgnoreCase))
                    ? dbi
                    : headBone;
                accumWeights[resolved] = accumWeights.GetValueOrDefault(resolved) + w;
            }
            if (accumWeights.Count == 0)
                accumWeights[headBone] = 1f;

            var top4 = accumWeights.OrderByDescending(kv => kv.Value).Take(4).ToList();
            float sumW = top4.Sum(kv => kv.Value);
            if (sumW <= 1e-6f) sumW = 1f;
            for (int k = 0; k < 4; k++)
            {
                if (k < top4.Count)
                {
                    dv.BoneIndices[k] = top4[k].Key;
                    dv.BoneWeights[k] = top4[k].Value / sumW;
                }
                else
                {
                    dv.BoneIndices[k] = 0;
                    dv.BoneWeights[k] = 0f;
                }
            }

            dv.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
            var uv0 = sv.UVs.Count > 0 ? sv.UVs[0] : Vector3.Zero;
            var uv1 = sv.UVs.Count > 1 ? sv.UVs[1] : uv0;
            dv.UVs.Add(new Vector3(uv0.X, uv0.Y, 0f));
            dv.UVs.Add(new Vector3(uv1.X, uv1.Y, 0f));

            min = Vector3.Min(min, dv.Position);
            max = Vector3.Max(max, dv.Position);
            dstMesh.Vertices.Add(dv);
        }

        var remappedTris = new List<int>(rawTris.Count);
        foreach (int oldIdx in rawTris)
        {
            int newIdx = keepVertMap[oldIdx];
            if (newIdx < 0)
            {
                newIdx = dstMesh.Vertices.Count;
                keepVertMap[oldIdx] = newIdx;
                CopyJawVertex(srcMesh.Vertices[oldIdx]);
            }
            remappedTris.Add(newIdx);
        }

        var posArr = dstMesh.Vertices.Select(v => v.Position).ToArray();
        var nrmArr = dstMesh.Vertices.Select(v => v.Normal).ToArray();
        var uvArr = dstMesh.Vertices.Select(v => new Vector2(v.UVs[0].X, v.UVs[0].Y)).ToArray();
        var tans = ComputeErAnalyticalTangents(posArr, nrmArr, uvArr, remappedTris);
        for (int vi = 0; vi < dstMesh.Vertices.Count; vi++)
            dstMesh.Vertices[vi].Tangents.Add(tans[vi]);

        foreach (var fsFlag in StandardWeaponArmorFaceSetFlags)
        {
            dstMesh.FaceSets.Add(new FLVER2.FaceSet
            {
                Flags = fsFlag,
                TriangleStrip = false,
                CullBackfaces = false, // Double-sided under-chin prevents any inside-throat backface see-through
                Unk06 = 1,
                Indices = new List<int>(remappedTris),
            });
        }

        dstMesh.BoundingBox = new FLVER2.Mesh.BoundingBoxes { Min = min, Max = max };
        dstFlv.Meshes.Add(dstMesh);
    }

    public readonly record struct SlotBundleInput(string ManifestPath, string TexStemPrefix, bool AlphaBlend = false);

    /// Build a complete skinned armor `partsbnd.dcx` (+ optional `_l` LOD) for `Body` (`bd_`),
    /// `Legs` (`lg_`, merging `dwn` hakama + `sho` sandals), or `Arms` (`am_`, gauntlets),
    /// with optional custom Havok 2018 soft cloth injection callback (`clothHook`).
    public static void BuildSlotArmorPartsBnd(
        IReadOnlyList<SlotBundleInput> inputs,
        ArmorSlot slot,
        BinderInput vanillaPartsBndPath,
        BinderInput? vanillaLodPartsBndPath,
        BinderInput vanillaFacePartsBndPath,
        string outPartsBndPath,
        string? outLodPartsBndPath,
        bool isFemale = false,
        Action<BND4, FLVER2, ArmorSlot, bool>? customClothHook = null,
        (byte R, byte G, byte B)? skinCustomizeRgb = null,
        (byte[]? Hi, byte[]? Lo)? fgFaceBndBytes = null,
        string? renameInternalPartStem = null,
        bool appendUncoveredLimbSkin = true,
        bool applyHangingSleeveFlap = true,
        bool preserveNativeSkin = false,
        Func<Vector3, Vector3>? fitPosition = null,
        Action<FLVER2, bool>? prepareSkeleton = null,
        bool applyHangingSleeveBoneSplit = true,
        bool allowDonorMeshNodes = false)
    {
        if (inputs.Count == 0)
            throw new ArgumentException("At least one bundle input is required", nameof(inputs));

        var loadedInputs = inputs
            .Select(inp => (
                Input: inp,
                BundleDir: Path.GetDirectoryName(Path.GetFullPath(inp.ManifestPath))!,
                Bundle: LoadManifest(inp.ManifestPath)))
            .ToList();

        var fcBnd = vanillaFacePartsBndPath.Read();
        var fcFlv = FLVER2.Read(fcBnd.Files.First(f => f.ID == 200).Bytes);
        var fcTpf = TPF.Read(fcBnd.Files.First(f => f.ID == 100).Bytes);
        var fcAlbedoTex = fcTpf.Textures.First(t => t.Name.EndsWith("_a", StringComparison.OrdinalIgnoreCase));
        var fcNormalTex = fcTpf.Textures.FirstOrDefault(t => t.Name.EndsWith("_n", StringComparison.OrdinalIgnoreCase));
        var effectiveSkinRgb = skinCustomizeRgb ?? (189, 148, 123);

        void BuildSingleArmorVariant(BinderInput srcBndPath, string dstBndPath, bool isLod)
        {
            var bnd = srcBndPath.Read();
            var clmEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase));
            var hkxEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));
            CLM2? preservedClm = null;
            bool enableDonorBoneCloth = false;
            if (customClothHook == null)
            {
                if (slot != ArmorSlot.Head && clmEntry != null && hkxEntry != null)
                {
                    var parsedClm = CLM2.Read(clmEntry.Bytes);
                    if (parsedClm.Meshes.All(m => m.Entries.Count == 0))
                    {
                        preservedClm = parsedClm;
                        enableDonorBoneCloth = true;
                    }
                }
                if (!enableDonorBoneCloth)
                {
                    bnd.Files.RemoveAll(f =>
                        f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase) ||
                        f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));
                }
            }

            var tpfEntry = bnd.Files.FirstOrDefault(f => f.ID == 100);
            var flvEntry = bnd.Files.First(f => f.ID == 200);

            TPF tpf;
            if (tpfEntry != null)
            {
                tpf = TPF.Read(tpfEntry.Bytes);
                tpf.Textures.Clear();
            }
            else
            {
                // Vanilla empty base shells like `am_f_0000.partsbnd.dcx` have no ID=100 TPF; create one!
                tpf = new TPF { Platform = TPF.TPFPlatform.PC, Flag2 = 3, Encoding = 1 };
                string tpfName = Path.ChangeExtension(flvEntry.Name, ".tpf");
                tpfEntry = new BinderFile(Binder.FileFlags.Flag1, 100, tpfName, Array.Empty<byte>());
                bnd.Files.Insert(0, tpfEntry);
            }

            var flv = FLVER2.Read(flvEntry.Bytes);
            prepareSkeleton?.Invoke(flv, isLod);
            flv.Materials.Clear();
            flv.GXLists.Clear();
            flv.BufferLayouts.Clear();
            flv.Meshes.Clear();

            flv.GXLists.Add(CreateStandardGxList());
            flv.BufferLayouts.Add(CreateSkinnedArmorLayout());

            var globalMin = new Vector3(float.MaxValue);
            var globalMax = new Vector3(float.MinValue);

            foreach (var (inp, bundleDir, bundle) in loadedInputs)
            {
                for (int mi = 0; mi < bundle.Meshes.Count; mi++)
                {
                    var mSpec = bundle.Meshes[mi];
                    string stem = bundle.Meshes.Count == 1 ? inp.TexStemPrefix : $"{inp.TexStemPrefix}_{mi}";

                    byte[] rawA = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.AlbedoFile));
                    byte[] rawM = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.MetallicFile));
                    byte[] rawN = File.ReadAllBytes(Path.Combine(bundleDir, mSpec.NormalFile));
                    int tw = mSpec.TexWidth, th = mSpec.TexHeight;

                    if (isLod)
                    {
                        (rawA, tw, th) = DdsEncoder.DownsampleRgba2x(rawA, mSpec.TexWidth, mSpec.TexHeight, isNormal: false);
                        (rawM, _, _) = DdsEncoder.DownsampleR82x(rawM, mSpec.TexWidth, mSpec.TexHeight);
                        (rawN, _, _) = DdsEncoder.DownsampleRgba2x(rawN, mSpec.TexWidth, mSpec.TexHeight, isNormal: true);
                    }

                    var (ddsA, mipsA, fmtA) = inp.AlphaBlend
                        ? DdsEncoder.EncodeAlphaAlbedoDds(rawA, tw, th)
                        : DdsEncoder.EncodeAlbedoDds(rawA, tw, th, mSpec.AlphaCutout);
                    var (ddsM, mipsM, fmtM) = DdsEncoder.EncodeMetallicBc4Dds(rawM, tw, th);
                    var (ddsN, mipsN, fmtN) = DdsEncoder.EncodeNormalBc7Dds(rawN, tw, th);

                    tpf.Textures.Add(new TPF.Texture($"{stem}_a", fmtA, 0x00, ddsA, TPF.TPFPlatform.PC) { Mipmaps = mipsA });
                    tpf.Textures.Add(new TPF.Texture($"{stem}_m", fmtM, 0x00, ddsM, TPF.TPFPlatform.PC) { Mipmaps = mipsM });
                    tpf.Textures.Add(new TPF.Texture($"{stem}_n", fmtN, 0x00, ddsN, TPF.TPFPlatform.PC) { Mipmaps = mipsN });

                    int matIdx = flv.Materials.Count;
                    var material = CreateCamsnMaterial(stem, stem, mSpec.AlphaCutout, matIdx);
                    if (inp.AlphaBlend)
                    {
                        material.MTD = ErCamsnAlphaBlendMtd;
                        foreach (var texture in material.Textures)
                            texture.ParamName = texture.ParamName.Replace("C_AMSN__", "C_AMSN__Alpha_", StringComparison.Ordinal);
                    }
                    flv.Materials.Add(material);

                    var (rawVerts, rawIndices) = ReadGeomBin(Path.Combine(bundleDir, mSpec.GeomFile));
                    var flvMesh = new FLVER2.Mesh
                    {
                        MaterialIndex = matIdx,
                        UseBoneWeights = true,
                        Dynamic = 1,
                        NodeIndex = 0,
                        VertexBuffers = [new FLVER2.VertexBuffer(0)],
                        Vertices = new List<FLVER.Vertex>(rawVerts.Count),
                    };

                    var meshMin = new Vector3(float.MaxValue);
                    var meshMax = new Vector3(float.MinValue);

                    var mappedWeights = new QuantizedBoneWeight[rawVerts.Count];
                    var erPositions = new Vector3[rawVerts.Count];
                    var erNormals = new Vector3[rawVerts.Count];
                    var erUvs = new Vector2[rawVerts.Count];
                    for (int vi = 0; vi < rawVerts.Count; vi++)
                    {
                        var rv = rawVerts[vi];
                        var q = BoneMapper.MapAndQuantizeVertexWeights(
                            bundle.Bones, rv.BoneIndices, rv.BoneWeights, flv.Nodes,
                            ffxivPos: rv.Position,
                            enableHavokCloth: customClothHook == null && enableDonorBoneCloth,
                            slot: slot,
                            applyHangingSleeveFlap: applyHangingSleeveFlap,
                            applyHangingSleeveBoneSplit: applyHangingSleeveBoneSplit,
                            allowDonorMeshNodes: allowDonorMeshNodes);
                        mappedWeights[vi] = q;
                        erPositions[vi] = BoneMapper.TransformArmorPosition(
                            rv.Position, q, flv.Nodes, isFemale, slot: slot,
                            applySleeveDrape: slot == ArmorSlot.Body && applyHangingSleeveFlap);
                        if (fitPosition != null)
                            erPositions[vi] = fitPosition(erPositions[vi]);
                        erNormals[vi] = BoneMapper.TransformArmorDirection(rv.Normal);
                        erUvs[vi] = rv.Uv0;
                    }
                    var erTangents = ComputeErAnalyticalTangents(erPositions, erNormals, erUvs, rawIndices);

                    for (int vi = 0; vi < rawVerts.Count; vi++)
                    {
                        var rv = rawVerts[vi];
                        var q = mappedWeights[vi];
                        Vector3 pos = erPositions[vi];
                        Vector3 nrm = erNormals[vi];

                        meshMin = Vector3.Min(meshMin, pos);
                        meshMax = Vector3.Max(meshMax, pos);

                        var fv = new FLVER.Vertex
                        {
                            Position = pos,
                            Normal = nrm,
                            NormalW = 0,
                        };
                        fv.BoneIndices[0] = q.Index0;
                        fv.BoneIndices[1] = q.Index1;
                        fv.BoneIndices[2] = q.Index2;
                        fv.BoneIndices[3] = q.Index3;
                        fv.BoneWeights[0] = q.Weight0 / 255f;
                        fv.BoneWeights[1] = q.Weight1 / 255f;
                        fv.BoneWeights[2] = q.Weight2 / 255f;
                        fv.BoneWeights[3] = q.Weight3 / 255f;

                        fv.Tangents.Add(erTangents[vi]);
                        fv.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
                        fv.UVs.Add(new Vector3(rv.Uv0.X, rv.Uv0.Y, 0f));
                        fv.UVs.Add(new Vector3(rv.Uv1.X, rv.Uv1.Y, 0f));
                        flvMesh.Vertices.Add(fv);
                    }

                    foreach (var fsFlag in StandardWeaponArmorFaceSetFlags)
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
            }

            // Helper that bakes ER face-skin PBR maps ONCE into `tpf` under `C[AMSN]` (NEVER unbound `P[ChrCustomize][Skin].spx`!)
            string? emittedErSkinStem = null;
            string EnsureBakedErSkinTextures()
            {
                if (emittedErSkinStem != null) return emittedErSkinStem;
                emittedErSkinStem = $"{inputs[0].TexStemPrefix}_ERSKIN";
                var (skA, skM, skN) = DdsEncoder.BakeErFaceSkinPbrDds(
                    fcAlbedoTex.Bytes,
                    effectiveSkinRgb,
                    downsampleLod: isLod,
                    fcNormalBc7Dds: fcNormalTex != null ? fcNormalTex.Bytes : ReadOnlySpan<byte>.Empty);
                tpf.Textures.Add(new TPF.Texture($"{emittedErSkinStem}_a", skA.fmt, 0x00, skA.dds, TPF.TPFPlatform.PC) { Mipmaps = skA.mips });
                tpf.Textures.Add(new TPF.Texture($"{emittedErSkinStem}_m", skM.fmt, 0x00, skM.dds, TPF.TPFPlatform.PC) { Mipmaps = skM.mips });
                tpf.Textures.Add(new TPF.Texture($"{emittedErSkinStem}_n", skN.fmt, 0x00, skN.dds, TPF.TPFPlatform.PC) { Mipmaps = skN.mips });
                return emittedErSkinStem;
            }

            // Stitch native ER player skin submeshes on Head/Body (while Arms/Legs use FFXIV's own sculpted
            // `skin.shpk` fingers, shins, and split-toe feet on wooden geta when extracted with `--keep-skin-meshes`!)
            bool hasBundledFfxivSkin = loadedInputs.Any(li =>
                li.Bundle.Meshes.Any(m => m.MtrlPath.Contains("b0001_", StringComparison.OrdinalIgnoreCase)));
            bool hasBundledFfxivFace = loadedInputs.Any(li =>
                li.Bundle.Meshes.Any(m => m.MtrlPath.Contains("_fac_", StringComparison.OrdinalIgnoreCase)));
            switch (preserveNativeSkin ? (ArmorSlot?)null : slot)
            {
                case ArmorSlot.Head:
                {
                    if (hasBundledFfxivFace)
                    {
                        // Keep native ER `#04#` neck visible (`flag04_neck = 0` in `anim_bridge.rs`) so lower neck
                        // uses ER's native `P[ChrCustomize][Skin]` shader seamlessly with bare chest & all armors,
                        // and extend `c0101f0007` face's bottom open neck ring downward with a smooth 2-ring collar
                        // skirt tucked cleanly inside `#04#` (0 sky gap at nape/sides/throat in all animations!).
                        ExtendFaceNeckSkirtToErNeck(flv, fcFlv);
                    }
                    else
                    {
                        string skinStem = EnsureBakedErSkinTextures();
                        AppendSkinSubmeshFromFace(flv, fcFlv, "#04#", "Skin_Neck", skinStem);
                        AppendSkinSubmeshFromFace(flv, fcFlv, "#03#", "Skin_HeadBack", skinStem, maxYFilter: 1.640f);

                        byte[]? fgRaw = isLod ? (fgFaceBndBytes?.Lo ?? fgFaceBndBytes?.Hi) : fgFaceBndBytes?.Hi;
                        if (fgRaw != null && fgRaw.Length > 0)
                        {
                            var fgBnd = BND4.Read(fgRaw);
                            var fgFlvFile = fgBnd.Files.FirstOrDefault(f => f.ID == 200);
                            var fgTpfFile = fgBnd.Files.FirstOrDefault(f => f.ID == 100);
                            if (fgFlvFile != null && fgTpfFile != null)
                            {
                                var fgFlv = FLVER2.Read(fgFlvFile.Bytes);
                                var fgTpf = TPF.Read(fgTpfFile.Bytes);
                                var fgAlb = fgTpf.Textures.FirstOrDefault(t => t.Name.EndsWith("_a", StringComparison.OrdinalIgnoreCase) || t.Name.EndsWith("_a_l", StringComparison.OrdinalIgnoreCase));
                                var fgNrm = fgTpf.Textures.FirstOrDefault(t => t.Name.EndsWith("_n", StringComparison.OrdinalIgnoreCase) || t.Name.EndsWith("_n_l", StringComparison.OrdinalIgnoreCase));
                                if (fgAlb != null)
                                {
                                    string jawStem = $"{inputs[0].TexStemPrefix}_ERJAW";
                                    var (jA, jM, jN) = DdsEncoder.BakeErFgFaceSkinPbrDds(
                                        fgAlb.Bytes,
                                        fgNrm != null ? fgNrm.Bytes : ReadOnlySpan<byte>.Empty,
                                        effectiveSkinRgb,
                                        downsampleLod: isLod && !fgAlb.Name.EndsWith("_l", StringComparison.OrdinalIgnoreCase));
                                    tpf.Textures.Add(new TPF.Texture($"{jawStem}_a", jA.fmt, 0x00, jA.dds, TPF.TPFPlatform.PC) { Mipmaps = jA.mips });
                                    tpf.Textures.Add(new TPF.Texture($"{jawStem}_m", jM.fmt, 0x00, jM.dds, TPF.TPFPlatform.PC) { Mipmaps = jM.mips });
                                    tpf.Textures.Add(new TPF.Texture($"{jawStem}_n", jN.fmt, 0x00, jN.dds, TPF.TPFPlatform.PC) { Mipmaps = jN.mips });
                                    AppendLowerJawFromFgFace(flv, fgFlv, "Skin_LowerJaw", jawStem);
                                }
                            }
                        }
                    }
                    break;
                }
                case ArmorSlot.Body:
                {
                    string skinStem = EnsureBakedErSkinTextures();
                    AppendSkinSubmeshFromFace(flv, fcFlv, "#05#", "Skin_Collar", skinStem);
                    break;
                }
                case ArmorSlot.Arms:
                    if (appendUncoveredLimbSkin && !hasBundledFfxivSkin)
                    {
                        string skinStem = EnsureBakedErSkinTextures();
                        AppendSkinSubmeshFromFace(flv, fcFlv, "#11#", "Skin_Hand_R", skinStem);
                        AppendSkinSubmeshFromFace(flv, fcFlv, "#13#", "Skin_Hand_L", skinStem);
                    }
                    break;
                case ArmorSlot.Legs:
                    if (appendUncoveredLimbSkin && !hasBundledFfxivSkin)
                    {
                        string skinStem = EnsureBakedErSkinTextures();
                        AppendSkinSubmeshFromFace(flv, fcFlv, "#16#", "Skin_Feet", skinStem);
                        AppendSkinSubmeshFromFace(flv, fcFlv, "#15#", "Skin_Shins", skinStem, maxYFilter: 0.175f);
                    }
                    break;
            }

            if (customClothHook != null)
            {
                // Gate b custom Havok 2018 soft cloth hook (injects hclSimClothData + capsule colliders + [cloth] bone weights + 1:1 CLM2)
                customClothHook(bnd, flv, slot, isLod);
            }
            else if (enableDonorBoneCloth && preservedClm != null && clmEntry != null)
            {
                preservedClm.Meshes.Clear();
                for (int m = 0; m < flv.Meshes.Count; m++)
                    preservedClm.Meshes.Add(new CLM2.Mesh());
                clmEntry.Bytes = preservedClm.Write();
            }

            flv.Header.BoundingBoxMin = Vector3.Min(flv.Header.BoundingBoxMin, globalMin);
            flv.Header.BoundingBoxMax = Vector3.Max(flv.Header.BoundingBoxMax, globalMax);

            flvEntry.Bytes = flv.Write();
            tpfEntry.Bytes = tpf.Write();

            if (!string.IsNullOrWhiteSpace(renameInternalPartStem))
            {
                string lodSuf = isLod ? "_L" : "";
                tpfEntry.Name = $@"N:\GR\data\INTERROOT_win64\parts\FullBody\{renameInternalPartStem}\{renameInternalPartStem}{lodSuf}.tpf";
                flvEntry.Name = $@"N:\GR\data\INTERROOT_win64\parts\FullBody\{renameInternalPartStem}\{renameInternalPartStem}{lodSuf}.flver";
            }

            Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(dstBndPath))!);
            bnd.Write(dstBndPath, bnd.Compression);
        }

        BuildSingleArmorVariant(vanillaPartsBndPath, outPartsBndPath, isLod: false);
        if (vanillaLodPartsBndPath != null && outLodPartsBndPath != null)
            BuildSingleArmorVariant(vanillaLodPartsBndPath, outLodPartsBndPath, isLod: true);
    }

    /// Extend the open bottom neck boundary loop of the bundled FFXIV face skin mesh (`*_FAC_0`)
    /// downward by two smooth collar rings that conform to vanilla ER `FC_M_0000 #04#` and tuck
    /// 4mm safely inside `#04#` with matching `Neck`/`Head`/`Spine2` bone weights. Eliminates the
    /// 4–7mm nape sky gap and any baked `Skin_Neck` color mismatch when native ER `#04#` stays visible.
    internal static void ExtendFaceNeckSkirtToErNeck(FLVER2 dstFlv, FLVER2 fcFlv)
    {
        int facMeshIdx = dstFlv.Meshes.FindIndex(m =>
            dstFlv.Materials[m.MaterialIndex].Name.EndsWith("_FAC_0", StringComparison.OrdinalIgnoreCase));
        int fc04Idx = fcFlv.Meshes.FindIndex(m =>
            fcFlv.Materials[m.MaterialIndex].Name == "#04#");
        if (facMeshIdx < 0 || fc04Idx < 0) return;

        var facMesh = dstFlv.Meshes[facMeshIdx];
        var fc04 = fcFlv.Meshes[fc04Idx];
        var fc04TopVerts = fc04.Vertices.Where(v => v.Position.Y >= 1.500f).ToList();
        if (fc04TopVerts.Count == 0) return;

        var baseFs = facMesh.FaceSets.FirstOrDefault(fs => fs.Flags == FLVER2.FaceSet.FSFlags.None) ?? facMesh.FaceSets[0];
        var baseTris = baseFs.Triangulate(true);

        // Canonicalize identical 3D positions so UV seams are not misclassified as open boundaries
        var posKey = new Dictionary<(int, int, int), int>();
        int[] canon = new int[facMesh.Vertices.Count];
        for (int i = 0; i < facMesh.Vertices.Count; i++)
        {
            var p = facMesh.Vertices[i].Position;
            var k = ((int)MathF.Round(p.X * 10000f), (int)MathF.Round(p.Y * 10000f), (int)MathF.Round(p.Z * 10000f));
            if (!posKey.TryGetValue(k, out int cid)) { cid = i; posKey[k] = cid; }
            canon[i] = cid;
        }

        var edgeCount = new Dictionary<(int, int), int>();
        for (int i = 0; i + 2 < baseTris.Count; i += 3)
        {
            int a = canon[baseTris[i]], b = canon[baseTris[i + 1]], c = canon[baseTris[i + 2]];
            if (a == b || b == c || c == a) continue;
            foreach (var (u, v) in new[] { (a, b), (b, c), (c, a) })
            {
                var e = u < v ? (u, v) : (v, u);
                edgeCount[e] = edgeCount.GetValueOrDefault(e) + 1;
            }
        }

        // Collect directed original boundary edges on the bottom neck loop (Y < 1.555m)
        var boundaryEdges = new List<(int A, int B)>();
        for (int i = 0; i + 2 < baseTris.Count; i += 3)
        {
            int i0 = baseTris[i], i1 = baseTris[i + 1], i2 = baseTris[i + 2];
            foreach (var (origA, origB) in new[] { (i0, i1), (i1, i2), (i2, i0) })
            {
                int ca = canon[origA], cb = canon[origB];
                if (ca == cb) continue;
                var e = ca < cb ? (ca, cb) : (cb, ca);
                if (edgeCount.TryGetValue(e, out int cnt) && cnt == 1 &&
                    facMesh.Vertices[origA].Position.Y < 1.555f &&
                    facMesh.Vertices[origB].Position.Y < 1.555f)
                {
                    boundaryEdges.Add((origA, origB));
                }
            }
        }
        if (boundaryEdges.Count == 0) return;

        int fallbackBone = BoneMapper.FindActiveErNodeIndex(dstFlv.Nodes, "Neck", "Head", "Spine2", "Pelvis", "Spine");
        Vector2 neckAxis = new(0f, 0.012f);

        FLVER.Vertex FindNearest04(Vector3 query, IReadOnlyList<FLVER.Vertex> pool)
        {
            FLVER.Vertex best = pool[0];
            float bestD2 = float.MaxValue;
            foreach (var cv in pool)
            {
                float d2 = Vector3.DistanceSquared(cv.Position, query);
                if (d2 < bestD2) { bestD2 = d2; best = cv; }
            }
            return best;
        }

        void RemapAndBlendWeights(FLVER.Vertex dst, FLVER.Vertex? facVert, float facShare, FLVER.Vertex erVert, float erShare)
        {
            var accum = new Dictionary<int, float>(6);
            if (facVert != null && facShare > 0f)
            {
                for (int k = 0; k < 4; k++)
                {
                    float w = facVert.BoneWeights[k];
                    if (w <= 0.0001f) continue;
                    int bi = facVert.BoneIndices[k];
                    if (bi >= 0 && bi < dstFlv.Nodes.Count && !dstFlv.Nodes[bi].Flags.HasFlag(FLVER.Node.NodeFlags.Disabled))
                        accum[bi] = accum.GetValueOrDefault(bi) + w * facShare;
                }
            }
            if (erShare > 0f)
            {
                for (int k = 0; k < 4; k++)
                {
                    float w = erVert.BoneWeights[k];
                    if (w <= 0.0001f) continue;
                    int sbi = erVert.BoneIndices[k];
                    string bName = (sbi >= 0 && sbi < fcFlv.Nodes.Count) ? fcFlv.Nodes[sbi].Name : "Neck";
                    int dbi = BoneMapper.FindActiveErNodeIndex(dstFlv.Nodes, bName);
                    int resolved = (dbi > 0 || dstFlv.Nodes[0].Name.Equals(bName, StringComparison.OrdinalIgnoreCase))
                        ? dbi
                        : fallbackBone;
                    accum[resolved] = accum.GetValueOrDefault(resolved) + w * erShare;
                }
            }
            if (accum.Count == 0) accum[fallbackBone] = 1f;

            var top4 = accum.OrderByDescending(kv => kv.Value).Take(4).ToList();
            float sum = top4.Sum(kv => kv.Value);
            if (sum <= 1e-6f) sum = 1f;
            for (int k = 0; k < 4; k++)
            {
                if (k < top4.Count)
                {
                    dst.BoneIndices[k] = top4[k].Key;
                    dst.BoneWeights[k] = top4[k].Value / sum;
                }
                else
                {
                    dst.BoneIndices[k] = 0;
                    dst.BoneWeights[k] = 0f;
                }
            }
        }

        var ring1Map = new Dictionary<int, int>();
        var ring2Map = new Dictionary<int, int>();

        (int r1, int r2) EnsureSkirtVerts(int origIdx)
        {
            if (ring1Map.TryGetValue(origIdx, out int existing1))
                return (existing1, ring2Map[origIdx]);

            var sv = facMesh.Vertices[origIdx];
            var nTop = FindNearest04(sv.Position, fc04TopVerts);

            float y1 = MathF.Min(sv.Position.Y - 0.008f, nTop.Position.Y - 0.004f);
            float y2 = y1 - 0.012f;

            var n1 = FindNearest04(new Vector3(sv.Position.X, y1, sv.Position.Z), fc04.Vertices);
            var n2 = FindNearest04(new Vector3(sv.Position.X, y2, sv.Position.Z), fc04.Vertices);

            Vector2 rad1 = new(n1.Position.X - neckAxis.X, n1.Position.Z - neckAxis.Y);
            Vector2 out1 = rad1.LengthSquared() > 1e-8f ? Vector2.Normalize(rad1) : Vector2.UnitY;
            Vector2 rad2 = new(n2.Position.X - neckAxis.X, n2.Position.Z - neckAxis.Y);
            Vector2 out2 = rad2.LengthSquared() > 1e-8f ? Vector2.Normalize(rad2) : out1;

            // Ring 1 conforms cleanly onto `#04#`'s contour (+0.5mm outward so it closes the nape/side seam without overhang)
            Vector3 p1 = new(n1.Position.X + out1.X * 0.0005f, y1, n1.Position.Z + out1.Y * 0.0005f);
            // Ring 2 descends 12mm further and tucks 4.0mm safely INSIDE `#04#`
            Vector3 p2 = new(n2.Position.X - out2.X * 0.0040f, y2, n2.Position.Z - out2.Y * 0.0040f);

            Vector3 nrm1 = sv.Normal + n1.Normal;
            nrm1 = nrm1.LengthSquared() > 1e-8f ? Vector3.Normalize(nrm1) : Vector3.Normalize(new Vector3(out1.X, 0f, out1.Y));
            Vector3 nrm2 = n2.Normal.LengthSquared() > 1e-8f ? Vector3.Normalize(n2.Normal) : nrm1;

            FLVER.Vertex MakeVert(Vector3 pos, Vector3 nrm, FLVER.Vertex? facBlend, float facW, FLVER.Vertex erRef, float erW)
            {
                var dv = new FLVER.Vertex { Position = pos, Normal = nrm, NormalW = 0 };
                RemapAndBlendWeights(dv, facBlend, facW, erRef, erW);
                dv.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
                var uv0 = sv.UVs.Count > 0 ? sv.UVs[0] : Vector3.Zero;
                var uv1 = sv.UVs.Count > 1 ? sv.UVs[1] : uv0;
                dv.UVs.Add(new Vector3(uv0.X, uv0.Y, 0f));
                dv.UVs.Add(new Vector3(uv1.X, uv1.Y, 0f));
                return dv;
            }

            int idx1 = facMesh.Vertices.Count;
            facMesh.Vertices.Add(MakeVert(p1, nrm1, sv, 0.50f, n1, 0.50f));
            int idx2 = facMesh.Vertices.Count;
            facMesh.Vertices.Add(MakeVert(p2, nrm2, null, 0f, n2, 1.0f));

            ring1Map[origIdx] = idx1;
            ring2Map[origIdx] = idx2;
            return (idx1, idx2);
        }

        var extraTris = new List<int>(boundaryEdges.Count * 12);
        foreach (var (a, b) in boundaryEdges)
        {
            var (a1, a2) = EnsureSkirtVerts(a);
            var (b1, b2) = EnsureSkirtVerts(b);
            // Adjacent quad traverses shared edge in opposite direction (`b -> a`) to preserve exact outward winding
            extraTris.Add(b);  extraTris.Add(a);  extraTris.Add(a1);
            extraTris.Add(b);  extraTris.Add(a1); extraTris.Add(b1);
            extraTris.Add(b1); extraTris.Add(a1); extraTris.Add(a2);
            extraTris.Add(b1); extraTris.Add(a2); extraTris.Add(b2);
        }

        foreach (var fs in facMesh.FaceSets)
            fs.Indices.AddRange(extraTris);

        // Recompute analytical tangents cleanly across the updated mesh (including the new 2-ring skirt)
        var allTris = facMesh.FaceSets[0].Indices;
        var posArr = facMesh.Vertices.Select(v => v.Position).ToArray();
        var nrmArr = facMesh.Vertices.Select(v => v.Normal).ToArray();
        var uvArr = facMesh.Vertices.Select(v => new Vector2(v.UVs[0].X, v.UVs[0].Y)).ToArray();
        var tans = ComputeErAnalyticalTangents(posArr, nrmArr, uvArr, allTris);
        var min = new Vector3(float.MaxValue);
        var max = new Vector3(float.MinValue);
        for (int vi = 0; vi < facMesh.Vertices.Count; vi++)
        {
            facMesh.Vertices[vi].Tangents.Clear();
            facMesh.Vertices[vi].Tangents.Add(tans[vi]);
            min = Vector3.Min(min, facMesh.Vertices[vi].Position);
            max = Vector3.Max(max, facMesh.Vertices[vi].Position);
        }
        facMesh.BoundingBox = new FLVER2.Mesh.BoundingBoxes { Min = min, Max = max };
    }

    public static void BuildArmorPartsBnd(
        string topManifestPath,
        BinderInput vanillaPartsBndPath,
        BinderInput? vanillaLodPartsBndPath,
        BinderInput vanillaFacePartsBndPath,
        string outPartsBndPath,
        string? outLodPartsBndPath,
        bool isFemale = false)
    {
        string stem = isFemale ? "FFXIV_C0201E0377_TOP" : "FFXIV_C0101E0377_TOP";
        BuildSlotArmorPartsBnd(
            [new SlotBundleInput(topManifestPath, stem)],
            ArmorSlot.Body,
            vanillaPartsBndPath,
            vanillaLodPartsBndPath,
            vanillaFacePartsBndPath,
            outPartsBndPath,
            outLodPartsBndPath,
            isFemale: isFemale);
    }
}
