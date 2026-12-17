using System.Numerics;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

namespace PartsConverter;

public static class ClothInspector
{
    public static void InspectAllVanillaDonors(string repoRoot)
    {
        string vanDir = Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\parts");
        string[] parts =
        [
            "bd_m_1361.partsbnd.dcx",
            "bd_m_1360.partsbnd.dcx",
            "lg_m_1360.partsbnd.dcx",
            "am_m_1360.partsbnd.dcx",
            "lg_f_0000.partsbnd.dcx",
            "am_f_0000.partsbnd.dcx",
            "bd_m_1710.partsbnd.dcx",
            "bd_m_1760.partsbnd.dcx",
            "bd_m_1800.partsbnd.dcx",
            "lg_m_1710.partsbnd.dcx",
            "lg_m_1760.partsbnd.dcx",
            "lg_m_1800.partsbnd.dcx",
        ];

        var ser = new HavokBinarySerializer();
        foreach (string name in parts)
        {
            string p = Path.Combine(vanDir, name);
            if (!File.Exists(p)) { Console.WriteLine($"[MISS] {name}"); continue; }
            Console.WriteLine($"\n================ {name} ================");
            var bnd = BND4.Read(p);
            foreach (var f in bnd.Files)
                Console.WriteLine($"  BND id={f.ID} name='{f.Name}' size={f.Bytes.Length}");

            var flvEntry = bnd.Files.FirstOrDefault(f => f.ID == 200);
            if (flvEntry != null)
            {
                var flv = FLVER2.Read(flvEntry.Bytes);
                int clothNodes = flv.Nodes.Count(n => n.Name.StartsWith("[cloth]", StringComparison.OrdinalIgnoreCase));
                Console.WriteLine($"  FLVER: ver=0x{flv.Header.Version:X} nodes={flv.Nodes.Count} (clothNodes={clothNodes}) meshes={flv.Meshes.Count} mats={flv.Materials.Count} dummies={flv.Dummies.Count}");
                for (int mi = 0; mi < flv.Meshes.Count; mi++)
                {
                    var m = flv.Meshes[mi];
                    var mat = flv.Materials[m.MaterialIndex];
                    Console.WriteLine($"    mesh[{mi}]: mat='{mat.Name}' mtd='{Path.GetFileName(mat.MTD)}' verts={m.Vertices.Count} facesets={m.FaceSets.Count} dyn={m.Dynamic}");
                }
                if (clothNodes > 0)
                {
                    var cnames = flv.Nodes.Where(n => n.Name.StartsWith("[cloth]", StringComparison.OrdinalIgnoreCase)).Select(n => n.Name).Take(12);
                    Console.WriteLine($"    cloth nodes (first 12): {string.Join(", ", cnames)}");
                }
            }

            var clmEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase));
            if (clmEntry != null)
            {
                var clm = CLM2.Read(clmEntry.Bytes);
                int totalEntries = clm.Meshes.Sum(m => m.Entries.Count);
                Console.WriteLine($"  CLM2: meshes={clm.Meshes.Count} totalEntries={totalEntries}");
                for (int mi = 0; mi < clm.Meshes.Count; mi++)
                {
                    if (clm.Meshes[mi].Entries.Count > 0)
                    {
                        var e0 = clm.Meshes[mi].Entries[0];
                        Console.WriteLine($"    CLM2.Mesh[{mi}]: entries={clm.Meshes[mi].Entries.Count} sample0={e0}");
                    }
                }
            }

