using System.Buffers.Binary;
using System.Numerics;
using System.Text.Json;
using SoulsFormats;

namespace PartsConverter;

internal sealed record CodexPoseSpec(
    float Scale,
    Dictionary<string, float[]> OpenBoneMatrices,
    Dictionary<string, float[]> ClosedBoneMatrices,
    float[] OpenTransform,
    float[] ClosedTransform,
    CodexDummySpec[] OpenDummies);

internal sealed record CodexDummySpec(
    short Id,
    float[] Position,
    float[] Forward,
    float[] Upward);

internal static class W12aCodexBuilder
{
    private const string TexStemPrefix = "FFXIV_W1753B0001";
    private static readonly string[] PartNames = ["wp_a_9330.partsbnd.dcx", "wp_a_9330_l.partsbnd.dcx"];

    public static void InspectSealAbsorp(string regPath)
    {
        var bnd = SFUtil.DecryptERRegulation(regPath);
        byte[] wepBytes = bnd.Files.Single(f => f.Name.EndsWith("EquipParamWeapon.param", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray();
        byte[] absBytes = bnd.Files.Single(f => f.Name.EndsWith("WepAbsorpPosParam.param", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray();

        // Parse raw PARAM row headers directly (no XML paramdef required):
        // ER PARAM v3+ header: rowCount at 0x0A (u16), dataOffset at 0x00, row entries start at 0x40 (stride 24: i64 id, i64 dataOff, i64 nameOff)
        static Dictionary<long, byte[]> ReadParamRows(byte[] raw)
        {
            ushort count = BinaryPrimitives.ReadUInt16LittleEndian(raw.AsSpan(0x0A, 2));
            long dataStart = BinaryPrimitives.ReadInt64LittleEndian(raw.AsSpan(0x40 + 8, 8));
            int rowSize = count >= 2
                ? (int)(BinaryPrimitives.ReadInt64LittleEndian(raw.AsSpan(0x40 + 24 + 8, 8)) - dataStart)
                : raw.Length - (int)dataStart;
            var map = new Dictionary<long, byte[]>(count);
            for (int i = 0; i < count; i++)
            {
                int e = 0x40 + i * 24;
                long id = BinaryPrimitives.ReadInt64LittleEndian(raw.AsSpan(e, 8));
                long off = BinaryPrimitives.ReadInt64LittleEndian(raw.AsSpan(e + 8, 8));
                if (off > 0 && off + rowSize <= raw.Length)
                    map[id] = raw.AsSpan((int)off, rowSize).ToArray();
            }
            return map;
        }

        var wepRows = ReadParamRows(wepBytes);
        var absRows = ReadParamRows(absBytes);
        Console.WriteLine($"[INFO] EquipParamWeapon rows={wepRows.Count}, WepAbsorpPosParam rows={absRows.Count}");

        // Inspect Katana (9000000 Uchigatana), Rapier (5020000), Finger Seal (34000000) and other 34xxxxxx seals
        // In ER EquipParamWeapon: equipModelId is u16 at +0x126? Let's print known row IDs from WepAbsorpPosParam directly:
        // Also find WepAbsorpPosParam rows for seals by scanning EquipParamWeapon for 34000000..34090000
        // WepAbsorpPosParam layout (WEP_ABSORP_POS_PARAM_ST):
        //   +0x04 hangPosType (u8), +0x05 isSkeletonBind (u8)
        //   +0x08 right_0 (i16), +0x0A left_0, +0x0C both_0, +0x0E leftHang_0, +0x10 rightHang_0
        //   +0x12 right_1 (i16), +0x14 left_1, +0x16 both_1, +0x18 leftHang_1, +0x1A rightHang_1
        //   +0x30 wepInvisibleType_0..3 (4*u8)
        //   +0x34 leftBoth_0..3 (4*i16)
        //   +0x3C dispPosType_right_0, left_0, rightBoth_0, leftBoth_0, rightHang_0, leftHang_0 (6*u8)
        //   +0x42 dispPosType_right_1, left_1, rightBoth_1, leftBoth_1, rightHang_1, leftHang_1 (6*u8)
        static void DumpAbsorp(long id, byte[] r)
        {
            short r0 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x08, 2));
            short l0 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x0A, 2));
            short b0 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x0C, 2));
            short lh0 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x0E, 2));
            short rh0 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x10, 2));
            short r1 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x12, 2));
            short l1 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x14, 2));
            short b1 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x16, 2));
            short lh1 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x18, 2));
            short rh1 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x1A, 2));
            byte inv0 = r[0x30], inv1 = r[0x31];
            short lb0 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x34, 2));
            short lb1 = BinaryPrimitives.ReadInt16LittleEndian(r.AsSpan(0x36, 2));
            byte dr0 = r[0x3C], dl0 = r[0x3D], db0 = r[0x3E], dlb0 = r[0x3F], drh0 = r[0x40], dlh0 = r[0x41];
            byte dr1 = r[0x42], dl1 = r[0x43], db1 = r[0x44], dlb1 = r[0x45], drh1 = r[0x46], dlh1 = r[0x47];
            Console.WriteLine(
                $"  WepAbsorp[{id,3}]: hang={r[4]} skel={r[5]} " +
                $"M0(r={r0},l={l0},b={b0},lb={lb0},rh={rh0},lh={lh0},inv={inv0},disp={dr0}/{dl0}/{db0}/{dlb0}/{drh0}/{dlh0}) " +
                $"M1(r={r1},l={l1},b={b1},lb={lb1},rh={rh1},lh={lh1},inv={inv1},disp={dr1}/{dl1}/{db1}/{dlb1}/{drh1}/{dlh1})");
        }

        // Locate wepType & wepAbsorpPosId offsets in EquipParamWeapon by comparing Uchigatana(9000000: wepType=13, absorp=29),
        // Rapier(5020000: wepType=15, absorp=27), Finger Seal(34000000: wepType=61)
        if (wepRows.TryGetValue(9000000, out var uchi) && wepRows.TryGetValue(5020000, out var rap) && wepRows.TryGetValue(34000000, out var seal))
        {
            for (int off = 0; off + 4 <= uchi.Length; off += 2)
            {
                if (BinaryPrimitives.ReadInt32LittleEndian(uchi.AsSpan(off, 4)) == 29 &&
                    BinaryPrimitives.ReadInt32LittleEndian(rap.AsSpan(off, 4)) == 27)
                {
                    int sealAbs = BinaryPrimitives.ReadInt32LittleEndian(seal.AsSpan(off, 4));
                    Console.WriteLine($"  Candidate absorpPosId i32 @+0x{off:X}: uchi=29 rap=27 fingerSeal={sealAbs}");
                }
            }
            for (int off = 0; off < uchi.Length; off++)
            {
                if (uchi[off] == 13 && rap[off] == 15 && seal[off] == 61)
                    Console.WriteLine($"  Candidate wepType u8 @+0x{off:X}");
            }
        }
        // Dump known interesting rows + all seal rows
        foreach (long id in new long[] { 27, 29, 44, 45, 55, 56, 57, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 80, 81, 82, 83, 84, 85, 90, 91, 92, 95, 96, 100, 101 })
        {
            if (absRows.TryGetValue(id, out var row))
                DumpAbsorp(id, row);
        }
        // Print all unique absorp IDs used by wepType==61 (checking +0xD9 or detected offset)
        if (wepRows.TryGetValue(34000000, out var fs))
        {
            int wepTypeOff = -1, absOff = -1;
            var u = wepRows[9000000]; var r = wepRows[5020000];
            for (int o = 0; o < u.Length; o++) if (u[o] == 13 && r[o] == 15 && fs[o] == 61) { wepTypeOff = o; break; }
            for (int o = 0; o + 4 <= u.Length; o += 2)
                if (BinaryPrimitives.ReadInt32LittleEndian(u.AsSpan(o, 4)) == 29 && BinaryPrimitives.ReadInt32LittleEndian(r.AsSpan(o, 4)) == 27)
                { absOff = o; break; }
            if (wepTypeOff >= 0 && absOff >= 0)
            {
                var sealAbsIds = new SortedSet<int>();
                foreach (var (wid, row) in wepRows.OrderBy(kv => kv.Key))
                {
                    if (row[wepTypeOff] == 61 && wid % 10000 == 0)
                    {
                        int aid = BinaryPrimitives.ReadInt32LittleEndian(row.AsSpan(absOff, 4));
                        sealAbsIds.Add(aid);
                        Console.WriteLine($"  Seal weapon {wid}: absorp={aid}");
                    }
                }
                Console.WriteLine("Unique Sacred Seal WepAbsorpPosParam rows:");
                foreach (int aid in sealAbsIds)
                    if (absRows.TryGetValue(aid, out var ar))
                        DumpAbsorp(aid, ar);
            }
        }
    }

    public static void Build(
        string bundleManifestPath,
        string poseSpecPath,
        BinderInput vanillaHiPath,
        BinderInput vanillaLoPath,
        string outHiPath,
        string outLoPath)
    {
        var opts = new JsonSerializerOptions { PropertyNameCaseInsensitive = true };
        var poseSpec = JsonSerializer.Deserialize<CodexPoseSpec>(File.ReadAllText(poseSpecPath), opts)
            ?? throw new InvalidDataException($"Failed to parse codex pose spec: {poseSpecPath}");
        string bundleDir = Path.GetDirectoryName(Path.GetFullPath(bundleManifestPath))!;
        var bundle = FlverBuilder.LoadManifest(bundleManifestPath);

        Matrix4x4 openMat = ParseRowMajorMat4(poseSpec.OpenTransform);
        Matrix4x4 closedMat = ParseRowMajorMat4(poseSpec.ClosedTransform);
        var openSkin = poseSpec.OpenBoneMatrices.ToDictionary(kv => kv.Key, kv => ParseRowMajorMat4(kv.Value));
        var closedSkin = poseSpec.ClosedBoneMatrices.ToDictionary(kv => kv.Key, kv => ParseRowMajorMat4(kv.Value));

        void BuildVariant(BinderInput srcBndPath, string dstBndPath, bool isLod)
        {
            var bnd = srcBndPath.Read();
            foreach (var f in bnd.Files)
            {
                if (f.Name.Contains("WP_A_0250", StringComparison.OrdinalIgnoreCase))
                    f.Name = f.Name.Replace("WP_A_0250", "WP_A_9330", StringComparison.OrdinalIgnoreCase);
            }

            var tpfEntry = bnd.Files.Single(f => f.ID == 100);
            var openEntry = bnd.Files.Single(f => f.ID == 200);
            var closedEntry = bnd.Files.Single(f => f.ID == 201);

            var tpf = TPF.Read(tpfEntry.Bytes);
            tpf.Textures.Clear();

            // Encode shared textures ONCE for both open (Model 0) and closed (Model 1) codex FLVERs.
            var meshStems = new string[bundle.Meshes.Count];
            for (int mi = 0; mi < bundle.Meshes.Count; mi++)
            {
                var mSpec = bundle.Meshes[mi];
                string stem = bundle.Meshes.Count == 1 ? TexStemPrefix : $"{TexStemPrefix}_{mi}";
                meshStems[mi] = stem;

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

                var (ddsA, mipsA, fmtA) = DdsEncoder.EncodeAlbedoDds(rawA, tw, th, mSpec.AlphaCutout);
                var (ddsM, mipsM, fmtM) = DdsEncoder.EncodeMetallicBc4Dds(rawM, tw, th);
                var (ddsN, mipsN, fmtN) = DdsEncoder.EncodeNormalBc7Dds(rawN, tw, th);

                tpf.Textures.Add(new TPF.Texture($"{stem}_a", fmtA, 0x00, ddsA, TPF.TPFPlatform.PC) { Mipmaps = mipsA });
                tpf.Textures.Add(new TPF.Texture($"{stem}_m", fmtM, 0x00, ddsM, TPF.TPFPlatform.PC) { Mipmaps = mipsM });
                tpf.Textures.Add(new TPF.Texture($"{stem}_n", fmtN, 0x00, ddsN, TPF.TPFPlatform.PC) { Mipmaps = mipsN });
            }

            var openFlv = FLVER2.Read(openEntry.Bytes);
            PopulateSkinnedCodexFlver(openFlv, bundle, bundleDir, meshStems, openSkin, openMat);
            // Only the book's three EID bind points belong on Model 0.
            openFlv.Dummies.Clear();
            foreach (var ds in poseSpec.OpenDummies)
            {
                openFlv.Dummies.Add(new FLVER.Dummy
                {
                    ReferenceID = ds.Id,
                    Position = new Vector3(ds.Position[0], ds.Position[1], ds.Position[2]),
                    Forward = Vector3.Normalize(new Vector3(ds.Forward[0], ds.Forward[1], ds.Forward[2])),
                    Upward = Vector3.Normalize(new Vector3(ds.Upward[0], ds.Upward[1], ds.Upward[2])),
                    UseUpwardVector = true,
                    ParentBoneIndex = -1,
                    AttachBoneIndex = 0,
                });
            }
            RemoveUnusedOpenNodes(openFlv);
            openEntry.Bytes = openFlv.Write();

            var closedFlv = FLVER2.Read(closedEntry.Bytes);
            PopulateSkinnedCodexFlver(closedFlv, bundle, bundleDir, meshStems, closedSkin, closedMat);
            closedFlv.Dummies.Clear();
            closedEntry.Bytes = closedFlv.Write();

            tpfEntry.Bytes = tpf.Write();
            Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(dstBndPath))!);
            bnd.Write(dstBndPath, bnd.Compression);
        }

        BuildVariant(vanillaHiPath, outHiPath, isLod: false);
        BuildVariant(vanillaLoPath, outLoPath, isLod: true);

        VerifyCodexReadback(outHiPath, bundle, poseSpec.OpenDummies, isLod: false);
        VerifyCodexReadback(outLoPath, bundle, poseSpec.OpenDummies, isLod: true);
    }

    public static void RebuildLocalAttachmentsInPlace(string parts) =>
        W12cR2Parts.BuildAndPublish(parts, PartNames, stage => RebuildLocalAttachments(parts, stage));

    public static void RebuildLocalAttachments(string input, string outputDirectory)
    {
        Directory.CreateDirectory(outputDirectory);
        if (PartNames.Any(name => File.Exists(Path.Combine(outputDirectory, name))))
            throw new IOException("A 9330 repair destination already exists.");
        foreach (string name in PartNames)
        {
            var binder = BND4.Read(Path.Combine(input, name));
            var entry = binder.Files.Single(f => f.ID == 200);
            var model = FLVER2.Read(entry.Bytes);
            var bookDummies = model.Dummies.Where(d => d.ReferenceID is 3 or 4 or 5).ToArray();
            int beforeDummies = model.Dummies.Count;
            int beforeNodes = model.Nodes.Count;
            model.Dummies.Clear();
            model.Dummies.AddRange(bookDummies);
            RemoveUnusedOpenNodes(model);
            entry.Bytes = model.Write();
            string output = Path.Combine(outputDirectory, name);
            binder.Write(output, binder.Compression);
            var packaged = BND4.Read(output);
            var result = FLVER2.Read(packaged.Files.Single(f => f.ID == 200).Bytes);
            VerifyAttachments(result, FLVER2.Read(packaged.Files.Single(f => f.ID == 201).Bytes));
            if (!result.Dummies.Zip(bookDummies).All(pair => pair.First.ReferenceID == pair.Second.ReferenceID
                    && pair.First.Position == pair.Second.Position && pair.First.Forward == pair.Second.Forward
                    && pair.First.Upward == pair.Second.Upward)
                || !packaged.Files.Where(f => f.ID != 200)
                    .Zip(binder.Files.Where(f => f.ID != 200)).All(pair => pair.First.Bytes.Span.SequenceEqual(pair.Second.Bytes.Span))
                || !entry.Bytes.Span.SequenceEqual(packaged.Files.Single(f => f.ID == 200).Bytes.Span))
                throw new InvalidDataException($"{name} book attachment, model, or texture changed during packaging.");
            Console.WriteLine($"{name} open dummies {beforeDummies} -> {result.Dummies.Count}, nodes {beforeNodes} -> {result.Nodes.Count}; closed dummies 0; no RefID 100/301.");
        }
    }

    private static bool OnlyRootReferenced(FLVER2 model) =>
        model.Meshes.All(mesh => mesh.NodeIndex == 0 && mesh.BoneIndices.All(index => index == 0)
            && mesh.Vertices.All(vertex => vertex.NormalW == 0
                && Enumerable.Range(0, 4).All(i => vertex.BoneIndices[i] == 0)))
        && model.Dummies.All(dummy => dummy.AttachBoneIndex == 0 && dummy.ParentBoneIndex == -1);

    private static void RemoveUnusedOpenNodes(FLVER2 model)
    {
        if (model.Nodes.Count == 0 || !OnlyRootReferenced(model))
            throw new InvalidDataException("The open book has non-root skinning or attachment references.");
        model.Nodes.RemoveRange(1, model.Nodes.Count - 1);
        var root = model.Nodes[0];
        root.ParentIndex = root.FirstChildIndex = root.NextSiblingIndex = root.PreviousSiblingIndex = -1;
        model.Skeletons.BaseSkeleton = [new(0) { ParentIndex = -1, FirstChildIndex = -1, NextSiblingIndex = -1, PreviousSiblingIndex = -1 }];
        model.Skeletons.AllSkeletons = [new(0) { ParentIndex = -1, FirstChildIndex = -1, NextSiblingIndex = -1, PreviousSiblingIndex = -1 }];
    }

    private static void VerifyAttachments(FLVER2 openFlv, FLVER2 closedFlv)
    {
        if (!openFlv.Dummies.Select(d => (int)d.ReferenceID).Order().SequenceEqual([3, 4, 5])
            || openFlv.Nodes.Count != 1 || !OnlyRootReferenced(openFlv) || closedFlv.Dummies.Count != 0)
            throw new InvalidDataException("Codex readback found unexpected weapon dummies or bone references.");
    }

    private static void PopulateSkinnedCodexFlver(
        FLVER2 flv,
        IntermediateBundle bundle,
        string bundleDir,
        string[] meshStems,
        Dictionary<string, Matrix4x4> boneSkinMats,
        Matrix4x4 modelTransform)
    {
        flv.Materials.Clear();
        flv.GXLists.Clear();
        flv.BufferLayouts.Clear();
        flv.Meshes.Clear();

        flv.GXLists.Add(FlverBuilder.CreateStandardGxList());
        flv.BufferLayouts.Add(FlverBuilder.CreateStaticWeaponLayout());

        var globalMin = new Vector3(float.MaxValue);
        var globalMax = new Vector3(float.MinValue);

        for (int mi = 0; mi < bundle.Meshes.Count; mi++)
        {
            var mSpec = bundle.Meshes[mi];
            string stem = meshStems[mi];
            flv.Materials.Add(FlverBuilder.CreateCamsnMaterial(stem, stem, mSpec.AlphaCutout, mi));

            var (rawVerts, rawIndices) = FlverBuilder.ReadGeomBin(Path.Combine(bundleDir, mSpec.GeomFile));
            var flvMesh = new FLVER2.Mesh
            {
                MaterialIndex = mi,
                UseBoneWeights = false,
                Dynamic = 0,
                NodeIndex = 0,
                VertexBuffers = [new FLVER2.VertexBuffer(0)],
                Vertices = new List<FLVER.Vertex>(rawVerts.Count),
            };

            var erPositions = new Vector3[rawVerts.Count];
            var erNormals = new Vector3[rawVerts.Count];
            var erUvs = new Vector2[rawVerts.Count];

            for (int vi = 0; vi < rawVerts.Count; vi++)
            {
                var rv = rawVerts[vi];
                Vector3 sp = Vector3.Zero;
                Vector3 sn = Vector3.Zero;
                float wSum = 0f;
                for (int k = 0; k < 8; k++)
                {
                    float w = rv.BoneWeights[k];
                    if (w <= 1e-6f) continue;
                    string bName = rv.BoneIndices[k] < bundle.Bones.Count ? bundle.Bones[rv.BoneIndices[k]] : "n_hara";
                    Matrix4x4 bm = boneSkinMats.TryGetValue(bName, out var found) ? found : Matrix4x4.Identity;
                    sp += w * TransformPoint(bm, rv.Position);
                    sn += w * TransformNormal(bm, rv.Normal);
                    wSum += w;
                }
                if (wSum > 1e-6f)
                {
                    sp /= wSum;
                    sn /= wSum;
                }
                else
                {
                    sp = rv.Position;
                    sn = rv.Normal;
                }

                erPositions[vi] = TransformPoint(modelTransform, sp);
                Vector3 tn = TransformNormal(modelTransform, sn);
                erNormals[vi] = tn.LengthSquared() > 1e-10f ? Vector3.Normalize(tn) : Vector3.UnitY;
                erUvs[vi] = rv.Uv0;
            }

            var erTangents = FlverBuilder.ComputeErAnalyticalTangents(erPositions, erNormals, erUvs, rawIndices);
            var meshMin = new Vector3(float.MaxValue);
            var meshMax = new Vector3(float.MinValue);

            for (int vi = 0; vi < rawVerts.Count; vi++)
            {
                var rv = rawVerts[vi];
                Vector3 pos = erPositions[vi];
                meshMin = Vector3.Min(meshMin, pos);
                meshMax = Vector3.Max(meshMax, pos);

                var fv = new FLVER.Vertex
                {
                    Position = pos,
                    Normal = erNormals[vi],
                    NormalW = 0,
                };
                fv.Tangents.Add(erTangents[vi]);
                fv.Colors.Add(new FLVER.VertexColor(1f, 1f, 1f, 1f));
                fv.UVs.Add(new Vector3(rv.Uv0.X, rv.Uv0.Y, 0f));
                fv.UVs.Add(new Vector3(rv.Uv1.X, rv.Uv1.Y, 0f));
                flvMesh.Vertices.Add(fv);
            }

            foreach (var fsFlag in FlverBuilder.StandardWeaponArmorFaceSetFlags)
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
            flv.Header.BoundingBoxMin = globalMin;
            flv.Header.BoundingBoxMax = globalMax;
            if (flv.Nodes.Count > 0)
            {
                flv.Nodes[0].BoundingBoxMin = globalMin;
                flv.Nodes[0].BoundingBoxMax = globalMax;
            }
        }
    }

    private static void VerifyCodexReadback(string partsPath, IntermediateBundle bundle, CodexDummySpec[] expectedDummies, bool isLod)
    {
        var bnd = BND4.Read(partsPath);
        var tpf = TPF.Read(bnd.Files.Single(f => f.ID == 100).Bytes);
        var openFlv = FLVER2.Read(bnd.Files.Single(f => f.ID == 200).Bytes);
        var closedFlv = FLVER2.Read(bnd.Files.Single(f => f.ID == 201).Bytes);
        VerifyAttachments(openFlv, closedFlv);

        int expectedVerts = bundle.Meshes.Sum(m => m.VertexCount);
        int expectedTris = bundle.Meshes.Sum(m => m.IndexCount) / 3;
        int expectedTex = bundle.Meshes.Count * 3;
        if (tpf.Textures.Count != expectedTex)
            throw new InvalidDataException($"Expected {expectedTex} shared TPF textures, got {tpf.Textures.Count}");

        foreach (var tex in tpf.Textures)
        {
            uint dxgi = BinaryPrimitives.ReadUInt32LittleEndian(tex.Bytes.AsSpan(128, 4));
            if (tex.Name.EndsWith("_a") && dxgi != 72u)
                throw new InvalidDataException($"Albedo {tex.Name} expected DXGI 72 (BC1_UNORM_SRGB), got {dxgi}");
            if (tex.Name.EndsWith("_m") && dxgi != 80u)
                throw new InvalidDataException($"Metallic {tex.Name} expected DXGI 80 (BC4_UNORM), got {dxgi}");
            if (tex.Name.EndsWith("_n") && dxgi != 98u)
                throw new InvalidDataException($"Normal {tex.Name} expected DXGI 98 (BC7_UNORM), got {dxgi}");
        }

        foreach (var (label, flv) in new[] { ("Model0-Open", openFlv), ("Model1-Closed", closedFlv) })
        {
            if (flv.Header.Version != 0x2001A)
                throw new InvalidDataException($"{label} FLVER version mismatch: 0x{flv.Header.Version:X}");
            int gotVerts = flv.Meshes.Sum(m => m.Vertices.Count);
            int gotTris = flv.Meshes.Sum(m => m.FaceSets[0].Indices.Count / 3);
            if (gotVerts != expectedVerts || gotTris != expectedTris)
                throw new InvalidDataException($"{label} geometry mismatch: verts {gotVerts}!={expectedVerts}, tris {gotTris}!={expectedTris}");
            int badTanW = 0, badNrm = 0;
            foreach (var mesh in flv.Meshes)
            {
                foreach (var v in mesh.Vertices)
                {
                    if (MathF.Abs(v.Normal.Length() - 1f) > 0.05f) badNrm++;
                    float tw = v.Tangents[0].W;
                    if (MathF.Abs(MathF.Abs(tw) - 1f) > 0.05f) badTanW++;
                }
            }
            if (badNrm > 0 || badTanW > 0)
                throw new InvalidDataException($"{label} vertex audit failed: badNrm={badNrm}, badTanW={badTanW}");
            Console.WriteLine(
                $"  [PASS] {Path.GetFileName(partsPath)} {label}: {gotVerts} verts, {gotTris} tris, " +
                $"bbox=[{flv.Header.BoundingBoxMin.X:F3},{flv.Header.BoundingBoxMin.Y:F3},{flv.Header.BoundingBoxMin.Z:F3}].." +
                $"[{flv.Header.BoundingBoxMax.X:F3},{flv.Header.BoundingBoxMax.Y:F3},{flv.Header.BoundingBoxMax.Z:F3}], " +
                $"dummies={flv.Dummies.Count}, badNrm=0, badTanW=0");
        }

        foreach (var exp in expectedDummies)
        {
            var got = openFlv.Dummies.Single(d => d.ReferenceID == exp.Id);
            var expPos = new Vector3(exp.Position[0], exp.Position[1], exp.Position[2]);
            if (Vector3.Distance(got.Position, expPos) > 1e-4f || got.AttachBoneIndex != 0 || got.ParentBoneIndex != -1)
                throw new InvalidDataException($"Model0 BPID {exp.Id} readback mismatch: got {got.Position} vs {expPos}");
        }
        Console.WriteLine(
            $"[PASS] Verified {Path.GetFileName(partsPath)} ({new FileInfo(partsPath).Length} B, lod={isLod}): " +
            $"{tpf.Textures.Count} shared TPF (BC1_SRGB/BC4/BC7), BPIDs {string.Join(",", expectedDummies.Select(d => d.Id))} intact.");
    }

    private static Matrix4x4 ParseRowMajorMat4(float[] m)
    {
        if (m.Length != 16)
            throw new InvalidDataException($"Expected 16 floats for 4x4 matrix, got {m.Length}");
        // Store row-major 4x4 directly so M11..M44 map cleanly to TransformPoint/TransformNormal
        return new Matrix4x4(
            m[0], m[1], m[2], m[3],
            m[4], m[5], m[6], m[7],
            m[8], m[9], m[10], m[11],
            m[12], m[13], m[14], m[15]);
    }

    private static Vector3 TransformPoint(Matrix4x4 m, Vector3 v) => new(
        m.M11 * v.X + m.M12 * v.Y + m.M13 * v.Z + m.M14,
        m.M21 * v.X + m.M22 * v.Y + m.M23 * v.Z + m.M24,
        m.M31 * v.X + m.M32 * v.Y + m.M33 * v.Z + m.M34);

    private static Vector3 TransformNormal(Matrix4x4 m, Vector3 n)
    {
        // Use inverse-transpose of the upper 3x3 linear block for exact normal transformation under uniform scale + reflection.
        float a = m.M11, b = m.M12, c = m.M13;
        float d = m.M21, e = m.M22, f = m.M23;
        float g = m.M31, h = m.M32, i = m.M33;
        // Cofactor matrix = det * (M^-1)^T; divide by det sign? Wait: for a reflection (det < 0),
        // cross(M*e1, M*e2) = det(M) * (M^-1)^T * cross(e1, e2), so multiplying normal by (M^-1)^T directly
        // maps outward FFXIV normal to outward ER normal (matching TransformWeaponDirection(x,-y,z) where det=-1)!
        float c11 = e * i - f * h, c12 = -(d * i - f * g), c13 = d * h - e * g;
        float c21 = -(b * i - c * h), c22 = a * i - c * g, c23 = -(a * h - b * g);
        float c31 = b * f - c * e, c32 = -(a * f - c * d), c33 = a * e - b * d;
        float det = a * c11 + b * c12 + c * c13;
        float invDet = MathF.Abs(det) > 1e-12f ? 1f / det : 1f;
        return new Vector3(
            (c11 * n.X + c12 * n.Y + c13 * n.Z) * invDet,
            (c21 * n.X + c22 * n.Y + c23 * n.Z) * invDet,
            (c31 * n.X + c32 * n.Y + c33 * n.Z) * invDet);
    }
}