            var hkxEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));
            if (hkxEntry != null)
            {
                try
                {
                    using var ms = new MemoryStream(hkxEntry.Bytes.ToArray());
                    var root = (hkRootLevelContainer)ser.Read(ms);
                    Console.WriteLine($"  HKX variants={root.m_namedVariants.Count}: {string.Join(", ", root.m_namedVariants.Select(v => $"{v.m_name}:{v.m_className}"))}");
                    foreach (var nv in root.m_namedVariants)
                    {
                        if (nv.m_variant is hclClothContainer cc)
                        {
                            Console.WriteLine($"    hclClothContainer: clothDatas={cc.m_clothDatas.Count} collidables={cc.m_collidables.Count}");
                            foreach (var cd in cc.m_clothDatas)
                            {
                                if (cd == null) continue;
                                Console.WriteLine($"      hclClothData '{cd.m_name}': simClothDatas={cd.m_simClothDatas.Count} buffers={cd.m_bufferDefinitions.Count} xformSets={cd.m_transformSetDefinitions.Count} ops={cd.m_operators.Count} configs={cd.m_clothStateDatas.Count}");
                                foreach (var ts in cd.m_transformSetDefinitions)
                                    if (ts != null) Console.WriteLine($"        TransformSet '{ts.m_name}' type={ts.m_type} num={ts.m_numTransforms}");
                                foreach (var bd in cd.m_bufferDefinitions)
                                    if (bd != null) Console.WriteLine($"        BufferDef '{bd.m_name}' type={bd.m_type} subType={bd.m_subType} layout={bd.m_bufferLayout.m_numSlots}slots");
                                foreach (var sc in cd.m_simClothDatas)
                                {
                                    if (sc == null) continue;
                                    Console.WriteLine($"        SimClothData '{sc.m_name}': particles={sc.m_particleDatas.Count} tris={sc.m_triangleIndices.Count / 3} staticConsts={sc.m_staticConstraintSets.Count} antiPinch={sc.m_antiPinchConstraintSets.Count} collidable={sc.m_perInstanceCollidables.Count} maxRadius={sc.m_maxParticleRadius:F3} fixed={sc.m_fixedParticles.Count}");
                                    foreach (var cs in sc.m_staticConstraintSets)
                                        if (cs != null) Console.WriteLine($"          ConstraintSet '{cs.m_name}' type={cs.GetType().Name}");
                                    foreach (var col in sc.m_perInstanceCollidables)
                                        if (col != null) Console.WriteLine($"          Collidable '{col.m_name}' shape={col.m_shape?.GetType().Name}");
                                }
                                foreach (var op in cd.m_operators)
                                    if (op != null) Console.WriteLine($"        Operator '{op.m_name}' type={op.GetType().Name}");
                            }
                        }
                    }
                }
                catch (Exception ex)
                {
                    Console.WriteLine($"  HKX read error: {ex.GetType().Name}: {ex.Message}");
                }
            }
        }
    }

    public static void InspectClothDeep(string repoRoot)
    {
        string vanDir = Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\parts");
        var ser = new HavokBinarySerializer();

        // 1. Inspect bd_m_1800 (pure mesh-cloth, 0 clothNodes) and bd_m_1361 (mixed bone+mesh cloth)
        foreach (string fname in new[] { "bd_m_1800.partsbnd.dcx", "bd_m_1361.partsbnd.dcx", "lg_m_1760.partsbnd.dcx", "lg_m_1360.partsbnd.dcx" })
        {
            Console.WriteLine($"\n========== DEEP CLOTH: {fname} ==========");
            var bnd = BND4.Read(Path.Combine(vanDir, fname));
            var flv = FLVER2.Read(bnd.Files.First(f => f.ID == 200).Bytes);
            var hkxEntry = bnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));
            var clmEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase));
            using var ms = new MemoryStream(hkxEntry.Bytes.ToArray());
            var root = (hkRootLevelContainer)ser.Read(ms);

            // Round-trip write test!
            using var outMs = new MemoryStream();
            ser.Write(root, outMs);
            byte[] rtBytes = outMs.ToArray();
            using var rtMs = new MemoryStream(rtBytes);
            var rtRoot = (hkRootLevelContainer)ser.Read(rtMs);
            Console.WriteLine($"  HKX Round-Trip: orig={hkxEntry.Bytes.Length}B -> rt={rtBytes.Length}B, variants={rtRoot.m_namedVariants.Count}");

            // Check hkaAnimationContainer skeleton bones
            var animCont = root.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().FirstOrDefault();
            if (animCont != null && animCont.m_skeletons.Count > 0 && animCont.m_skeletons[0] != null)
            {
                var skel = animCont.m_skeletons[0]!;
                Console.WriteLine($"  hkaSkeleton '{skel.m_name}': bones={skel.m_bones.Count} refPose={skel.m_referencePose.Count}");
                Console.WriteLine($"    last 12 bones: {string.Join(", ", skel.m_bones.TakeLast(12).Select((b, i) => $"{skel.m_bones.Count - 12 + i}:{b.m_name}"))}");
            }

            // Dump clothDatas detailed fields
            var cc = root.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();
            foreach (var cd in cc.m_clothDatas.Take(2))
            {
                if (cd == null) continue;
                Console.WriteLine($"  ClothData '{cd.m_name}':");
                for (int bi = 0; bi < cd.m_bufferDefinitions.Count; bi++)
                {
                    var bd = cd.m_bufferDefinitions[bi];
                    if (bd == null) continue;
                    string fields = string.Join(", ", bd.GetType().GetFields().Select(f => $"{f.Name}={f.GetValue(bd)}"));
                    Console.WriteLine($"    Buf[{bi}] ({bd.GetType().Name}): {fields}");
                }
                for (int si = 0; si < cd.m_clothStateDatas.Count; si++)
                {
                    var st = cd.m_clothStateDatas[si];
                    if (st != null)
                        Console.WriteLine($"    State[{si}] '{st.m_name}' ops=[{string.Join(",", st.m_operators)}] usedSimCloths=[{string.Join(",", st.m_usedSimCloths)}]");
                }
                for (int oi = 0; oi < cd.m_operators.Count; oi++)
                {
                    var op = cd.m_operators[oi];
                    if (op == null) continue;
                    if (op is hclObjectSpaceMeshMeshDeformPOperator or hclSimpleMeshBoneDeformOperator or hclSimulateOperator or hclObjectSpaceSkinPNOperator)
                    {
                        var fstrs = op.GetType().GetFields().Select(f =>
                        {
                            var val = f.GetValue(op);
                            if (val is System.Collections.ICollection col) return $"{f.Name}=List({col.Count})";
                            return $"{f.Name}={val}";
                        });
                        Console.WriteLine($"    Op[{oi}] '{op.m_name}' ({op.GetType().Name}): {string.Join(", ", fstrs)}");
                    }
                }
                foreach (var sc in cd.m_simClothDatas)
                {
                    if (sc == null) continue;
                    Console.WriteLine($"    SimCloth '{sc.m_name}': particles={sc.m_particleDatas.Count} fixed={sc.m_fixedParticles.Count} grav={sc.m_simulationInfo.m_gravity} damp={sc.m_simulationInfo.m_globalDampingPerSecond:F3}");
                    foreach (var col in sc.m_perInstanceCollidables)
                    {
                        if (col == null) continue;
                        string shapeStr = col.m_shape switch
                        {
                            hclCapsuleShape cap => $"Capsule start={cap.m_start} end={cap.m_end} r={cap.m_radius:F3}",
                            hclTaperedCapsuleShape tcap => $"TaperedCapsule start={tcap.m_small} rS={tcap.m_smallRadius:F3} end={tcap.m_big} rB={tcap.m_bigRadius:F3}",
                            _ => col.m_shape?.GetType().Name ?? "null",
                        };
                        Console.WriteLine($"      Col '{col.m_name}' {shapeStr}");
                    }
                }
            }

            if (clmEntry != null)
            {
                var clm = CLM2.Read(clmEntry.Bytes);
                for (int mi = 0; mi < clm.Meshes.Count; mi++)
                {
                    if (clm.Meshes[mi].Entries.Count > 0)
                        Console.WriteLine($"  CLM2.Mesh[{mi}] (FLVER mat='{flv.Materials[flv.Meshes[mi].MaterialIndex].Name}', verts={flv.Meshes[mi].Vertices.Count}): entries={clm.Meshes[mi].Entries.Count}");
                }
            }
        }

        // 2. Inspect fc_m_0000 and fc_f_0000 meshes so we know what skin submeshes exist (#05# collar, hands, ankles)
        foreach (string fc in new[] { "fc_m_0000.partsbnd.dcx", "fc_f_0000.partsbnd.dcx" })
        {
            var bnd = BND4.Read(Path.Combine(vanDir, fc));
            var flv = FLVER2.Read(bnd.Files.First(f => f.ID == 200).Bytes);
            Console.WriteLine($"\n========== {fc} ==========");
            for (int mi = 0; mi < flv.Meshes.Count; mi++)
            {
                var m = flv.Meshes[mi];
                var mat = flv.Materials[m.MaterialIndex];
                var minY = m.Vertices.Min(v => v.Position.Y);
                var maxY = m.Vertices.Max(v => v.Position.Y);
                Console.WriteLine($"  mesh[{mi}]: mat='{mat.Name}' mtd='{Path.GetFileName(mat.MTD)}' verts={m.Vertices.Count} y=[{minY:F3}..{maxY:F3}]");
            }
        }
    }

    public static void InspectMatbins(string repoRoot)
    {
        // Inspect FLVER2 BufferLayout + VertexBuffers + CLM2 entries of bd_m_1800 cloth meshes (6 & 7) and bd_m_1361 cloth mesh (7)
        string vanDir = Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\parts");
        foreach (var (fname, mIdxs) in new[] { ("bd_m_1800.partsbnd.dcx", new[] { 0, 6, 7 }), ("bd_m_1361.partsbnd.dcx", new[] { 2, 7, 8 }) })
        {
            var bnd = BND4.Read(Path.Combine(vanDir, fname));
            var flv = FLVER2.Read(bnd.Files.First(f => f.ID == 200).Bytes);
            var clm = CLM2.Read(bnd.Files.First(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase)).Bytes);
            Console.WriteLine($"\n--- FLVER Cloth Binding Detail: {fname} ---");
            foreach (int mi in mIdxs)
            {
                var m = flv.Meshes[mi];
                var mat = flv.Materials[m.MaterialIndex];
                Console.WriteLine($"  Mesh[{mi}] mat='{mat.Name}' mtd='{Path.GetFileName(mat.MTD)}' verts={m.Vertices.Count} dyn={m.Dynamic} vbs={m.VertexBuffers.Count} clmEntries={clm.Meshes[mi].Entries.Count}");
                for (int vbi = 0; vbi < m.VertexBuffers.Count; vbi++)
                {
                    var vb = m.VertexBuffers[vbi];
                    var layout = flv.BufferLayouts[vb.LayoutIndex];
                    Console.WriteLine($"    VB[{vbi}] idx={vb.BufferIndex} layoutIdx={vb.LayoutIndex} members=[{string.Join(", ", layout.Select(l => $"{l.Semantic}({l.Index}):{l.Type}"))}]");
                }
                if (clm.Meshes[mi].Entries.Count > 0)
                {
                    Console.WriteLine($"    CLM2 first 5 entries: {string.Join(", ", clm.Meshes[mi].Entries.Take(5).Select(e => e.ToString()))}");
                }
            }
            // Also inspect hclSimpleMeshBoneDeformOperator in bd_m_1361!
            if (fname.Contains("1361"))
            {
                var ser = new HavokBinarySerializer();
                using var ms = new MemoryStream(bnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
                var root = (hkRootLevelContainer)ser.Read(ms);
                var cc = root.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();
                var boneCd = cc.m_clothDatas.First(c => c?.m_name == "BD_ShoulderArmorRope")!;
                var mbOp = boneCd.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
                var sim = boneCd.m_simClothDatas[0]!;
                Console.WriteLine($"  bd_m_1361 BD_ShoulderArmorRope: particles={sim.m_particleDatas.Count} tris={sim.m_triangleIndices.Count / 3} bonePairs={mbOp.m_triangleBonePairs.Count} localMats={mbOp.m_localBoneTransforms.Count}");
                foreach (var pair in mbOp.m_triangleBonePairs.Take(6))
                    Console.WriteLine($"    TriBonePair: boneIdx={pair.m_boneOffset} triIdx={pair.m_triangleOffset}");
            }
        }
        // Inspect BD_RearRope (10 particles, pure bone-deform cloth) completely so we see exact HKLib structures!
        {
            var bnd = BND4.Read(Path.Combine(vanDir, "bd_m_1361.partsbnd.dcx"));
            var ser = new HavokBinarySerializer();
            using var ms = new MemoryStream(bnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
            var root = (hkRootLevelContainer)ser.Read(ms);
            var cc = root.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();
            var cd = cc.m_clothDatas.First(c => c?.m_name == "BD_RearRope")!;
            Console.WriteLine("\n=== EXACT STRUCTURE: bd_m_1361 BD_RearRope ===");
            foreach (var op in cd.m_operators)
            {
                if (op == null) continue;
                Console.WriteLine($"  Op[{op.m_operatorID}] {op.GetType().Name} '{op.m_name}':");
                foreach (var f in op.GetType().GetFields())
                {
                    var v = f.GetValue(op);
                    if (v is System.Collections.ICollection col)
                        Console.WriteLine($"    {f.Name}: List({col.Count})");
                    else
                        Console.WriteLine($"    {f.Name}: {v}");
                }
                if (op is hclObjectSpaceSkinPNOperator sk)
                {
                    var d = sk.m_objectSpaceDeformer;
                    Console.WriteLine($"    Deformer: one={d.m_oneBlendEntries.Count} two={d.m_twoBlendEntries.Count} three={d.m_threeBlendEntries.Count} four={d.m_fourBlendEntries.Count} ctrl={d.m_controlBytes.Count} startV={d.m_startVertexIndex} endV={d.m_endVertexIndex}");
                    Console.WriteLine($"    localPNs={sk.m_localPNs.Count} unpackedPNs={sk.m_localUnpackedPNs.Count} xformSub=[{string.Join(",", sk.m_transformSubset)}]");
                    if (sk.m_localPNs.Count > 0)
                    {
                        var lp0 = sk.m_localPNs[0];
                        Console.WriteLine($"    localPNs[0] fields: {string.Join(", ", lp0.GetType().GetFields().Select(ff => $"{ff.Name}={ff.GetValue(lp0)}"))}");
                    }
                    if (d.m_oneBlendEntries.Count > 0)
                    {
                        var e0 = d.m_oneBlendEntries[0];
                        Console.WriteLine($"    oneBlend[0]: {string.Join(", ", e0.GetType().GetFields().Select(ff => $"{ff.Name}={ff.GetValue(e0)}"))}");
                    }
                }
                if (op is hclSimpleMeshBoneDeformOperator mb)
                {
                    Console.WriteLine($"    m_triangleBonePairs: {string.Join(", ", mb.m_triangleBonePairs.Select(p => $"(boneOff={p.m_boneOffset},triOff={p.m_triangleOffset})"))}");
                }
            }
            var sim = cd.m_simClothDatas[0]!;
            Console.WriteLine($"  SimClothData: particles={sim.m_particleDatas.Count} tris={sim.m_triangleIndices.Count / 3} fixed=[{string.Join(",", sim.m_fixedParticles)}]");
            Console.WriteLine($"    p0: mass={sim.m_particleDatas[0].m_mass} invMass={sim.m_particleDatas[0].m_invMass} radius={sim.m_particleDatas[0].m_radius} fric={sim.m_particleDatas[0].m_friction}");
            Console.WriteLine($"    p2: mass={sim.m_particleDatas[2].m_mass} invMass={sim.m_particleDatas[2].m_invMass} radius={sim.m_particleDatas[2].m_radius} fric={sim.m_particleDatas[2].m_friction}");
            foreach (var cs in sim.m_staticConstraintSets)
            {
                if (cs == null) continue;
                var flds = cs.GetType().GetFields().Select(ff => {
                    var val = ff.GetValue(cs);
                    return val is System.Collections.ICollection c ? $"{ff.Name}=List({c.Count})" : $"{ff.Name}={val}";
                });
                Console.WriteLine($"    Constraint {cs.GetType().Name} '{cs.m_name}': {string.Join(", ", flds)}");
            }
            // Also check collidable transform binding on BD_PelvisFrontArmor!
            var pfa = cc.m_clothDatas.First(c => c?.m_name == "BD_PelvisFrontArmor")!;
            var pfaSim = pfa.m_simClothDatas[0]!;
            Console.WriteLine($"  BD_PelvisFrontArmor collidableTransformMap: xformSetIdx={pfaSim.m_collidableTransformMap.m_transformSetIndex} xformIndices=[{string.Join(",", pfaSim.m_collidableTransformMap.m_transformIndices)}] offsets={pfaSim.m_collidableTransformMap.m_offsets.Count}");
        }
        // Check FC_M_0000 #11# / #13# / #15# / #16# X & Y bounds + AM_M_1360 & LG_M_1360 finger/foot bones!
        {
            var fcFlv = FLVER2.Read(BND4.Read(Path.Combine(vanDir, "fc_m_0000.partsbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            foreach (string mname in new[] { "#10#", "#11#", "#12#", "#13#", "#14#", "#15#", "#16#" })
            {
                var m = fcFlv.Meshes.FirstOrDefault(x => fcFlv.Materials[x.MaterialIndex].Name == mname);
                if (m != null)
                {
                    float minX = m.Vertices.Min(v => v.Position.X), maxX = m.Vertices.Max(v => v.Position.X);
                    float minY = m.Vertices.Min(v => v.Position.Y), maxY = m.Vertices.Max(v => v.Position.Y);
                    Console.WriteLine($"  FC_M_0000 {mname}: x=[{minX:F3}..{maxX:F3}] y=[{minY:F3}..{maxY:F3}] verts={m.Vertices.Count}");
                }
            }
            var amFlv = FLVER2.Read(BND4.Read(Path.Combine(vanDir, "am_m_1360.partsbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            Console.WriteLine($"  AM_M_1360 finger bones: {string.Join(", ", amFlv.Nodes.Where(n => n.Name.Contains("Finger")).Select(n => n.Name).Take(20))}");
            var lgFlv = FLVER2.Read(BND4.Read(Path.Combine(vanDir, "lg_m_1360.partsbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            Console.WriteLine($"  LG_M_1360 leg bones: {string.Join(", ", lgFlv.Nodes.Where(n => n.Name.Contains("Thigh") || n.Name.Contains("Calf") || n.Name.Contains("Foot") || n.Name.Contains("Toe") || n.Name.Contains("Pelvis")).Select(n => n.Name))}");
        }
        // Dump exact HKLib field schemas for Gate b HavokClothBuilder
        {
            var types = new[]
            {
                typeof(hkPackedVector3),
                typeof(hclObjectSpaceDeformer.OneBlendEntryBlock),
                typeof(hclObjectSpaceDeformer.LocalBlockPN),
                typeof(hclMoveParticlesOperator),
                typeof(hclMoveParticlesOperator.VertexParticlePair),
                typeof(hclCopyVerticesOperator),
                typeof(hclSimulateOperator),
                typeof(hclSimulateOperator.Config),
                typeof(hclSimpleMeshBoneDeformOperator),
                typeof(hclSimpleMeshBoneDeformOperator.TriangleBonePair),
                typeof(hclStretchLinkConstraintSet.Link),
                typeof(hclStandardLinkConstraintSet.Link),
                typeof(hclBendStiffnessConstraintSet.Link),
                typeof(hclLocalRangeConstraintSet.LocalConstraint),
                typeof(hclTransitionConstraintSet.PerParticle),
                typeof(hclSimClothData.ParticleData),
                typeof(hclSimClothData.OverridableSimulationInfo),
                typeof(hclCollidable),
                typeof(hclCapsuleShape),
                typeof(hclTaperedCapsuleShape),
                typeof(hclClothState),
                typeof(hclClothState.BufferAccess),
                typeof(hclClothState.TransformSetAccess),
                typeof(hclBufferLayout),
                typeof(hclBufferLayout.BufferElement),
                typeof(hclBufferLayout.Slot),
            };
            Console.WriteLine("\n=== HKLib Gate b Schema Dump ===");
            foreach (var t in types)
            {
                var flds = t.GetFields().Select(f => $"{f.Name}:{f.FieldType.Name}");
                Console.WriteLine($"  {t.Name}: {string.Join(", ", flds)}");
            }

            // Also inspect exact world positions of [cloth]BD_M_1760_cloth_01..12 and BD_cloth particles/localBoneTransforms!
            var bnd1760 = BND4.Read(Path.Combine(vanDir, "bd_m_1760.partsbnd.dcx"));
            var flv1760 = FLVER2.Read(bnd1760.Files.First(f => f.ID == 200).Bytes);
            var ser1760 = new HavokBinarySerializer();
            using var ms1760 = new MemoryStream(bnd1760.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
            var root1760 = (hkRootLevelContainer)ser1760.Read(ms1760);
            var cc1760 = root1760.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();
            var cd1760 = cc1760.m_clothDatas.First(c => c?.m_name == "BD_cloth")!;
            var sim1760 = cd1760.m_simClothDatas[0]!;
            Console.WriteLine($"\n=== bd_m_1760 BD_cloth details: particles={sim1760.m_particleDatas.Count} fixed={sim1760.m_fixedParticles.Count} ===");
            var mb1760 = cd1760.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
            var skel1760 = root1760.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!;
            Console.WriteLine($"  hkaSkeleton bones={skel1760.m_bones.Count}, FLVER nodes={flv1760.Nodes.Count}, bonePairs={mb1760.m_triangleBonePairs.Count}");
            foreach (var pair in mb1760.m_triangleBonePairs.Take(6))
            {
                int bIdx = pair.m_boneOffset / 64;
                int tIdx = pair.m_triangleOffset / 6;
                string bName = bIdx < skel1760.m_bones.Count ? skel1760.m_bones[bIdx].m_name ?? "?" : "?";
                Console.WriteLine($"    pair: skelBone[{bIdx}]='{bName}' parent={skel1760.m_parentIndices[bIdx]} tri={tIdx}");
            }
            var skOp1760 = cd1760.m_operators.OfType<hclObjectSpaceSkinPNOperator>().First();
            Console.WriteLine($"  SkinOp1760: one={skOp1760.m_objectSpaceDeformer.m_oneBlendEntries.Count} two={skOp1760.m_objectSpaceDeformer.m_twoBlendEntries.Count} three={skOp1760.m_objectSpaceDeformer.m_threeBlendEntries.Count} four={skOp1760.m_objectSpaceDeformer.m_fourBlendEntries.Count} ctrl={skOp1760.m_objectSpaceDeformer.m_controlBytes.Count} localPNs={skOp1760.m_localPNs.Count}");
            Console.WriteLine($"  SkinOp1760 m_controlBytes: [{string.Join(",", skOp1760.m_objectSpaceDeformer.m_controlBytes)}]");
            for (int bi = 0; bi < skOp1760.m_objectSpaceDeformer.m_oneBlendEntries.Count; bi++)
                Console.WriteLine($"    one[{bi}] verts=[{string.Join(",", skOp1760.m_objectSpaceDeformer.m_oneBlendEntries[bi].m_vertexIndices)}]");
            for (int bi = 0; bi < skOp1760.m_objectSpaceDeformer.m_twoBlendEntries.Count; bi++)
                Console.WriteLine($"    two[{bi}] verts=[{string.Join(",", skOp1760.m_objectSpaceDeformer.m_twoBlendEntries[bi].m_vertexIndices)}]");
            Console.WriteLine($"  SkinOp1760 xformSubset: [{string.Join(",", skOp1760.m_transformSubset.Select(ti => $"{ti}:{skel1760.m_bones[ti].m_name}"))}]");
            // Check BD_M_1361 BD_RearRope localPNs[0] values to confirm hkPackedVector3 formula!
            var bnd1361 = BND4.Read(Path.Combine(vanDir, "bd_m_1361.partsbnd.dcx"));
            using var ms1361 = new MemoryStream(bnd1361.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
            var root1361 = (hkRootLevelContainer)ser1760.Read(ms1361);
            var rr = root1361.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First().m_clothDatas.First(c => c?.m_name == "BD_RearRope")!;
            var rrSk = rr.m_operators.OfType<hclObjectSpaceSkinPNOperator>().First();
            var lp = rrSk.m_localPNs[0];
            Console.WriteLine($"  BD_RearRope localPNs[0].m_localPosition[0]: ({lp.m_localPosition[0].m_values[0]}, {lp.m_localPosition[0].m_values[1]}, {lp.m_localPosition[0].m_values[2]}, exp={lp.m_localPosition[0].m_values[3]})");
            Console.WriteLine($"  BD_RearRope localPNs[0].m_localNormal[0]:   ({lp.m_localNormal[0].m_values[0]}, {lp.m_localNormal[0].m_values[1]}, {lp.m_localNormal[0].m_values[2]}, exp={lp.m_localNormal[0].m_values[3]})");
            Console.WriteLine($"  BD_RearRope m_controlBytes: [{string.Join(",", rrSk.m_objectSpaceDeformer.m_controlBytes)}]");
            Console.WriteLine($"  BD_RearRope boneFromSkin[0]: {rrSk.m_boneFromSkinMeshTransforms[0]}");
            var rrMb = rr.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
            Console.WriteLine($"  BD_RearRope localBoneXform[0]: {rrMb.m_localBoneTransforms[0]}");
            var rrSkel = root1361.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!;
            int b0 = rrMb.m_triangleBonePairs[0].m_boneOffset / 64;
            int t0 = rrMb.m_triangleBonePairs[0].m_triangleOffset / 6;
            Console.WriteLine($"  BD_RearRope bone[{b0}]='{rrSkel.m_bones[b0].m_name}' parent={rrSkel.m_parentIndices[b0]} refT={rrSkel.m_referencePose[b0].m_translation} refR={rrSkel.m_referencePose[b0].m_rotation} tri0={t0} indices=({rr.m_simClothDatas[0]!.m_triangleIndices[t0*3]},{rr.m_simClothDatas[0]!.m_triangleIndices[t0*3+1]},{rr.m_simClothDatas[0]!.m_triangleIndices[t0*3+2]})");
            // Check BD_RearRope particle 0..9 positions unpacked from localPNs + threeBlend!
            var tb0 = rrSk.m_objectSpaceDeformer.m_threeBlendEntries[0];
            Console.WriteLine($"  BD_RearRope threeBlend[0] verts=[{string.Join(",", tb0.m_vertexIndices.Take(10))}]");
            Console.WriteLine($"  BD_RearRope states[0] depGraph={rr.m_clothStateDatas[0]!.m_dependencyGraph != null} usedBufs={rr.m_clothStateDatas[0]!.m_usedBuffers.Count}");
            // Compare BD_RearRope (0 collidables) vs bd_m_1760 BD_cloth (with collidables) operator/state transformSet accesses!
            foreach (var (lbl, xcd) in new[] { ("1361:BD_RearRope", rr), ("1361:BD_PelvisFrontArmor", root1361.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First().m_clothDatas.First(c => c?.m_name == "BD_PelvisFrontArmor")!), ("1760:BD_cloth", cd1760) })
            {
                Console.WriteLine($"  === State/Op Access: {lbl} (collidables={xcd.m_simClothDatas[0]!.m_perInstanceCollidables.Count}) ===");
                foreach (var op in xcd.m_operators)
                {
                    if (op == null) continue;
                    var uTs = string.Join(",", op.m_usedTransformSets.Select(t => $"ts{t.m_transformSetIndex}:0x{t.m_transformSetUsage.m_perComponentFlags[0]:X}"));
                    var uBf = string.Join(",", op.m_usedBuffers.Select(b => $"b{b.m_bufferIndex}:0x{b.m_bufferUsage.m_perComponentFlags[0]:X}"));
                    Console.WriteLine($"    Op[{op.m_operatorID}] {op.GetType().Name}: bufs=[{uBf}] xforms=[{uTs}]");
                }
                for (int si = 0; si < xcd.m_clothStateDatas.Count; si++)
                {
                    var st = xcd.m_clothStateDatas[si]!;
                    var sTs = string.Join(",", st.m_usedTransformSets.Select(t => $"ts{t.m_transformSetIndex}:0x{t.m_transformSetUsage.m_perComponentFlags[0]:X}"));
                    Console.WriteLine($"    State[{si}] '{st.m_name}': ops=[{string.Join(",", st.m_operators)}] xforms=[{sTs}] depChildren={st.m_dependencyGraph?.m_children.Count ?? -1}");
                }
            }
            // Full field-by-field audit of vanilla BD_PelvisFrontArmor vs generated mod-assets bd_m_1361 SAM_HaoriHem!
            string genBdPath = Path.Combine(repoRoot, @"mod-assets\parts\bd_m_1361.partsbnd.dcx");
            if (File.Exists(genBdPath))
            {
                var pfaVan = root1361.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First().m_clothDatas.First(c => c?.m_name == "BD_PelvisFrontArmor")!;
                var genBnd = BND4.Read(genBdPath);
                using var genMs = new MemoryStream(genBnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
                var genRoot = (hkRootLevelContainer)ser1760.Read(genMs);
                var genCd = genRoot.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First().m_clothDatas.First(c => c?.m_name == "SAM_HaoriHem")!;
                static void DumpAllFields(string tag, object obj)
                {
                    Console.WriteLine($"  --- {tag} ({obj.GetType().Name}) ---");
                    foreach (var f in obj.GetType().GetFields())
                    {
                        var val = f.GetValue(obj);
                        string s = val is System.Collections.ICollection col ? $"List({col.Count})" : (val?.ToString() ?? "null");
                        Console.WriteLine($"    {f.Name} = {s}");
                    }
                }
                DumpAllFields("VANILLA SimCloth", pfaVan.m_simClothDatas[0]!);
                DumpAllFields("GEN     SimCloth", genCd.m_simClothDatas[0]!);
                if (pfaVan.m_simClothDatas[0]!.m_collidablePinchingDatas.Count > 0)
                    DumpAllFields("VANILLA Pinch[0]", pfaVan.m_simClothDatas[0]!.m_collidablePinchingDatas[0]!);
                DumpAllFields("VANILLA ClothData", pfaVan);
                DumpAllFields("GEN     ClothData", genCd);
                DumpAllFields("VANILLA SimOpConfig[0]", pfaVan.m_operators.OfType<hclSimulateOperator>().First().m_simulateOpConfigs[0]!);
                DumpAllFields("GEN     SimOpConfig[0]", genCd.m_operators.OfType<hclSimulateOperator>().First().m_simulateOpConfigs[0]!);
                var vs = pfaVan.m_simClothDatas[0]!;
                Console.WriteLine($"  VANILLA m_simOpIds=[{string.Join(",", vs.m_simOpIds)}]");
                Console.WriteLine($"  VANILLA m_staticCollisionMasks=[{string.Join(",", vs.m_staticCollisionMasks)}]");
                Console.WriteLine($"  VANILLA m_perParticlePinchFlags=[{string.Join(",", vs.m_perParticlePinchDetectionEnabledFlags)}]");
                Console.WriteLine($"  VANILLA m_constraintExecution=[{string.Join(",", pfaVan.m_operators.OfType<hclSimulateOperator>().First().m_simulateOpConfigs[0]!.m_constraintExecution)}]");
                Console.WriteLine($"  VANILLA staticConstraintIds=[{string.Join(",", vs.m_staticConstraintSets.Select(c => $"{c?.GetType().Name}:id={c?.m_constraintId.m_value}"))}]");
                if (vs.m_simClothPoses.Count > 0 && vs.m_simClothPoses[0] != null)
                {
                    var pose = vs.m_simClothPoses[0]!;
                    Console.WriteLine($"  VANILLA m_simClothPoses[0]: name='{pose.m_name}' positions={pose.m_positions.Count} sample0={pose.m_positions[0]}");
                }
                // Inspect FLVER2.Skeletons & cloth node layout on vanilla vs generated bd_m_1361!
                var vanFlv1361 = FLVER2.Read(bnd1361.Files.First(f => f.ID == 200).Bytes);
                var genFlv1361 = FLVER2.Read(genBnd.Files.First(f => f.ID == 200).Bytes);
                Console.WriteLine($"  VANILLA FLVER: nodes={vanFlv1361.Nodes.Count} skel={vanFlv1361.Skeletons != null} baseSkel={vanFlv1361.Skeletons?.BaseSkeleton.Count} allSkel={vanFlv1361.Skeletons?.AllSkeletons.Count}");
                Console.WriteLine($"  GEN     FLVER: nodes={genFlv1361.Nodes.Count} skel={genFlv1361.Skeletons != null} baseSkel={genFlv1361.Skeletons?.BaseSkeleton.Count} allSkel={genFlv1361.Skeletons?.AllSkeletons.Count}");
                int rrFlvIdx = vanFlv1361.Nodes.FindIndex(n => n.Name == "[cloth]BD_M_1360_BD_RearRope_001");
                Console.WriteLine($"  VANILLA RearRope001 node[{rrFlvIdx}]: p={vanFlv1361.Nodes[rrFlvIdx].ParentIndex} t={vanFlv1361.Nodes[rrFlvIdx].Translation} r={vanFlv1361.Nodes[rrFlvIdx].Rotation} flags={vanFlv1361.Nodes[rrFlvIdx].Flags}");
                var genMb = genCd.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
                Console.WriteLine($"  GEN SAM_HaoriHem localBoneXform[0]: {genMb.m_localBoneTransforms[0]}");
                var genSk = genCd.m_operators.OfType<hclObjectSpaceSkinPNOperator>().First();
                Console.WriteLine($"  GEN SAM_HaoriHem boneFromSkin[0]: {genSk.m_boneFromSkinMeshTransforms[0]}");
                Console.WriteLine($"  GEN SAM_HaoriHem skel bones={genRoot.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!.m_bones.Count}");
                // Also inspect hkaSkeleton vs FLVER.Nodes bone names & parents for [cloth] bones in vanilla bd_m_1361!
                var vanSkel = root1361.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!;
                Console.WriteLine($"  VANILLA hkaSkeleton bones={vanSkel.m_bones.Count}, FLVER nodes={vanFlv1361.Nodes.Count}");
                if (vanFlv1361.Skeletons != null)
                {
                    var bEntry = vanFlv1361.Skeletons.BaseSkeleton.FirstOrDefault(b => b.NodeIndex == rrFlvIdx);
                    var aEntry = vanFlv1361.Skeletons.AllSkeletons.FirstOrDefault(b => b.NodeIndex == rrFlvIdx);
                    Console.WriteLine($"  VANILLA RearRope001 in BaseSkeleton={bEntry != null} (p={bEntry?.ParentIndex}) in AllSkeletons={aEntry != null} (p={aEntry?.ParentIndex})");
                    Console.WriteLine($"  SkeletonSet.Bone props: {string.Join(", ", typeof(FLVER2.SkeletonSet.Bone).GetProperties().Select(p => $"{p.Name}:{p.PropertyType.Name}"))}");
                    var aIdx = vanFlv1361.Skeletons.AllSkeletons.FindIndex(b => b.NodeIndex == rrFlvIdx);
                    var bIdx = vanFlv1361.Skeletons.BaseSkeleton.FindIndex(b => b.NodeIndex == rrFlvIdx);
                    Console.WriteLine($"  BaseSkeleton[{bIdx}]: nodeIdx={bEntry!.NodeIndex} p={bEntry.ParentIndex} fc={bEntry.FirstChildIndex} ns={bEntry.NextSiblingIndex} ps={bEntry.PreviousSiblingIndex}");
                    Console.WriteLine($"  AllSkeletons[{aIdx}]: nodeIdx={aEntry!.NodeIndex} p={aEntry.ParentIndex} (pNode={vanFlv1361.Skeletons.AllSkeletons[aEntry.ParentIndex].NodeIndex}:'{vanFlv1361.Nodes[vanFlv1361.Skeletons.AllSkeletons[aEntry.ParentIndex].NodeIndex].Name}') fc={aEntry.FirstChildIndex} ns={aEntry.NextSiblingIndex} ps={aEntry.PreviousSiblingIndex}");
                    // Check if BaseSkeleton is always 1:1 with Nodes
                    bool base1to1 = Enumerable.Range(0, vanFlv1361.Nodes.Count).All(i => vanFlv1361.Skeletons.BaseSkeleton[i].NodeIndex == i);
                    Console.WriteLine($"  BaseSkeleton 1:1 with Nodes = {base1to1}");
                    // Verify ComputeFlverNodeWorldMatrix vs ComputeSkeletonBindWorldMatrices on Pelvis, L_Forearm, RearRope001!
                    var hkxWorld = HavokClothBuilder.ComputeSkeletonBindWorldMatrices(vanSkel);
                    foreach (string bn in new[] { "Pelvis", "Spine2", "L_Forearm", "R_Forearm", "[cloth]BD_M_1360_BD_RearRope_001" })
                    {
                        int fi = vanFlv1361.Nodes.FindIndex(n => !n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled) && !n.Flags.HasFlag(FLVER.Node.NodeFlags.DummyOwner) && n.Name == bn);
                        int si = vanSkel.m_bones.FindIndex(b => b.m_name == bn);
                        if (fi >= 0 && si >= 0)
                        {
                            var fw = HavokClothBuilder.ComputeFlverNodeWorldMatrix(vanFlv1361.Nodes, fi);
                            var hw = hkxWorld[si];
                            Console.WriteLine($"  BIND CHECK '{bn}': flvT={fw.Translation} vs hkxT={hw.Translation} (err={Vector3.Distance(fw.Translation, hw.Translation):F5})");
                        }
                    }
                }
                // Inspect hd_m_1360.partsbnd.dcx + met_m_m0_geom.bin bounds for Myochin Jingasa alignment!
                string hdPath = Path.Combine(vanDir, "hd_m_1360.partsbnd.dcx");
                if (File.Exists(hdPath))
                {
                    var hdBnd = BND4.Read(hdPath);
                    var hdFlv = FLVER2.Read(hdBnd.Files.First(f => f.ID == 200).Bytes);
                    Console.WriteLine($"  HD_M_1360: files=[{string.Join(",", hdBnd.Files.Select(f => Path.GetFileName(f.Name)))}] nodes={hdFlv.Nodes.Count} meshes={hdFlv.Meshes.Count} bbox=({hdFlv.Header.BoundingBoxMin} .. {hdFlv.Header.BoundingBoxMax})");
                    int headIdx = hdFlv.Nodes.FindIndex(n => !n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled) && n.Name == "Head");
                    if (headIdx >= 0)
                        Console.WriteLine($"  HD_M_1360 Head node[{headIdx}] world={HavokClothBuilder.ComputeFlverNodeWorldMatrix(hdFlv.Nodes, headIdx).Translation}");
                    for (int mi = 0; mi < hdFlv.Meshes.Count; mi++)
                    {
                        var m = hdFlv.Meshes[mi];
                        Console.WriteLine($"    hd mesh[{mi}] mat='{hdFlv.Materials[m.MaterialIndex].Name}' verts={m.Vertices.Count} y=[{m.Vertices.Min(v => v.Position.Y):F3}..{m.Vertices.Max(v => v.Position.Y):F3}] z=[{m.Vertices.Min(v => v.Position.Z):F3}..{m.Vertices.Max(v => v.Position.Z):F3}]");
                    }
                    string metGeom = Path.Combine(Path.GetTempPath(), @"w08b_jingasa_probe\met_m_m0_geom.bin");
                    if (File.Exists(metGeom))
                    {
                        var (mv, _) = FlverBuilder.ReadGeomBin(metGeom);
                        Console.WriteLine($"  FFXIV e0377_met: verts={mv.Count} x=[{mv.Min(v => v.Position.X):F3}..{mv.Max(v => v.Position.X):F3}] y=[{mv.Min(v => v.Position.Y):F3}..{mv.Max(v => v.Position.Y):F3}] z_ff=[{mv.Min(v => v.Position.Z):F3}..{mv.Max(v => v.Position.Z):F3}]");
                    }
                }
                // DEEP AUDIT: Find WHY [cloth]SAM_* stretches to infinity in-game!
                var genSkel = genRoot.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First().m_skeletons[0]!;
                Console.WriteLine($"  === hkaSkeleton DIFF ===");
                Console.WriteLine($"    VANILLA skel: bones={vanSkel.m_bones.Count} parents={vanSkel.m_parentIndices.Count} refPose={vanSkel.m_referencePose.Count} partitions={vanSkel.m_partitions.Count} ({string.Join(",", vanSkel.m_partitions.Select(p => $"{p.m_name}:{p.m_startBoneIndex}+{p.m_numBones}"))})");
                Console.WriteLine($"    GEN     skel: bones={genSkel.m_bones.Count} parents={genSkel.m_parentIndices.Count} refPose={genSkel.m_referencePose.Count} partitions={genSkel.m_partitions.Count} ({string.Join(",", genSkel.m_partitions.Select(p => $"{p.m_name}:{p.m_startBoneIndex}+{p.m_numBones}"))})");
                // Check ALL generated clothDatas: triangle areas, localBoneTransforms max abs, fixed particles, constraints!
                var genCc = genRoot.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();
                foreach (var gcd in genCc.m_clothDatas)
                {
                    if (gcd == null) continue;
                    var gmb = gcd.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
                    var gsk = gcd.m_operators.OfType<hclObjectSpaceSkinPNOperator>().First();
                    var gsim = gcd.m_simClothDatas[0]!;
                    float maxMat = 0f;
                    int worstIdx = -1;
                    for (int bi = 0; bi < gmb.m_localBoneTransforms.Count; bi++)
                    {
                        var m = gmb.m_localBoneTransforms[bi];
                        float mx = new[] { m.M11,m.M12,m.M13,m.M14,m.M21,m.M22,m.M23,m.M24,m.M31,m.M32,m.M33,m.M34,m.M41,m.M42,m.M43,m.M44 }.Max(MathF.Abs);
                        if (mx > maxMat) { maxMat = mx; worstIdx = bi; }
                    }
                    Console.WriteLine($"    GEN Cloth '{gcd.m_name}': particles={gsim.m_particleDatas.Count} fixed={gsim.m_fixedParticles.Count} driven={gmb.m_triangleBonePairs.Count} maxLocalMatElem={maxMat:F2} (at bone {worstIdx})");
                    Console.WriteLine($"      SkinOp: xformSub=[{string.Join(",", gsk.m_transformSubset)}] oneBlends={gsk.m_objectSpaceDeformer.m_oneBlendEntries.Count} ctrl=[{string.Join(",", gsk.m_objectSpaceDeformer.m_controlBytes)}] localPNs={gsk.m_localPNs.Count} startV={gsk.m_objectSpaceDeformer.m_startVertexIndex} endV={gsk.m_objectSpaceDeformer.m_endVertexIndex}");
                    // Check if SkinOp(rest) reproduces ParticlePositions!
                    var gWorld = HavokClothBuilder.ComputeSkeletonBindWorldMatrices(genSkel);
                    int pBone = gsk.m_transformSubset[0];
                    var p0Local = HavokClothBuilder.UnpackVector3(gsk.m_localPNs[0].m_localPosition[0]);
                    var p0Skinned = Vector3.Transform(Vector3.Transform(p0Local, gsk.m_boneFromSkinMeshTransforms[0]), gWorld[pBone]);
                    Console.WriteLine($"      SkinOp p0 check: local={p0Local} -> skinned={p0Skinned} (err={Vector3.Distance(p0Local, p0Skinned):F5})");
                    // Check buf0/buf1/buf2 vertex counts & layout
                    for (int bi = 0; bi < gcd.m_bufferDefinitions.Count; bi++)
                    {
                        var bd = gcd.m_bufferDefinitions[bi]!;
                        Console.WriteLine($"      Buf[{bi}] '{bd.m_name}': type={bd.m_type} subType={bd.m_subType} verts={bd.m_numVertices} tris={bd.m_numTriangles} slots={bd.m_bufferLayout.m_numSlots}");
                    }
                }
                // Check vanilla BD_PelvisFrontArmor SkinOp & BoneDeformOp & BufferDefs for comparison!
                {
                    var vmb = pfaVan.m_operators.OfType<hclSimpleMeshBoneDeformOperator>().First();
                    var vsk = pfaVan.m_operators.OfType<hclObjectSpaceSkinPNOperator>().First();
                    var vsim = pfaVan.m_simClothDatas[0]!;
                    Console.WriteLine($"    VANILLA BD_PelvisFrontArmor: driven={vmb.m_triangleBonePairs.Count} xformSub=[{string.Join(",", vsk.m_transformSubset)}]");
                    foreach (var cs in vsim.m_staticConstraintSets)
                    {
                        if (cs is hclBendStiffnessConstraintSet bs && bs.m_links.Count > 0)
                        {
                            var l = bs.m_links[0];
                            Console.WriteLine($"    VANILLA BendLink[0]: A={l.m_particleA} B={l.m_particleB} C={l.m_particleC} D={l.m_particleD} w=({l.m_weightA:F3},{l.m_weightB:F3},{l.m_weightC:F3},{l.m_weightD:F3}) stiff={l.m_bendStiffness:F4} curv={l.m_restCurvature:F4}");
                        }
                        if (cs is hclStretchLinkConstraintSet sl && sl.m_links.Count > 0)
                        {
                            var l = sl.m_links[0];
                            Console.WriteLine($"    VANILLA StretchLink[0]: A={l.m_particleA} B={l.m_particleB} rest={l.m_restLength:F4} stiff={l.m_stiffness:F4}");
                        }
                        if (cs is hclStandardLinkConstraintSet st && st.m_links.Count > 0)
                        {
                            var l = st.m_links[0];
                            Console.WriteLine($"    VANILLA StdLink[0]: A={l.m_particleA} B={l.m_particleB} rest={l.m_restLength:F4} stiff={l.m_stiffness:F4}");
                        }
                        if (cs is hclLocalRangeConstraintSet lr && lr.m_localConstraints.Count > 0)
                        {
                            var l = lr.m_localConstraints[0];
                            Console.WriteLine($"    VANILLA LocalRange[0]: p={l.m_particleIndex} ref={l.m_referenceVertex} maxD={l.m_maximumDistance:F4} maxN={l.m_maxNormalDistance:F4} minN={l.m_minNormalDistance:F4} stiff={lr.m_stiffness:F3} shape={lr.m_shapeType}");
                        }
                        if (cs is hclTransitionConstraintSet tr && tr.m_perParticleData.Count > 0)
                        {
                            var l = tr.m_perParticleData[0];
                            Console.WriteLine($"    VANILLA Transition[0]: p={l.m_particleIndex} ref={l.m_referenceVertex} toAnimD={l.m_toAnimDelay} toSimD={l.m_toSimDelay} maxD={l.m_toSimMaxDistance}");
                        }
                    }
                    // Also check bd_m_1760 OneBlendEntryBlock exact values!
                    var one0 = skOp1760.m_objectSpaceDeformer.m_oneBlendEntries[0];
                    Console.WriteLine($"    VANILLA 1760 one[0] boneIndices=[{string.Join(",", one0.m_boneIndices)}]");
                    Console.WriteLine($"    VANILLA 1760 one[0] vertIndices=[{string.Join(",", one0.m_vertexIndices)}]");
                    // Dump ALL 5 constraint sets of bd_m_1760 BD_cloth too!
                    foreach (var cs in sim1760.m_staticConstraintSets)
                    {
                        if (cs is hclBendStiffnessConstraintSet bs && bs.m_links.Count > 0)
                            Console.WriteLine($"    VANILLA 1760 BendLink[0..2]: {string.Join("; ", bs.m_links.Take(3).Select(l => $"({l.m_particleA},{l.m_particleB},{l.m_particleC},{l.m_particleD}) w=({l.m_weightA:F2},{l.m_weightB:F2},{l.m_weightC:F2},{l.m_weightD:F2}) stiff={l.m_bendStiffness:F3} curv={l.m_restCurvature:F3}"))} (useRest={bs.m_useRestPoseConfig} clamp={bs.m_clampBendStiffness})");
                        if (cs is hclStandardLinkConstraintSet st && st.m_links.Count > 0)
                            Console.WriteLine($"    VANILLA 1760 StdLink[0..3]: {string.Join("; ", st.m_links.Take(4).Select(l => $"({l.m_particleA}-{l.m_particleB}) rest={l.m_restLength:F3} stiff={l.m_stiffness:F3}"))}");
                        if (cs is hclStretchLinkConstraintSet sl && sl.m_links.Count > 0)
                            Console.WriteLine($"    VANILLA 1760 StretchLink[0..3]: {string.Join("; ", sl.m_links.Take(4).Select(l => $"({l.m_particleA}-{l.m_particleB}) rest={l.m_restLength:F3} stiff={l.m_stiffness:F3}"))}");
                    }
                    // Also verify BD_cloth (bd_m_1760) localBoneTransforms[0] vs our ComputeLocalBoneTransform!
                    var w1760 = HavokClothBuilder.ComputeSkeletonBindWorldMatrices(skel1760);
                    var p1760 = new Vector3[sim1760.m_particleDatas.Count];
                    // unpack from DefaultClothPose!
                    for (int pi = 0; pi < p1760.Length; pi++)
                    {
                        var v4 = sim1760.m_simClothPoses[0]!.m_positions[pi];
                        p1760[pi] = new Vector3(v4.X, v4.Y, v4.Z);
                    }
                    int b1760 = mb1760.m_triangleBonePairs[0].m_boneOffset / 64;
                    int t1760 = mb1760.m_triangleBonePairs[0].m_triangleOffset / 6;
                    var comp1760 = HavokClothBuilder.ComputeLocalBoneTransform(w1760[b1760],
                        p1760[sim1760.m_triangleIndices[t1760*3]],
                        p1760[sim1760.m_triangleIndices[t1760*3+1]],
                        p1760[sim1760.m_triangleIndices[t1760*3+2]]);
                    var van1760 = mb1760.m_localBoneTransforms[0];
                    Console.WriteLine($"    VERIFY 1760 localBoneXform[0] COMP={comp1760}");
                    Console.WriteLine($"    VERIFY 1760 localBoneXform[0] VAN ={van1760}");
                    // Also check if BD_M_1361 has ANY bone in FLVER.Nodes with Flags!=Bone or AllSkeletons differences!
                    Console.WriteLine($"    VANILLA pfaSim.m_particleDatas[0..3]: {string.Join("; ", vsim.m_particleDatas.Take(4).Select(p => $"m={p.m_mass:F2},im={p.m_invMass:F2},r={p.m_radius:F3},f={p.m_friction:F2}"))}");
                    Console.WriteLine($"    VANILLA pfaVan.m_clothStateDatas[0]: name='{pfaVan.m_clothStateDatas[0]!.m_name}' simCloths=[{string.Join(",", pfaVan.m_clothStateDatas[0]!.m_usedSimCloths)}]");
                }
                // Check FLVER2.Mesh[0] bone indices & vertex positions!
                var gm0 = genFlv1361.Meshes[0];
                int maxBi = gm0.Vertices.Max(v => Math.Max(Math.Max(v.BoneIndices[0], v.BoneIndices[1]), Math.Max(v.BoneIndices[2], v.BoneIndices[3])));
                Console.WriteLine($"    GEN FLVER Mesh[0]: verts={gm0.Vertices.Count} maxBoneIdx={maxBi} nodeCount={genFlv1361.Nodes.Count} meshBoneIndicesList={gm0.BoneIndices?.Count ?? -1}");
                var vm0 = vanFlv1361.Meshes[0];
                Console.WriteLine($"    VAN FLVER Mesh[0]: verts={vm0.Vertices.Count} meshBoneIndicesList={vm0.BoneIndices?.Count ?? -1}");
                // Check what is in GEN FLVER BaseSkeleton vs AllSkeletons for our first added cloth bone [175]!
                var n175 = genFlv1361.Nodes[175];
                var b175 = genFlv1361.Skeletons!.BaseSkeleton[175];
                var a175Idx = genFlv1361.Skeletons.AllSkeletons.FindIndex(b => b.NodeIndex == 175);
                var a175 = genFlv1361.Skeletons.AllSkeletons[a175Idx];
                Console.WriteLine($"    GEN Node[175] '{n175.Name}': p={n175.ParentIndex} flags={n175.Flags} t={n175.Translation} r={n175.Rotation}");
                Console.WriteLine($"    GEN Base[175]: node={b175.NodeIndex} p={b175.ParentIndex} fc={b175.FirstChildIndex} ns={b175.NextSiblingIndex} ps={b175.PreviousSiblingIndex}");
                Console.WriteLine($"    GEN All[{a175Idx}]: node={a175.NodeIndex} p={a175.ParentIndex} fc={a175.FirstChildIndex} ns={a175.NextSiblingIndex} ps={a175.PreviousSiblingIndex}");
                // Check ALL root-level namedVariants in vanilla vs generated _c.hkx!
                Console.WriteLine($"    VANILLA _c.hkx variants: {string.Join(", ", root1361.m_namedVariants.Select(v => $"{v.m_name}:{v.m_className}"))}");
                Console.WriteLine($"    GEN     _c.hkx variants: {string.Join(", ", genRoot.m_namedVariants.Select(v => $"{v.m_name}:{v.m_className}"))}");
                // Check if vanilla bd_m_1361 has any OTHER hkaSkeleton or hclClothContainer references!
                var vanClothNodes = vanFlv1361.Nodes.Select((n, i) => (n, i)).Where(x => x.n.Name.StartsWith("[cloth]")).ToList();
                var vanSkelCloth = vanSkel.m_bones.Select((b, i) => (b, i)).Where(x => (x.b.m_name ?? "").StartsWith("[cloth]")).ToList();
                Console.WriteLine($"    VANILLA [cloth] nodes in FLVER ({vanClothNodes.Count}): {string.Join(", ", vanClothNodes.Take(6).Select(x => $"{x.i}:{x.n.Name}(p={x.n.ParentIndex})"))}");
                Console.WriteLine($"    VANILLA [cloth] bones in HKX   ({vanSkelCloth.Count}): {string.Join(", ", vanSkelCloth.Take(6).Select(x => $"{x.i}:{x.b.m_name}(p={vanSkel.m_parentIndices[x.i]})"))}");
            }
            // Directly solve for exact Havok T_tri from vanilla localBoneTransform[0]!
            var rrWorld = HavokClothBuilder.ComputeSkeletonBindWorldMatrices(rrSkel);
            var pR = new Vector3[10];
            for (int lane = 0; lane < 10; lane++)
                pR[tb0.m_vertexIndices[lane]] = HavokClothBuilder.UnpackVector3(rrSk.m_localPNs[0].m_localPosition[lane]);
            var simRr = rr.m_simClothDatas[0]!;
            Vector3 rv0 = pR[simRr.m_triangleIndices[t0 * 3]], rv1 = pR[simRr.m_triangleIndices[t0 * 3 + 1]], rv2 = pR[simRr.m_triangleIndices[t0 * 3 + 2]];
            Console.WriteLine($"  BD_RearRope tri0 verts: v0={rv0} v1={rv1} v2={rv2} centroid={(rv0 + rv1 + rv2) / 3f}");
            Console.WriteLine($"  BD_RearRope boneWorld[{b0}]: {rrWorld[b0]}");
            var vanL = rrMb.m_localBoneTransforms[0];
            Matrix4x4.Invert(vanL, out var invVanL);
            // If BoneWorld = Local * T_tri -> T_tri = Inv(Local) * BoneWorld
            Console.WriteLine($"  Solved T_tri (if Bone=Local*T_tri): {invVanL * rrWorld[b0]}");
            // If BoneWorld = T_tri * Local -> T_tri = BoneWorld * Inv(Local)
            Console.WriteLine($"  Solved T_tri (if Bone=T_tri*Local): {rrWorld[b0] * invVanL}");
            // Note HKLib Matrix4x4 might be column-major transposed! Check transpose too:
            var vanLT = Matrix4x4.Transpose(vanL);
            Matrix4x4.Invert(vanLT, out var invVanLT);
            Console.WriteLine($"  Solved T_tri_T (if col-major Local^T * T_tri = Bone): {invVanLT * rrWorld[b0]}");
            Console.WriteLine($"  Solved T_tri_T2 (if col-major T_tri * Local^T = Bone): {rrWorld[b0] * invVanLT}");
            // Also check actual Havok hclObjectSpaceDeformer controlBytes across ALL clothDatas in bd_m_1361 & bd_m_1760
            foreach (var xcd in cc1760.m_clothDatas.Concat(root1361.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First().m_clothDatas))
            {
                if (xcd == null) continue;
                var xsk = xcd.m_operators.OfType<hclObjectSpaceSkinPNOperator>().FirstOrDefault();
                if (xsk == null) continue;
                var xd = xsk.m_objectSpaceDeformer;
                Console.WriteLine($"  Deformer '{xcd.m_name}': verts={xd.m_startVertexIndex}..{xd.m_endVertexIndex} one={xd.m_oneBlendEntries.Count} two={xd.m_twoBlendEntries.Count} three={xd.m_threeBlendEntries.Count} four={xd.m_fourBlendEntries.Count} ctrl=[{string.Join(",", xd.m_controlBytes)}]");
            }
        }
        // Inspect Limgrave MSBs (m60_42_36_00 Church of Elleh & m60_42_37_00 Gatefront) enemy model frequency!
        string mapDir = Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\map\mapstudio");
        foreach (string mf in Directory.GetFiles(mapDir, "*.msb.dcx").OrderBy(x => x))
        {
            var msb = MSBE.Read(mf);
            var groups = msb.Parts.Enemies
                .GroupBy(e => e.ModelName)
                .OrderByDescending(g => g.Count());
            Console.WriteLine($"\n--- MSB {Path.GetFileName(mf)} Enemies ({msb.Parts.Enemies.Count} total) ---");
            foreach (var g in groups)
                Console.WriteLine($"  {g.Key}: count={g.Count()} sampleNpcParam={g.First().NPCParamID} samplePos={g.First().Position}");
        }
    }

    public static void InspectVanillaChrs(string repoRoot)
    {
        // Quick audit of generated bd_m_1361 vs W04c working bd_m_1361 + bd_m_1360 + generated c4351!
        foreach (var (lbl, fp) in new[] {
            ("W04c_bd_m_1361", Path.Combine(repoRoot, @"backups\W08b-before\mod-assets-parts\bd_m_1361.partsbnd.dcx")),
            ("CUR _bd_m_1361", Path.Combine(repoRoot, @"mod-assets\parts\bd_m_1361.partsbnd.dcx")),
            ("CUR _bd_m_1360", Path.Combine(repoRoot, @"mod-assets\parts\bd_m_1360.partsbnd.dcx")),
            ("CUR _c4351    ", Path.Combine(repoRoot, @"mod-assets\chr\c4351.chrbnd.dcx")),
        })
        {
            if (!File.Exists(fp)) continue;
            var bnd = BND4.Read(fp);
            var flv = FLVER2.Read(bnd.Files.First(f => f.Name.EndsWith(".flver", StringComparison.OrdinalIgnoreCase)).Bytes);
            Console.WriteLine($"[AUDIT {lbl}] files=[{string.Join(",", bnd.Files.Select(f => $"{f.ID}:{Path.GetFileName(f.Name)}({f.Bytes.Length})"))}]");
            Console.WriteLine($"  FLVER nodes={flv.Nodes.Count} baseSkel={flv.Skeletons?.BaseSkeleton.Count} allSkel={flv.Skeletons?.AllSkeletons.Count} meshes={flv.Meshes.Count} mats={flv.Materials.Count} bbox=({flv.Header.BoundingBoxMin}..{flv.Header.BoundingBoxMax})");
            for (int mi = 0; mi < flv.Meshes.Count; mi++)
            {
                var m = flv.Meshes[mi];
                var mat = flv.Materials[m.MaterialIndex];
                Console.WriteLine($"    mesh[{mi}] mat='{mat.Name}' mtd='{Path.GetFileName(mat.MTD)}' verts={m.Vertices.Count} fs={m.FaceSets.Count} dyn={m.Dynamic} tex0='{mat.Textures.FirstOrDefault()?.Path}'");
            }
            var tpfE = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase));
            if (tpfE != null)
            {
                var tpf = TPF.Read(tpfE.Bytes);
                Console.WriteLine($"  TPF texs=[{string.Join(", ", tpf.Textures.Select(t => $"{t.Name}(0x{t.Format:X2},{t.Bytes.Length}B)"))}]");
            }
        }
        // Vertex-level diff: W04c_bd_m_1361 vs CUR_bd_m_1361!
        {
            var wFlv = FLVER2.Read(BND4.Read(Path.Combine(repoRoot, @"backups\W08b-before\mod-assets-parts\bd_m_1361.partsbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            var cFlv = FLVER2.Read(BND4.Read(Path.Combine(repoRoot, @"mod-assets\parts\bd_m_1361.partsbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            int diffPos = 0, diffBone = 0;
            float maxDelta = 0f;
            for (int i = 0; i < wFlv.Meshes[0].Vertices.Count; i++)
            {
                var a = wFlv.Meshes[0].Vertices[i];
                var b = cFlv.Meshes[0].Vertices[i];
                float d = Vector3.Distance(a.Position, b.Position);
                if (d > 1e-4f) { diffPos++; maxDelta = MathF.Max(maxDelta, d); }
                if (a.BoneIndices[0] != b.BoneIndices[0] || MathF.Abs(a.BoneWeights[0] - b.BoneWeights[0]) > 0.01f) diffBone++;
            }
            Console.WriteLine($"[DIFF W04c vs CUR bd_m_1361] diffPos={diffPos} (maxDelta={maxDelta:F4}m) diffBone={diffBone}");
        }
        // Check c4351 vanilla vs generated Mesh[0] vertex/node/faceset fields!
        {
            var vFlv = FLVER2.Read(BND4.Read(Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\chr\c4351.chrbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            var gFlv = FLVER2.Read(BND4.Read(Path.Combine(repoRoot, @"mod-assets\chr\c4351.chrbnd.dcx")).Files.First(f => f.ID == 200).Bytes);
            Console.WriteLine($"[CHECK c4351] van Node[0]='{vFlv.Nodes[0].Name}' flags={vFlv.Nodes[0].Flags} base0={vFlv.Skeletons?.BaseSkeleton[0].NodeIndex} all0={vFlv.Skeletons?.AllSkeletons.FindIndex(b => b.NodeIndex == 0)}");
            Console.WriteLine($"[CHECK c4351] van Mesh[0]: dyn={vFlv.Meshes[0].Dynamic} useBW={vFlv.Meshes[0].UseBoneWeights} nodeIdx={vFlv.Meshes[0].NodeIndex} v0.bi=({vFlv.Meshes[0].Vertices[0].BoneIndices[0]},{vFlv.Meshes[0].Vertices[0].BoneIndices[1]}) v0.bw=({vFlv.Meshes[0].Vertices[0].BoneWeights[0]:F2},{vFlv.Meshes[0].Vertices[0].BoneWeights[1]:F2})");
            Console.WriteLine($"[CHECK c4351] gen Mesh[0]: dyn={gFlv.Meshes[0].Dynamic} useBW={gFlv.Meshes[0].UseBoneWeights} nodeIdx={gFlv.Meshes[0].NodeIndex} v0.bi=({gFlv.Meshes[0].Vertices[0].BoneIndices[0]},{gFlv.Meshes[0].Vertices[0].BoneIndices[1]}) v0.bw=({gFlv.Meshes[0].Vertices[0].BoneWeights[0]:F2},{gFlv.Meshes[0].Vertices[0].BoneWeights[1]:F2})");
            Console.WriteLine($"[CHECK c4351] van FaceSet flags=[{string.Join(",", vFlv.Meshes[0].FaceSets.Select(fs => fs.Flags))}]");
        }
        string chrDir = Path.Combine(repoRoot, @"backups\W08b-before\vanilla-parts\chr");
        foreach (string path in Directory.GetFiles(chrDir, "*.chrbnd.dcx").OrderBy(x => x))
        {
            Console.WriteLine($"\n================ {Path.GetFileName(path)} ================");
            var bnd = BND4.Read(path);
            foreach (var f in bnd.Files)
                Console.WriteLine($"  BND id={f.ID} name='{f.Name}' size={f.Bytes.Length}");
            var flvEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".flver", StringComparison.OrdinalIgnoreCase));
            if (flvEntry != null)
            {
                var flv = FLVER2.Read(flvEntry.Bytes);
                Console.WriteLine($"  FLVER: ver=0x{flv.Header.Version:X} nodes={flv.Nodes.Count} meshes={flv.Meshes.Count} mats={flv.Materials.Count} dummies={flv.Dummies.Count} bbox=({flv.Header.BoundingBoxMin} .. {flv.Header.BoundingBoxMax})");
                Console.WriteLine($"  First 10 nodes: {string.Join(", ", flv.Nodes.Take(10).Select((n, i) => $"{i}:{n.Name}"))}");
                for (int mi = 0; mi < Math.Min(flv.Meshes.Count, 8); mi++)
                {
                    var m = flv.Meshes[mi];
                    var mat = flv.Materials[m.MaterialIndex];
                    Console.WriteLine($"    mesh[{mi}]: mat='{mat.Name}' mtd='{Path.GetFileName(mat.MTD)}' verts={m.Vertices.Count} dyn={m.Dynamic} nodeIdx={m.NodeIndex}");
                }
            }
            var tpfEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase));
            if (tpfEntry != null)
            {
                var tpf = TPF.Read(tpfEntry.Bytes);
                Console.WriteLine($"  TPF: textures={tpf.Textures.Count} ({string.Join(", ", tpf.Textures.Take(8).Select(t => $"{t.Name}:0x{t.Format:X2}"))})");
            }
            // Extra detail for c4351 (Gate c target candidate)
            if (Path.GetFileName(path).Equals("c4351.chrbnd.dcx", StringComparison.OrdinalIgnoreCase) && flvEntry != null)
            {
                var flv = FLVER2.Read(flvEntry.Bytes);
                var rootNodes = flv.Nodes.Select((n, i) => (n, i)).Where(x => x.n.ParentIndex < 0 || x.n.Name.Contains("Master", StringComparison.OrdinalIgnoreCase) || x.n.Name.Contains("Root", StringComparison.OrdinalIgnoreCase) || x.n.Name.Equals("Pelvis", StringComparison.OrdinalIgnoreCase));
                Console.WriteLine($"  c4351 root/pelvis nodes: {string.Join(", ", rootNodes.Select(x => $"{x.i}:'{x.n.Name}'(p={x.n.ParentIndex},t={x.n.Translation})"))}");
                var m0 = flv.Meshes[0];
                var mat0 = flv.Materials[m0.MaterialIndex];
                Console.WriteLine($"  c4351 mat[0]: name='{mat0.Name}' mtd='{mat0.MTD}' gxIdx={mat0.GXIndex} texs=[{string.Join(", ", mat0.Textures.Select(t => $"{t.ParamName}={t.Path}"))}]");
                foreach (var vb in m0.VertexBuffers)
                    Console.WriteLine($"  c4351 mesh[0] VB layout[{vb.LayoutIndex}]: [{string.Join(", ", flv.BufferLayouts[vb.LayoutIndex].Select(l => $"{l.Semantic}({l.Index}):{l.Type}"))}]");
                foreach (string tbName in new[] { "c4351_h.texbnd.dcx", "c4351_l.texbnd.dcx" })
                {
                    string tbPath = Path.Combine(chrDir, tbName);
                    if (!File.Exists(tbPath)) continue;
                    var tb = BND4.Read(tbPath);
                    Console.WriteLine($"  {tbName}: entries={tb.Files.Count}");
                    foreach (var f in tb.Files.Take(4))
                    {
                        Console.WriteLine($"    id={f.ID} name='{f.Name}' size={f.Bytes.Length}");
                        if (f.Name.EndsWith(".tpf", StringComparison.OrdinalIgnoreCase))
                        {
                            var tpf = TPF.Read(f.Bytes);
                            Console.WriteLine($"      TPF plat={tpf.Platform} enc={tpf.Encoding} flag2={tpf.Flag2} texs={tpf.Textures.Count}: {string.Join(", ", tpf.Textures.Take(6).Select(t => $"{t.Name}(fmt=0x{t.Format:X2},mips={t.Mipmaps})"))}");
                        }
                    }
                }
            }
        }
    }
}
