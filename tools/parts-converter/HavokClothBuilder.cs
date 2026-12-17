using System.Numerics;
using HKLib.hk2018;
using HKLib.Serialization.hk2018.Binary;
using SoulsFormats;

namespace PartsConverter;

/// Native Elden Ring 1.16 Havok Cloth 2018 (`hclClothContainer` + `hclSimClothData` +
/// `hclSimpleMeshBoneDeformOperator` + `hclCapsuleShape`/`hclTaperedCapsuleShape` collidables)
/// soft-cloth generator for FFXIV Samurai attire (`W08b` Gate b).
///
/// Architecture (verified empirically against vanilla `BD_M_1361_c.hkx`, `BD_M_1760_c.hkx`, `BD_M_1800_c.hkx`):
/// - Simulates true 2D particle-mesh sheets (`hclSimClothData`) with Stretch + Standard (structural/shear) +
///   BendStiffness + LocalRange (anti-explosion sphere clamp) + Transition constraints and body capsule colliders.
/// - Drives a dense multi-tier grid of `[cloth]SAM_*` bones in `hkaSkeleton` & `FLVER2.Nodes` via
///   `hclSimpleMeshBoneDeformOperator` so display meshes keep clean 1-VB `C[AMSN]` shaders and 1:1 empty `CLM2`.
public static class HavokClothBuilder
{
    public readonly record struct ClothSheetSpec(
        string Name,
        string BonePrefix,
        string ParentBoneName,
        int Cols,
        int Rows,
        bool WrapAroundU,
        Vector3[] ParticlePositions,
        Vector3[] ParticleNormals,
        bool[] FixedMask,
        float[] LocalRangeMaxDist,
        float GravityY,
        float Damping,
        float StretchStiffness,
        float StandardStiffness,
        float BendStiffness,
        float ParticleRadius,
        string[] ColliderBones,
        (int Col, int Row, string BoneName)[] DrivenBones);

    /// Exact Havok 2018 `hkPackedVector3` encoder verified bit-for-bit against vanilla `BD_RearRope`:
    /// `decoded[i] = ((int)m_values[i] << 16) * BitConverter.Int32BitsToSingle((int)m_values[3] << 16)`.
    public static hkPackedVector3 PackVector3(Vector3 v)
    {
        float maxAbs = MathF.Max(MathF.Abs(v.X), MathF.Max(MathF.Abs(v.Y), MathF.Abs(v.Z)));
        int exp = -14;
        if (maxAbs > 1e-6f)
        {
            exp = (int)MathF.Floor(MathF.Log2(maxAbs)) + 1;
            exp = Math.Clamp(exp, -14, 14);
        }
        // Quantum = 2^(exp - 15); float scale = 2^(exp - 31) => IEEE754 biased exp = 127 + exp - 31 = 96 + exp
        float quantum = MathF.Pow(2f, exp - 15);
        short exp16 = (short)((96 + exp) << 7);
        var pv = new hkPackedVector3();
        pv.m_values[0] = (short)Math.Clamp((int)MathF.Round(v.X / quantum), -32767, 32767);
        pv.m_values[1] = (short)Math.Clamp((int)MathF.Round(v.Y / quantum), -32767, 32767);
        pv.m_values[2] = (short)Math.Clamp((int)MathF.Round(v.Z / quantum), -32767, 32767);
        pv.m_values[3] = exp16;
        return pv;
    }

    public static Vector3 UnpackVector3(hkPackedVector3 pv)
    {
        float scale = BitConverter.Int32BitsToSingle(((int)pv.m_values[3]) << 16);
        return new Vector3(
            ((int)pv.m_values[0] << 16) * scale,
            ((int)pv.m_values[1] << 16) * scale,
            ((int)pv.m_values[2] << 16) * scale);
    }

    /// Compute model-space bind transforms (`System.Numerics.Matrix4x4` row-vector convention matching HKLib)
    /// for every bone in `hkaSkeleton`.
    public static Matrix4x4[] ComputeSkeletonBindWorldMatrices(hkaSkeleton skel)
    {
        int n = skel.m_bones.Count;
        var world = new Matrix4x4[n];
        for (int i = 0; i < n; i++)
        {
            var pose = skel.m_referencePose[i];
            var q = Quaternion.Normalize(pose.m_rotation);
            var s = new Vector3(pose.m_scale.X, pose.m_scale.Y, pose.m_scale.Z);
            if (s.LengthSquared() < 1e-6f) s = Vector3.One;
            var t = new Vector3(pose.m_translation.X, pose.m_translation.Y, pose.m_translation.Z);
            var local = Matrix4x4.CreateScale(s) * Matrix4x4.CreateFromQuaternion(q) * Matrix4x4.CreateTranslation(t);
            int p = skel.m_parentIndices[i];
            world[i] = (p >= 0 && p < i) ? local * world[p] : local;
        }
        return world;
    }

    /// Havok `hclSimpleMeshBoneDeformOperator` exact triangle basis matrix `T_tri` (row-vector convention),
    /// reverse-engineered to 6 decimal places from vanilla `BD_M_1361_c.hkx` `BD_RearRope.m_localBoneTransforms[0]`:
    /// `c = (v0 + v1 + v2) / 3`, Row 0 = `v0 - c`, Row 1 = `v1 - c`, Row 2 = `(v0 - c) x (v1 - c)`, Row 3 = `c`.
    public static Matrix4x4 ComputeHavokTriangleFrame(Vector3 v0, Vector3 v1, Vector3 v2)
    {
        var c = (v0 + v1 + v2) / 3f;
        var e0 = v0 - c;
        var e1 = v1 - c;
        var n = Vector3.Cross(e0, e1);
        return new Matrix4x4(
            e0.X, e0.Y, e0.Z, 0f,
            e1.X, e1.Y, e1.Z, 0f,
            n.X,  n.Y,  n.Z,  0f,
            c.X,  c.Y,  c.Z,  1f);
    }

    /// Compute `hclSimpleMeshBoneDeformOperator.m_localBoneTransforms[i]` = `BoneWorld_bind * Inverse(T_tri_bind)`.
    public static Matrix4x4 ComputeLocalBoneTransform(Matrix4x4 boneWorldBind, Vector3 v0, Vector3 v1, Vector3 v2)
    {
        var triFrame = ComputeHavokTriangleFrame(v0, v1, v2);
        if (!Matrix4x4.Invert(triFrame, out var invTri))
            throw new InvalidOperationException("Degenerate cloth simulation triangle cannot drive a cloth bone");
        return boneWorldBind * invTri;
    }

    /// Append a new `[cloth]` bone cleanly to BOTH `hkaSkeleton` and `FLVER2.Nodes` (preserving parent linkage).
    private static int AppendClothBone(
        hkaSkeleton skel,
        List<Matrix4x4> skelWorldMats,
        FLVER2 flv,
        string boneName,
        string parentBoneName,
        Vector3 worldPos)
    {
        int skelParentIdx = -1;
        for (int i = 0; i < skel.m_bones.Count; i++)
        {
            if (string.Equals(skel.m_bones[i].m_name, parentBoneName, StringComparison.OrdinalIgnoreCase))
            {
                skelParentIdx = i;
                break;
            }
        }
        if (skelParentIdx < 0) skelParentIdx = 0;

        Matrix4x4.Invert(skelWorldMats[skelParentIdx], out var invParentWorld);
        var boneWorldBind = Matrix4x4.CreateTranslation(worldPos);
        var boneLocal = boneWorldBind * invParentWorld;
        Matrix4x4.Decompose(boneLocal, out _, out var localRot, out var localPos);
        localRot = Quaternion.Normalize(localRot);

        int newSkelIdx = skel.m_bones.Count;
        skel.m_bones.Add(new hkaBone { m_name = boneName, m_lockTranslation = false });
        skel.m_parentIndices.Add((short)skelParentIdx);
        skel.m_referencePose.Add(new hkQsTransform
        {
            m_translation = new Vector4(localPos, 0f),
            m_rotation = localRot,
            m_scale = Vector4.One,
        });
        skelWorldMats.Add(boneWorldBind);

        // Mirror into FLVER2.Nodes if not already present (compute local TRS from FLVER parent chain!)
        int flvIdx = flv.Nodes.FindIndex(n => n.Name.Equals(boneName, StringComparison.OrdinalIgnoreCase));
        if (flvIdx < 0)
        {
            int flvParentIdx = flv.Nodes.FindIndex(n =>
                !n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled) &&
                !n.Flags.HasFlag(FLVER.Node.NodeFlags.DummyOwner) &&
                n.Name.Equals(parentBoneName, StringComparison.OrdinalIgnoreCase));
            if (flvParentIdx < 0) flvParentIdx = 0;

            Matrix4x4 flvParentWorld = ComputeFlverNodeWorldMatrix(flv.Nodes, flvParentIdx);
            Matrix4x4.Invert(flvParentWorld, out var invFlvParent);
            Matrix4x4 flvLocal = boneWorldBind * invFlvParent;
            Matrix4x4.Decompose(flvLocal, out _, out var flvQ, out var flvT);
            Vector3 euler = QuaternionToFlverEuler(flvQ);

            int newFlvIdx = flv.Nodes.Count;
            var newNode = new FLVER.Node
            {
                Name = boneName,
                ParentIndex = (short)flvParentIdx,
                FirstChildIndex = -1,
                NextSiblingIndex = -1,
                PreviousSiblingIndex = -1,
                Translation = flvT,
                Rotation = euler,
                Scale = Vector3.One,
                Flags = FLVER.Node.NodeFlags.Bone,
                BoundingBoxMin = new Vector3(-0.08f, -0.08f, -0.08f),
                BoundingBoxMax = new Vector3(0.08f, 0.08f, 0.08f),
            };
            // Link into parent's child/sibling list
            var parentNode = flv.Nodes[flvParentIdx];
            if (parentNode.FirstChildIndex < 0)
            {
                parentNode.FirstChildIndex = (short)newFlvIdx;
            }
            else
            {
                int sib = parentNode.FirstChildIndex;
                while (flv.Nodes[sib].NextSiblingIndex >= 0)
                    sib = flv.Nodes[sib].NextSiblingIndex;
                flv.Nodes[sib].NextSiblingIndex = (short)newFlvIdx;
                newNode.PreviousSiblingIndex = (short)sib;
            }
            flv.Nodes.Add(newNode);

            // CRITICAL (Elden Ring FLVER2 0x2001A): mirror every added bone into BOTH
            // `FLVER2.Skeletons.BaseSkeleton` (1:1 with Nodes) AND `FLVER2.Skeletons.AllSkeletons`!
            // Without this, ER reads out-of-bounds inverse-bind matrices and vertices explode to infinity.
            if (flv.Skeletons != null)
            {
                var baseSkel = flv.Skeletons.BaseSkeleton;
                int newBaseIdx = baseSkel.Count;
                var newBaseBone = new FLVER2.SkeletonSet.Bone(newFlvIdx)
                {
                    ParentIndex = (short)flvParentIdx,
                    FirstChildIndex = -1,
                    NextSiblingIndex = -1,
                    PreviousSiblingIndex = -1,
                };
                if (flvParentIdx >= 0 && flvParentIdx < baseSkel.Count)
                {
                    var pBase = baseSkel[flvParentIdx];
                    if (pBase.FirstChildIndex < 0)
                    {
                        pBase.FirstChildIndex = (short)newBaseIdx;
                    }
                    else
                    {
                        int sib = pBase.FirstChildIndex;
                        while (baseSkel[sib].NextSiblingIndex >= 0)
                            sib = baseSkel[sib].NextSiblingIndex;
                        baseSkel[sib].NextSiblingIndex = (short)newBaseIdx;
                        newBaseBone.PreviousSiblingIndex = (short)sib;
                    }
                }
                baseSkel.Add(newBaseBone);

                var allSkel = flv.Skeletons.AllSkeletons;
                int allParentIdx = allSkel.FindIndex(b => b.NodeIndex == flvParentIdx);
                int newAllIdx = allSkel.Count;
                var newAllBone = new FLVER2.SkeletonSet.Bone(newFlvIdx)
                {
                    ParentIndex = (short)allParentIdx,
                    FirstChildIndex = -1,
                    NextSiblingIndex = -1,
                    PreviousSiblingIndex = -1,
                };
                if (allParentIdx >= 0)
                {
                    var pAll = allSkel[allParentIdx];
                    if (pAll.FirstChildIndex < 0)
                    {
                        pAll.FirstChildIndex = (short)newAllIdx;
                    }
                    else
                    {
                        int sib = pAll.FirstChildIndex;
                        while (allSkel[sib].NextSiblingIndex >= 0)
                            sib = allSkel[sib].NextSiblingIndex;
                        allSkel[sib].NextSiblingIndex = (short)newAllIdx;
                        newAllBone.PreviousSiblingIndex = (short)sib;
                    }
                }
                allSkel.Add(newAllBone);
            }
        }

        return newSkelIdx;
    }

    /// FromSoftware FLVER2 node rotation order: `Ry(Y) * Rz(Z) * Rx(X)` in row-vector convention.
    public static Matrix4x4 ComputeFlverNodeWorldMatrix(IReadOnlyList<FLVER.Node> nodes, int idx)
    {
        var chain = new Stack<int>();
        int cur = idx;
        int guard = 0;
        while (cur >= 0 && cur < nodes.Count && guard++ < 64)
        {
            chain.Push(cur);
            cur = nodes[cur].ParentIndex;
        }
        Matrix4x4 world = Matrix4x4.Identity;
        while (chain.Count > 0)
        {
            var n = nodes[chain.Pop()];
            var m = Matrix4x4.CreateScale(n.Scale)
                * Matrix4x4.CreateRotationX(n.Rotation.X)
                * Matrix4x4.CreateRotationZ(n.Rotation.Z)
                * Matrix4x4.CreateRotationY(n.Rotation.Y)
                * Matrix4x4.CreateTranslation(n.Translation);
            world = m * world;
        }
        return world;
    }

    private static Vector3 QuaternionToFlverEuler(Quaternion q)
    {
        // Decompose `M = Rx(x) * Rz(z) * Ry(y)` (row-vector convention)
        var m = Matrix4x4.CreateFromQuaternion(Quaternion.Normalize(q));
        float sinZ = Math.Clamp(m.M12, -1f, 1f);
        float z = MathF.Asin(sinZ);
        float cosZ = MathF.Cos(z);
        float x, y;
        if (MathF.Abs(cosZ) > 1e-4f)
        {
            x = MathF.Atan2(-m.M32, m.M22);
            y = MathF.Atan2(-m.M13, m.M11);
        }
        else
        {
            x = MathF.Atan2(m.M23, m.M33);
            y = 0f;
        }
        return new Vector3(x, y, z);
    }

    private static hclCapsuleShape CreateCapsuleShape(Vector3 start, Vector3 end, float radius)
    {
        var d = end - start;
        float lenSq = d.LengthSquared();
        var dir = lenSq > 1e-8f ? Vector3.Normalize(d) : Vector3.UnitX;
        return new hclCapsuleShape
        {
            m_start = new Vector4(start, 0f),
            m_end = new Vector4(end, 0f),
            m_dir = new Vector4(dir, 0f),
            m_radius = radius,
            m_capLenSqrdInv = lenSq > 1e-8f ? 1f / lenSq : 1f,
            m_propertyBag = new hkPropertyBag(),
        };
    }

    private static hclTaperedCapsuleShape CreateTaperedCapsuleShape(Vector3 small, Vector3 big, float rSmall, float rBig)
    {
        // Havok hclTaperedCapsuleShape exact geometric parameterization (verified on bd_m_1800 / lg_m_1760)
        var lVec = big - small;
        float l = lVec.Length();
        if (l < 1e-5f) { lVec = new Vector3(0.1f, 0, 0); l = 0.1f; }
        var coneAxis = lVec / l;
        float dR = MathF.Max(1e-4f, rBig - rSmall);
        float sinTheta = Math.Clamp(dR / l, 0.001f, 0.99f);
        float cosTheta = MathF.Sqrt(MathF.Max(1e-6f, 1f - sinTheta * sinTheta));
        float tanTheta = sinTheta / cosTheta;
        float d = rSmall / sinTheta;
        var coneApex = small - coneAxis * d;
        var dVec = coneAxis * d;
        return new hclTaperedCapsuleShape
        {
            m_small = new Vector4(small, 0f),
            m_big = new Vector4(big, 0f),
            m_coneApex = new Vector4(coneApex, 0f),
            m_coneAxis = new Vector4(coneAxis, 0f),
            m_lVec = new Vector4(lVec, 0f),
            m_dVec = new Vector4(dVec, 0f),
            m_tanThetaVecNeg = new Vector4(-tanTheta, -tanTheta, -tanTheta, -tanTheta),
            m_smallRadius = rSmall,
            m_bigRadius = rBig,
            m_l = l,
            m_d = d,
            m_cosTheta = cosTheta,
            m_sinTheta = sinTheta,
            m_tanTheta = tanTheta,
            m_tanThetaSqr = tanTheta * tanTheta,
            m_propertyBag = new hkPropertyBag(),
        };
    }

    private static hclCollidable BuildBodyCollidable(string boneName)
    {
        // Empirically verified Elden Ring c0000 bone-local capsule dimensions from vanilla bd_m_1800 / lg_m_1760 / bd_m_1361
        hclShape shape = boneName switch
        {
            "Pelvis" => CreateCapsuleShape(new Vector3(0f, -0.055f, 0f), new Vector3(0f, 0.055f, 0f), 0.105f),
            "Spine2" => CreateCapsuleShape(new Vector3(-0.08f, 0f, 0f), new Vector3(0.12f, 0f, 0f), 0.125f),
            "L_Thigh" or "L_ThighTwist" => CreateTaperedCapsuleShape(new Vector3(-0.18f, 0f, 0f), new Vector3(0.17f, 0f, 0f), 0.102f, 0.118f),
            "R_Thigh" or "R_ThighTwist" => CreateTaperedCapsuleShape(new Vector3(-0.18f, 0f, 0f), new Vector3(0.17f, 0f, 0f), 0.102f, 0.118f),
            "L_Calf" or "L_CalfTwist" => CreateCapsuleShape(new Vector3(-0.02f, 0f, 0f), new Vector3(0.36f, 0f, 0f), 0.095f),
            "R_Calf" or "R_CalfTwist" => CreateCapsuleShape(new Vector3(-0.02f, 0f, 0f), new Vector3(0.36f, 0f, 0f), 0.095f),
            "L_UpperArm" or "R_UpperArm" => CreateCapsuleShape(new Vector3(-0.10f, 0f, 0f), new Vector3(0.16f, 0f, 0f), 0.068f),
            "L_Forearm" or "R_Forearm" => CreateCapsuleShape(new Vector3(-0.06f, 0f, 0f), new Vector3(0.20f, 0f, 0f), 0.058f),
            _ => CreateCapsuleShape(new Vector3(-0.05f, 0f, 0f), new Vector3(0.05f, 0f, 0f), 0.08f),
        };
        return new hclCollidable
        {
            m_name = $"SAM_Collidable_{boneName}",
            m_transform = Matrix4x4.Identity,
            m_linearVelocity = Vector4.Zero,
            m_angularVelocity = Vector4.Zero,
            m_shape = shape,
            m_pinchDetectionRadius = 0.02f,
            m_pinchDetectionPriority = 0,
            m_pinchDetectionEnabled = false,
            m_virtualCollisionPointCollisionEnabled = false,
            m_enabled = true,
            m_propertyBag = new hkPropertyBag(),
        };
    }

    /// Build one complete native Havok 2018 `hclClothData` using a cloned vanilla template for runtime
    /// buffer layouts & 5-state dependency graphs, populated with our exact custom particle mesh,
    /// constraints, body collidables, and `[cloth]SAM_*` driven bones.
    public static hclClothData BuildClothDataFromTemplate(
        hclClothData templateBoneCloth,
        hkaSkeleton skel,
        List<Matrix4x4> skelWorldMats,
        FLVER2 flv,
        ClothSheetSpec spec)
    {
        int numParticles = spec.ParticlePositions.Length;
        int numCols = spec.Cols;
        int numRows = spec.Rows;

        // 1. Triangulate grid (two triangles per quad)
        int quadCols = spec.WrapAroundU ? numCols : numCols - 1;
        var triIndices = new List<ushort>(quadCols * (numRows - 1) * 6);
        int PIdx(int c, int r) => r * numCols + (c % numCols);

        for (int r = 0; r < numRows - 1; r++)
        {
            for (int c = 0; c < quadCols; c++)
            {
                int cNext = (c + 1) % numCols;
                ushort p00 = (ushort)PIdx(c, r);
                ushort p10 = (ushort)PIdx(cNext, r);
                ushort p01 = (ushort)PIdx(c, r + 1);
                ushort p11 = (ushort)PIdx(cNext, r + 1);
                triIndices.Add(p00); triIndices.Add(p01); triIndices.Add(p10);
                triIndices.Add(p10); triIndices.Add(p01); triIndices.Add(p11);
            }
        }
        int numTris = triIndices.Count / 3;

        // 2. Append driven `[cloth]SAM_*` bones to hkaSkeleton & FLVER2.Nodes and bind each to its quad's upper triangle
        var bonePairs = new List<hclSimpleMeshBoneDeformOperator.TriangleBonePair>(spec.DrivenBones.Length);
        var localBoneXforms = new List<Matrix4x4>(spec.DrivenBones.Length);
        foreach (var (col, row, boneName) in spec.DrivenBones)
        {
            int rClamp = Math.Clamp(row, 0, numRows - 2);
            int cClamp = Math.Clamp(col, 0, quadCols - 1);
            int triIdx = (rClamp * quadCols + cClamp) * 2;
            int i0 = triIndices[triIdx * 3];
            int i1 = triIndices[triIdx * 3 + 1];
            int i2 = triIndices[triIdx * 3 + 2];
            Vector3 v0 = spec.ParticlePositions[i0];
            Vector3 v1 = spec.ParticlePositions[i1];
            Vector3 v2 = spec.ParticlePositions[i2];
            Vector3 centroid = (v0 + v1 + v2) / 3f;

            int skelBoneIdx = AppendClothBone(skel, skelWorldMats, flv, boneName, spec.ParentBoneName, centroid);
            var localXform = ComputeLocalBoneTransform(skelWorldMats[skelBoneIdx], v0, v1, v2);
            bonePairs.Add(new hclSimpleMeshBoneDeformOperator.TriangleBonePair
            {
                m_boneOffset = (ushort)(skelBoneIdx * 64),
                m_triangleOffset = (ushort)(triIdx * 6),
            });
            localBoneXforms.Add(localXform);
        }

        // 3. Build `hclSimClothData` (particles, fixed pins, 5 constraint sets, collidables)
        var fixedParticles = new List<ushort>();
        var particleDatas = new List<hclSimClothData.ParticleData>(numParticles);
        var movePairs = new List<hclMoveParticlesOperator.VertexParticlePair>();
        var localConstraints = new List<hclLocalRangeConstraintSet.LocalConstraint>();
        var transitionParticles = new List<hclTransitionConstraintSet.PerParticle>(numParticles);

        for (int i = 0; i < numParticles; i++)
        {
            bool isFixed = spec.FixedMask[i];
            if (isFixed)
            {
                fixedParticles.Add((ushort)i);
                movePairs.Add(new hclMoveParticlesOperator.VertexParticlePair
                {
                    m_vertexIndex = (ushort)i,
                    m_particleIndex = (ushort)i,
                });
            }
            else
            {
                localConstraints.Add(new hclLocalRangeConstraintSet.LocalConstraint
                {
                    m_particleIndex = (ushort)i,
                    m_referenceVertex = (ushort)i,
                    m_maximumDistance = spec.LocalRangeMaxDist[i],
                    m_maxNormalDistance = spec.LocalRangeMaxDist[i],
                    m_minNormalDistance = -spec.LocalRangeMaxDist[i],
                });
            }
            particleDatas.Add(new hclSimClothData.ParticleData
            {
                m_mass = isFixed ? 0f : 1.0f,
                m_invMass = isFixed ? 0f : 1.0f,
                m_radius = spec.ParticleRadius,
                m_friction = 0.50f,
            });
            transitionParticles.Add(new hclTransitionConstraintSet.PerParticle
            {
                m_particleIndex = (ushort)i,
                m_referenceVertex = (ushort)i,
                m_toAnimDelay = 0f,
                m_toSimDelay = 0f,
                m_toSimMaxDistance = spec.LocalRangeMaxDist[i],
            });
        }

        // Stretch links (vertical warp threads from fixed row downward — prevents gravity sagging!)
        var stretchLinks = new List<hclStretchLinkConstraintSet.Link>();
        for (int r = 0; r < numRows - 1; r++)
        {
            for (int c = 0; c < numCols; c++)
            {
                int a = PIdx(c, r);
                int b = PIdx(c, r + 1);
                float dist = Vector3.Distance(spec.ParticlePositions[a], spec.ParticlePositions[b]);
                stretchLinks.Add(new hclStretchLinkConstraintSet.Link
                {
                    m_particleA = (ushort)a,
                    m_particleB = (ushort)b,
                    m_restLength = MathF.Max(dist, 0.01f),
                    m_stiffness = spec.StretchStiffness,
                });
            }
        }

        // Standard links (structural horizontal + vertical + diagonal shear for smooth fabric ripples)
        // CRITICAL (verified to 4 decimal places on vanilla BD_PelvisFrontArmor: 1.0 / 0.40 = 2.5000):
        // Havok `hclStandardLinkConstraintSet.Link.m_stiffness` is pre-divided by `(invMassA + invMassB)`.
        // Passing raw `k` without dividing by `invSum` produces PBD gain > 2.0 and exponential vertex explosion!
        var stdLinks = new List<hclStandardLinkConstraintSet.Link>();
        void AddStdLink(int a, int b, float targetGain)
        {
            if (spec.FixedMask[a] && spec.FixedMask[b]) return;
            float invSum = particleDatas[a].m_invMass + particleDatas[b].m_invMass;
            if (invSum <= 1e-6f) return;
            float dist = Vector3.Distance(spec.ParticlePositions[a], spec.ParticlePositions[b]);
            stdLinks.Add(new hclStandardLinkConstraintSet.Link
            {
                m_particleA = (ushort)a,
                m_particleB = (ushort)b,
                m_restLength = MathF.Max(dist, 0.01f),
                m_stiffness = Math.Clamp(targetGain, 0.05f, 0.90f) / invSum,
            });
        }
        for (int r = 0; r < numRows; r++)
        {
            for (int c = 0; c < quadCols; c++)
                AddStdLink(PIdx(c, r), PIdx((c + 1) % numCols, r), spec.StandardStiffness);
        }
        for (int r = 0; r < numRows - 1; r++)
        {
            for (int c = 0; c < numCols; c++)
                AddStdLink(PIdx(c, r), PIdx(c, r + 1), spec.StandardStiffness);
            for (int c = 0; c < quadCols; c++)
            {
                AddStdLink(PIdx(c, r), PIdx((c + 1) % numCols, r + 1), spec.StandardStiffness * 0.55f);
                AddStdLink(PIdx((c + 1) % numCols, r), PIdx(c, r + 1), spec.StandardStiffness * 0.55f);
            }
        }

        // Bend stiffness links across shared quad diagonal `(pA, pB)` with opposite wing vertices `(pC, pD)`.
        // CRITICAL (verified to 4 decimal places on vanilla BD_PelvisFrontArmor & BD_M_1760 BD_cloth):
        // - Weights MUST satisfy `wA + wB = +1` and `wC + wD = -1` (total sum == 0) so `sum(w_i * p_i)` is curvature!
        // - `m_bendStiffness` MUST be NEGATIVE (`-k_bend / sum(invMass_i * w_i^2)`, e.g. `-1.0 / (0.40 * 0.5) = -5.0000`).
        var bendLinks = new List<hclBendStiffnessConstraintSet.Link>();
        for (int r = 0; r < numRows - 1; r++)
        {
            for (int c = 0; c < quadCols; c++)
            {
                int pA = PIdx(c, r);
                int pB = PIdx((c + 1) % numCols, r + 1);
                int pC = PIdx(c, r + 1);
                int pD = PIdx((c + 1) % numCols, r);
                if (spec.FixedMask[pA] && spec.FixedMask[pB] && spec.FixedMask[pC] && spec.FixedMask[pD]) continue;
                const float wA = 0.5f, wB = 0.5f, wC = -0.5f, wD = -0.5f;
                float denom = particleDatas[pA].m_invMass * (wA * wA)
                            + particleDatas[pB].m_invMass * (wB * wB)
                            + particleDatas[pC].m_invMass * (wC * wC)
                            + particleDatas[pD].m_invMass * (wD * wD);
                if (denom <= 1e-6f) continue;
                bendLinks.Add(new hclBendStiffnessConstraintSet.Link
                {
                    m_particleA = (ushort)pA,
                    m_particleB = (ushort)pB,
                    m_particleC = (ushort)pC,
                    m_particleD = (ushort)pD,
                    m_weightA = wA,
                    m_weightB = wB,
                    m_weightC = wC,
                    m_weightD = wD,
                    m_bendStiffness = -Math.Clamp(spec.BendStiffness, 0.05f, 0.70f) / denom,
                    m_restCurvature = 0f,
                });
            }
        }

        var stretchSet = new hclStretchLinkConstraintSet { m_name = "StretchLink Constraint", m_constraintId = new hkHandle<uint> { m_value = 0 }, m_links = stretchLinks, m_propertyBag = new hkPropertyBag() };
        var stdSet = new hclStandardLinkConstraintSet { m_name = "StandardLink Constraint", m_constraintId = new hkHandle<uint> { m_value = 1 }, m_links = stdLinks, m_propertyBag = new hkPropertyBag() };
        var localSet = new hclLocalRangeConstraintSet
        {
            m_name = "LocalRange Constraint",
            m_constraintId = new hkHandle<uint> { m_value = 2 },
            m_localConstraints = localConstraints,
            m_referenceMeshBufferIdx = 0,
            m_stiffness = 1.0f,
            m_shapeType = hclLocalRangeConstraintSet.ShapeType.SHAPE_SPHERE,
            m_applyNormalComponent = true,
            m_propertyBag = new hkPropertyBag(),
        };
        var bendSet = new hclBendStiffnessConstraintSet
        {
            m_name = "BendStiffness Constraint",
            m_constraintId = new hkHandle<uint> { m_value = 3 },
            m_links = bendLinks,
            m_maxRestPoseHeightSq = 1e-4f,
            m_clampBendStiffness = true,
            m_useRestPoseConfig = true,
            m_propertyBag = new hkPropertyBag(),
        };
        var transSet = new hclTransitionConstraintSet
        {
            m_name = $"Transition constraint {spec.Name}_sim",
            m_constraintId = new hkHandle<uint> { m_value = 4 },
            m_perParticleData = transitionParticles,
            m_toAnimPeriod = 0.1f,
            m_toAnimPlusDelayPeriod = 0.1f,
            m_toSimPeriod = 0.1f,
            m_toSimPlusDelayPeriod = 0.1f,
            m_referenceMeshBufferIdx = 0,
            m_propertyBag = new hkPropertyBag(),
        };

        // Collidables bound to real skeleton bones
        var collidables = new List<hclCollidable?>();
        var colPinchDatas = new List<hclSimClothData.CollidablePinchingData>();
        var colXformIndices = new List<uint>();
        var colOffsets = new List<Matrix4x4>();
        foreach (string cb in spec.ColliderBones)
        {
            int skIdx = -1;
            for (int i = 0; i < skel.m_bones.Count; i++)
            {
                if (string.Equals(skel.m_bones[i].m_name, cb, StringComparison.OrdinalIgnoreCase))
                {
                    skIdx = i;
                    break;
                }
            }
            if (skIdx < 0) continue;
            collidables.Add(BuildBodyCollidable(cb));
            // CRITICAL (verified at eldenring.exe+0x015D3DF1): Havok hclSimClothInstance constructor
            // unconditionally indexes m_collidablePinchingDatas[i] for every per-instance collidable!
            colPinchDatas.Add(new hclSimClothData.CollidablePinchingData
            {
                m_pinchDetectionEnabled = false,
                m_pinchDetectionPriority = 0,
                m_pinchDetectionRadius = 0.01f,
            });
            colXformIndices.Add((uint)skIdx);
            colOffsets.Add(Matrix4x4.Identity);
        }

        // Per-particle collision masks (`(1 << collidables.Count) - 1` for free particles, 0 for fixed),
        // pinch flags, and DefaultClothPose (verified against vanilla BD_PelvisFrontArmor).
        uint freeColMask = collidables.Count > 0 ? ((1u << Math.Min(collidables.Count, 31)) - 1u) : 0u;
        var staticColMasks = new List<uint>(numParticles);
        var perParticlePinch = new List<bool>(numParticles);
        var defaultPosePos = new List<Vector4>(numParticles);
        for (int i = 0; i < numParticles; i++)
        {
            staticColMasks.Add(spec.FixedMask[i] ? 0u : freeColMask);
            perParticlePinch.Add(false);
            defaultPosePos.Add(new Vector4(spec.ParticlePositions[i], 1f));
        }
        var defaultClothPose = new hclSimClothPose
        {
            m_name = "DefaultClothPose",
            m_positions = defaultPosePos,
            m_propertyBag = new hkPropertyBag(),
        };

        var simCloth = new hclSimClothData
        {
            m_name = $"{spec.Name}_SimCloth",
            m_simulationInfo = new hclSimClothData.OverridableSimulationInfo
            {
                m_gravity = new Vector4(0f, spec.GravityY, 0f, 0f),
                m_globalDampingPerSecond = spec.Damping,
            },
            m_particleDatas = particleDatas,
            m_fixedParticles = fixedParticles,
            m_doNormals = true,
            m_simOpIds = [2],
            m_simClothPoses = [defaultClothPose],
            m_triangleIndices = triIndices,
            m_triangleFlips = new List<byte>(new byte[(numTris + 7) / 8]),
            m_totalMass = particleDatas.Sum(p => p.m_mass),
            m_collidableTransformMap = new hclSimClothData.CollidableTransformMap
            {
                m_transformSetIndex = 0,
                m_transformIndices = colXformIndices,
                m_offsets = colOffsets,
            },
            m_perInstanceCollidables = collidables,
            m_staticCollisionMasks = staticColMasks,
            m_staticConstraintSets = [stretchSet, stdSet, localSet, bendSet, transSet],
            m_antiPinchConstraintSets = [],
            m_maxParticleRadius = spec.ParticleRadius,
            m_perParticlePinchDetectionEnabledFlags = perParticlePinch,
            m_collidablePinchingDatas = colPinchDatas,
            m_propertyBag = new hkPropertyBag(),
        };

        // 4. Build `hclObjectSpaceSkinPNOperator` using 1-bone SIMD blocks (`m_oneBlendEntries`) anchored to `ParentBoneName`
        int parentSkelIdx = 0;
        for (int i = 0; i < skel.m_bones.Count; i++)
        {
            if (string.Equals(skel.m_bones[i].m_name, spec.ParentBoneName, StringComparison.OrdinalIgnoreCase))
            {
                parentSkelIdx = i;
                break;
            }
        }
        Matrix4x4.Invert(skelWorldMats[parentSkelIdx], out var invParentBind);

        int numBlocks = (numParticles + 15) / 16;
        var oneBlends = new List<hclObjectSpaceDeformer.OneBlendEntryBlock>(numBlocks);
        var ctrlBytes = new List<byte>(numBlocks);
        var localPNs = new List<hclObjectSpaceDeformer.LocalBlockPN>(numBlocks);
        for (int b = 0; b < numBlocks; b++)
        {
            var obe = new hclObjectSpaceDeformer.OneBlendEntryBlock();
            var lpn = new hclObjectSpaceDeformer.LocalBlockPN();
            int countInBlock = Math.Min(16, numParticles - b * 16);
            for (int lane = 0; lane < 16; lane++)
            {
                int vi = lane < countInBlock ? (b * 16 + lane) : (b * 16 + countInBlock - 1);
                obe.m_vertexIndices[lane] = (ushort)vi;
                obe.m_boneIndices[lane] = 0; // local subset index 0 -> parentSkelIdx
                lpn.m_localPosition[lane] = PackVector3(spec.ParticlePositions[vi]);
                lpn.m_localNormal[lane] = PackVector3(Vector3.Normalize(spec.ParticleNormals[vi]));
            }
            oneBlends.Add(obe);
            // Verified empirically across all vanilla ER _c.hkx deformers:
            // controlByte 0 = FourBlend, 1 = ThreeBlend, 2 = TwoBlend, 3 = OneBlend!
            ctrlBytes.Add(3);
            localPNs.Add(lpn);
        }

        // Clone the exact buffer definitions & 5 cloth states from the verified vanilla bone-deform template!
        var tmplBuf0 = (hclScratchBufferDefinition)templateBoneCloth.m_bufferDefinitions[0]!;
        var tmplBuf1 = templateBoneCloth.m_bufferDefinitions[1]!;
        var tmplBuf2 = templateBoneCloth.m_bufferDefinitions[2]!;
        var buf0 = new hclScratchBufferDefinition
        {
            m_name = $"{spec.Name}_sim",
            m_type = tmplBuf0.m_type,
            m_subType = tmplBuf0.m_subType,
            m_numVertices = (uint)numParticles,
            m_numTriangles = 0,
            m_storeNormals = true,
            m_storeTangentsAndBiTangents = false,
            m_triangleIndices = new List<ushort>(triIndices),
            m_bufferLayout = tmplBuf0.m_bufferLayout,
            m_propertyBag = new hkPropertyBag(),
        };
        var buf1 = new hclBufferDefinition
        {
            m_name = $"{spec.Name} SimBuffer",
            m_type = tmplBuf1.m_type,
            m_subType = tmplBuf1.m_subType,
            m_numVertices = (uint)numParticles,
            m_numTriangles = (uint)numTris,
            m_bufferLayout = tmplBuf1.m_bufferLayout,
            m_propertyBag = new hkPropertyBag(),
        };
        var buf2 = new hclBufferDefinition
        {
            m_name = $"Previous Positions {spec.Name}_sim",
            m_type = tmplBuf2.m_type,
            m_subType = tmplBuf2.m_subType,
            m_numVertices = (uint)numParticles,
            m_numTriangles = (uint)numTris,
            m_bufferLayout = tmplBuf2.m_bufferLayout,
            m_propertyBag = new hkPropertyBag(),
        };

        var tmplSkinOp = templateBoneCloth.m_operators[0]!;
        var tmplMoveOp = templateBoneCloth.m_operators[1]!;
        var tmplSimOp = (hclSimulateOperator)templateBoneCloth.m_operators[2]!;
        var tmplBoneOp = templateBoneCloth.m_operators[3]!;
        var tmplCopyPrevOp = templateBoneCloth.m_operators[4]!;
        var tmplCopySimOp = templateBoneCloth.m_operators[5]!;

        var skinOp = new hclObjectSpaceSkinPNOperator
        {
            m_name = "Skin Op",
            m_operatorID = 0,
            m_usedBuffers = tmplSkinOp.m_usedBuffers,
            m_usedTransformSets = tmplSkinOp.m_usedTransformSets,
            m_outputBufferIndex = 0,
            m_transformSetIndex = 0,
            m_transformSubset = [(ushort)parentSkelIdx],
            m_boneFromSkinMeshTransforms = [invParentBind],
            m_localPNs = localPNs,
            m_localUnpackedPNs = [],
            m_objectSpaceDeformer = new hclObjectSpaceDeformer
            {
                m_oneBlendEntries = oneBlends,
                m_twoBlendEntries = [],
                m_threeBlendEntries = [],
                m_fourBlendEntries = [],
                m_controlBytes = ctrlBytes,
                m_startVertexIndex = 0,
                m_endVertexIndex = (ushort)(numParticles - 1),
                m_partialWrite = false,
            },
            m_propertyBag = new hkPropertyBag(),
        };

        var moveOp = new hclMoveParticlesOperator
        {
            m_name = "MoveFixedParticles Op",
            m_operatorID = 1,
            m_usedBuffers = tmplMoveOp.m_usedBuffers,
            m_usedTransformSets = tmplMoveOp.m_usedTransformSets,
            m_simClothIndex = 0,
            m_refBufferIdx = 0,
            m_vertexParticlePairs = movePairs,
            m_propertyBag = new hkPropertyBag(),
        };

        var simOp = new hclSimulateOperator
        {
            m_name = "Simulate Op",
            m_operatorID = 2,
            m_usedBuffers = tmplSimOp.m_usedBuffers,
            m_usedTransformSets = collidables.Count > 0 ? tmplSkinOp.m_usedTransformSets : tmplSimOp.m_usedTransformSets,
            m_simClothIndex = 0,
            m_simulateOpConfigs =
            [
                new hclSimulateOperator.Config
                {
                    m_name = "Default Config",
                    // Exact vanilla execution order: LocalRange(2), Transition(4), Standard(1), Bend(3), Stretch(0), Collisions(-1)
                    m_constraintExecution = [2, 4, 1, 3, 0, -1],
                    m_instanceCollidablesUsed = [],
                    m_subSteps = 1,
                    m_numberOfSolveIterations = 2,
                    m_useAllInstanceCollidables = collidables.Count > 0,
                    m_adaptConstraintStiffness = true,
                }
            ],
            m_propertyBag = new hkPropertyBag(),
        };

        var boneDeformOp = new hclSimpleMeshBoneDeformOperator
        {
            m_name = "MeshBoneDeform Op",
            m_operatorID = 3,
            m_usedBuffers = tmplBoneOp.m_usedBuffers,
            m_usedTransformSets = tmplBoneOp.m_usedTransformSets,
            m_inputBufferIdx = 1,
            m_outputTransformSetIdx = 0,
            m_triangleBonePairs = bonePairs,
            m_localBoneTransforms = localBoneXforms,
            m_propertyBag = new hkPropertyBag(),
        };

        var copyPrevOp = new hclCopyVerticesOperator
        {
            m_name = $"Gather \"{spec.Name}_sim\" to \"Previous Positions {spec.Name}_sim\"",
            m_operatorID = 4,
            m_usedBuffers = tmplCopyPrevOp.m_usedBuffers,
            m_usedTransformSets = tmplCopyPrevOp.m_usedTransformSets,
            m_inputBufferIdx = 0,
            m_outputBufferIdx = 2,
            m_numberOfVertices = (uint)numParticles,
            m_startVertexIn = 0,
            m_startVertexOut = 0,
            m_copyNormals = false,
            m_propertyBag = new hkPropertyBag(),
        };

        var copySimOp = new hclCopyVerticesOperator
        {
            m_name = $"Gather \"{spec.Name}_sim\" to \"{spec.Name} SimBuffer\"",
            m_operatorID = 5,
            m_usedBuffers = tmplCopySimOp.m_usedBuffers,
            m_usedTransformSets = tmplCopySimOp.m_usedTransformSets,
            m_inputBufferIdx = 0,
            m_outputBufferIdx = 1,
            m_numberOfVertices = (uint)numParticles,
            m_startVertexIn = 0,
            m_startVertexOut = 0,
            m_copyNormals = false,
            m_propertyBag = new hkPropertyBag(),
        };

        var xformDef = new hclTransformSetDefinition
        {
            m_name = "Master",
            m_type = 1,
            m_numTransforms = (uint)skel.m_bones.Count,
            m_propertyBag = new hkPropertyBag(),
        };

        return new hclClothData
        {
            m_name = spec.Name,
            m_simClothDatas = [simCloth],
            m_bufferDefinitions = [buf0, buf1, buf2],
            m_transformSetDefinitions = [xformDef],
            m_operators = [skinOp, moveOp, simOp, boneDeformOp, copyPrevOp, copySimOp],
            m_clothStateDatas = templateBoneCloth.m_clothStateDatas,
            m_actions = [],
            m_targetPlatform = templateBoneCloth.m_targetPlatform,
            m_propertyBag = new hkPropertyBag(),
        };
    }

    private static ClothSheetSpec CreateSleeveSheetSpec(bool isLeft, bool isFemale)
    {
        float sx = isLeft ? 1f : -1f;
        float yShift = isFemale ? -0.04f : 0f;
        const int cols = 4; // along arm from elbow toward wrist
        const int rows = 4; // top anchored to arm -> hanging bottom edge of wide kimono sleeve
        var pos = new Vector3[cols * rows];
        var nrm = new Vector3[cols * rows];
        var fixedMask = new bool[cols * rows];
        var maxRange = new float[cols * rows];

        for (int r = 0; r < rows; r++)
        {
            float rv = r / (float)(rows - 1); // 0 = arm seam, 1 = hanging bottom hem
            for (int c = 0; c < cols; c++)
            {
                float cv = c / (float)(cols - 1); // 0 = inner elbow, 1 = outer wrist
                float x = sx * (0.26f + 0.24f * cv - 0.03f * rv);
                float y = (1.28f - 0.10f * cv - 0.24f * rv) + yShift;
                float z = 0.03f + 0.14f * rv + 0.02f * cv; // ER +Z = behind arm (hanging flap)
                int i = r * cols + c;
                pos[i] = new Vector3(x, y, z);
                nrm[i] = Vector3.Normalize(new Vector3(sx * 0.25f, -0.25f, 0.93f));
                fixedMask[i] = r == 0;
                maxRange[i] = 0.03f + 0.11f * rv; // tight near seam, up to 14cm natural swing at bottom hem without triangle inversion
            }
        }

        string side = isLeft ? "L" : "R";
        var driven = new List<(int Col, int Row, string BoneName)>();
        int bi = 0;
        for (int r = 1; r < rows - 1; r++)
        {
            for (int c = 0; c < cols - 1; c++)
                driven.Add((c, r, $"[cloth]SAM_{side}Sleeve_{bi++:D2}"));
        }
        return new ClothSheetSpec(
            Name: $"SAM_{side}Sleeve",
            BonePrefix: $"[cloth]SAM_{side}Sleeve_",
            ParentBoneName: isLeft ? "L_Forearm" : "R_Forearm",
            Cols: cols,
            Rows: rows,
            WrapAroundU: false,
            ParticlePositions: pos,
            ParticleNormals: nrm,
            FixedMask: fixedMask,
            LocalRangeMaxDist: maxRange,
            GravityY: -10.5f,
            Damping: 0.94f,
            StretchStiffness: 0.95f,
            StandardStiffness: 0.78f,
            BendStiffness: 0.18f,
            ParticleRadius: 0.015f,
            ColliderBones: isLeft ? ["L_Forearm", "L_UpperArm", "Spine2"] : ["R_Forearm", "R_UpperArm", "Spine2"],
            DrivenBones: driven.ToArray());
    }

    private static ClothSheetSpec CreateSkirtSheetSpec(string name, string bonePrefix, float topY, float botY, float topR, float botR, bool openFront, bool isFemale)
    {
        float yShift = isFemale ? -0.03f : 0f;
        const int cols = 8;
        const int rows = 4;
        var pos = new Vector3[cols * rows];
        var nrm = new Vector3[cols * rows];
        var fixedMask = new bool[cols * rows];
        var maxRange = new float[cols * rows];

        // Open-front haori coat wraps from front-left (+32°) around back (+180°) to front-right (+328°).
        // Closed hakama skirt wraps full 360° around the waist/thighs.
        float startDeg = openFront ? 32f : 0f;
        float spanDeg = openFront ? 296f : 360f;
        for (int r = 0; r < rows; r++)
        {
            float rv = r / (float)(rows - 1);
            float y = (topY + (botY - topY) * rv) + yShift;
            float radX = topR + (botR - topR) * rv;
            float radZ = (topR * 0.90f) + (botR * 1.05f - topR * 0.90f) * rv;
            for (int c = 0; c < cols; c++)
            {
                float u = openFront ? (c / (float)(cols - 1)) : (c / (float)cols);
                float ang = (startDeg + spanDeg * u) * (MathF.PI / 180f);
                // ER coords: -Z = front, +Z = back, +X = left, -X = right
                float x = MathF.Sin(ang) * radX;
                float z = -MathF.Cos(ang) * radZ;
                int i = r * cols + c;
                pos[i] = new Vector3(x, y, z);
                nrm[i] = Vector3.Normalize(new Vector3(MathF.Sin(ang), -0.1f, -MathF.Cos(ang)));
                fixedMask[i] = r == 0;
                maxRange[i] = 0.04f + 0.14f * rv; // up to 18cm fluid coat-tail flare, never folds/explodes!
            }
        }

        int quadCols = openFront ? cols - 1 : cols;
        var driven = new List<(int Col, int Row, string BoneName)>();
        int bi = 0;
        for (int r = 1; r < rows - 1; r++)
        {
            for (int c = 0; c < quadCols; c++)
                driven.Add((c, r, $"{bonePrefix}{bi++:D2}"));
        }
        return new ClothSheetSpec(
            Name: name,
            BonePrefix: bonePrefix,
            ParentBoneName: "Pelvis",
            Cols: cols,
            Rows: rows,
            WrapAroundU: !openFront,
            ParticlePositions: pos,
            ParticleNormals: nrm,
            FixedMask: fixedMask,
            LocalRangeMaxDist: maxRange,
            GravityY: -11.5f,
            Damping: 0.95f,
            StretchStiffness: 0.96f,
            StandardStiffness: 0.72f,
            BendStiffness: 0.14f,
            ParticleRadius: 0.020f,
            ColliderBones: ["Pelvis", "L_Thigh", "R_Thigh", "L_Calf", "R_Calf"],
            DrivenBones: driven.ToArray());
    }

    /// Blend smooth soft-cloth bone weights onto garment vertices in `flv.Meshes[0]` (strictly preserving
    /// `<= 4` weights, normalized sum == `1.0`, and never touching skin submeshes or torso/shoulder pins!).
    private static void BlendSoftClothWeightsOntoGarment(
        FLVER2 flv,
        ArmorSlot slot,
        IReadOnlyList<(int FlvNodeIdx, Vector3 WorldPos, float MaxBlend, float InfluenceRadius, bool IsSleeve)> clothBones)
    {
        if (clothBones.Count == 0 || flv.Meshes.Count == 0) return;
        // Apply only to primary garment mesh (index 0: Haori on Body, Hakama on Legs; never skin submeshes or geta shoes)
        var mesh = flv.Meshes[0];
        for (int vi = 0; vi < mesh.Vertices.Count; vi++)
        {
            var v = mesh.Vertices[vi];
            float clothStrength = 0f;
            bool isSleeveRegion = false;

            if (slot == ArmorSlot.Body)
            {
                // 1. Hanging wide kimono sleeves (`|x| > 0.23, z_er > 0.03, y in [0.85..1.34]`)
                float absX = MathF.Abs(v.Position.X);
                if (absX > 0.23f && v.Position.Z > 0.03f && v.Position.Y > 0.85f && v.Position.Y < 1.34f)
                {
                    float tx = Math.Clamp((absX - 0.23f) / 0.16f, 0f, 1f);
                    float tz = Math.Clamp((v.Position.Z - 0.03f) / 0.15f, 0f, 1f);
                    float ty = Math.Clamp((1.34f - v.Position.Y) / 0.16f, 0f, 1f);
                    clothStrength = 0.65f * (tx * tx * (3f - 2f * tx)) * (tz * tz * (3f - 2f * tz)) * ty;
                    isSleeveRegion = true;
                }
                // 2. Haori lower coat-tails below obi waist (`y < 0.90` down to hem `y ~ 0.12`)
                else if (v.Position.Y < 0.90f)
                {
                    float ty = Math.Clamp((0.90f - v.Position.Y) / 0.42f, 0f, 1f);
                    clothStrength = 0.72f * (ty * ty * (3f - 2f * ty));
                }
            }
            else if (slot == ArmorSlot.Legs)
            {
                // Pleated hakama skirt flare (`y in [0.28..0.88]` — keeps waist & ankles tightly anchored!)
                if (v.Position.Y > 0.28f && v.Position.Y < 0.88f)
                {
                    float topFade = Math.Clamp((0.88f - v.Position.Y) / 0.20f, 0f, 1f);
                    float botFade = Math.Clamp((v.Position.Y - 0.28f) / 0.14f, 0f, 1f);
                    clothStrength = 0.42f * topFade * botFade;
                }
            }

            if (clothStrength < 0.03f) continue;

            // Find top 2 closest matching cloth bones for smooth 2-bone cloth interpolation
            int bestA = -1, bestB = -1;
            float dSqA = float.MaxValue, dSqB = float.MaxValue;
            foreach (var cb in clothBones)
            {
                if (cb.IsSleeve != isSleeveRegion) continue;
                if (isSleeveRegion && MathF.Sign(cb.WorldPos.X) != MathF.Sign(v.Position.X)) continue;
                float dSq = Vector3.DistanceSquared(v.Position, cb.WorldPos);
                if (dSq > cb.InfluenceRadius * cb.InfluenceRadius) continue;
                if (dSq < dSqA)
                {
                    dSqB = dSqA; bestB = bestA;
                    dSqA = dSq; bestA = cb.FlvNodeIdx;
                }
                else if (dSq < dSqB)
                {
                    dSqB = dSq; bestB = cb.FlvNodeIdx;
                }
            }
            if (bestA < 0) continue;

            // Merge existing top skeletal weights with soft-cloth bone weights and re-quantize to exact UByte4Norm
            var accum = new Dictionary<int, float>(6);
            float keepScale = 1f - clothStrength;
            for (int k = 0; k < 4; k++)
            {
                float w = v.BoneWeights[k] * keepScale;
                if (w > 1e-5f) accum[v.BoneIndices[k]] = accum.GetValueOrDefault(v.BoneIndices[k]) + w;
            }
            if (bestB >= 0)
            {
                float invA = 1f / (MathF.Sqrt(dSqA) + 0.02f);
                float invB = 1f / (MathF.Sqrt(dSqB) + 0.02f);
                float tot = invA + invB;
                accum[bestA] = accum.GetValueOrDefault(bestA) + clothStrength * (invA / tot);
                accum[bestB] = accum.GetValueOrDefault(bestB) + clothStrength * (invB / tot);
            }
            else
            {
                accum[bestA] = accum.GetValueOrDefault(bestA) + clothStrength;
            }

            var top4 = accum.OrderByDescending(kv => kv.Value).Take(4).ToArray();
            float sum = top4.Sum(kv => kv.Value);
            Span<int> idx4 = [0, 0, 0, 0];
            Span<int> q4 = [0, 0, 0, 0];
            int qSum = 0;
            for (int i = 0; i < top4.Length; i++)
            {
                idx4[i] = top4[i].Key;
                int q = Math.Clamp((int)MathF.Round((top4[i].Value / sum) * 255f), 0, 255);
                q4[i] = q;
                qSum += q;
            }
            q4[0] = Math.Clamp(q4[0] + (255 - qSum), 1, 255);
            for (int i = 0; i < 4; i++)
            {
                if (q4[i] == 0) idx4[i] = 0;
                v.BoneIndices[i] = idx4[i];
                v.BoneWeights[i] = q4[i] / 255f;
            }
            mesh.Vertices[vi] = v;
        }
    }

    /// Main Gate b hook: injects custom Havok 2018 soft particle-mesh cloth (`hclClothContainer` +
    /// `hclSimClothData` + body capsule colliders + `[cloth]SAM_*` bones + 1:1 `CLM2`) into `bnd` & `flv`.
    public static void InjectCustomHavokCloth(
        BND4 bnd,
        FLVER2 flv,
        ArmorSlot slot,
        bool isFemale,
        BinderInput vanillaTemplatePartsBndPath)
    {
        if (slot != ArmorSlot.Body && slot != ArmorSlot.Legs)
            return;

        var hkxEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase));
        var clmEntry = bnd.Files.FirstOrDefault(f => f.Name.EndsWith(".clm2", StringComparison.OrdinalIgnoreCase));
        if (hkxEntry == null || clmEntry == null)
            return;

        var ser = new HavokBinarySerializer();
        // Load verified collidable-enabled bone-deform operator template (`BD_PelvisFrontArmor` from vanilla `bd_m_1361_c.hkx`)
        var tmplBnd = vanillaTemplatePartsBndPath.Read();
        using var tmplMs = new MemoryStream(tmplBnd.Files.First(f => f.Name.EndsWith("_c.hkx", StringComparison.OrdinalIgnoreCase)).Bytes.ToArray());
        var tmplRoot = (hkRootLevelContainer)ser.Read(tmplMs);
        var tmplCc = tmplRoot.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();
        var templateBoneCloth = tmplCc.m_clothDatas.First(c => c?.m_name == "BD_PelvisFrontArmor")!;

        // Read target parts' existing `_c.hkx` to preserve its exact base `hkaSkeleton`
        using var curMs = new MemoryStream(hkxEntry.Bytes.ToArray());
        var root = (hkRootLevelContainer)ser.Read(curMs);
        var animCont = root.m_namedVariants.Select(v => v.m_variant).OfType<hkaAnimationContainer>().First();
        var skel = animCont.m_skeletons[0]!;
        var cc = root.m_namedVariants.Select(v => v.m_variant).OfType<hclClothContainer>().First();

        var skelWorldMats = ComputeSkeletonBindWorldMatrices(skel).ToList();
        var newClothDatas = new List<hclClothData?>();
        var clothBonesForSkinning = new List<(int FlvNodeIdx, Vector3 WorldPos, float MaxBlend, float InfluenceRadius, bool IsSleeve)>();

        ClothSheetSpec[] specs = slot == ArmorSlot.Body
            ? [
                CreateSleeveSheetSpec(isLeft: true, isFemale),
                CreateSleeveSheetSpec(isLeft: false, isFemale),
                CreateSkirtSheetSpec("SAM_HaoriHem", "[cloth]SAM_Hem_", topY: 0.94f, botY: 0.24f, topR: 0.17f, botR: 0.30f, openFront: true, isFemale),
            ]
            : [
                CreateSkirtSheetSpec("SAM_HakamaSkirt", "[cloth]SAM_Hakama_", topY: 0.96f, botY: 0.32f, topR: 0.16f, botR: 0.26f, openFront: false, isFemale),
            ];

        foreach (var spec in specs)
        {
            var cd = BuildClothDataFromTemplate(templateBoneCloth, skel, skelWorldMats, flv, spec);
            newClothDatas.Add(cd);
            bool isSleeve = spec.Name.Contains("Sleeve", StringComparison.OrdinalIgnoreCase);
            foreach (var (_, _, bName) in spec.DrivenBones)
            {
                int flvNodeIdx = flv.Nodes.FindIndex(n => n.Name.Equals(bName, StringComparison.OrdinalIgnoreCase));
                int skIdx = skel.m_bones.FindIndex(b => string.Equals(b.m_name, bName, StringComparison.OrdinalIgnoreCase));
                if (flvNodeIdx >= 0 && skIdx >= 0)
                {
                    var wp = skelWorldMats[skIdx].Translation;
                    clothBonesForSkinning.Add((flvNodeIdx, wp, isSleeve ? 0.65f : 0.72f, isSleeve ? 0.26f : 0.34f, isSleeve));
                }
            }
        }

        // Update all TransformSetDefinition counts to final skeleton bone count
        foreach (var cd in newClothDatas)
        {
            if (cd == null) continue;
            foreach (var ts in cd.m_transformSetDefinitions)
                if (ts != null) ts.m_numTransforms = (uint)skel.m_bones.Count;
        }
        cc.m_clothDatas = newClothDatas;

        // Blend soft-cloth bone weights onto garment sleeves & lower hem/hakama
        BlendSoftClothWeightsOntoGarment(flv, slot, clothBonesForSkinning);

        // Serialize updated Havok 2018 `_c.hkx`
        using var outMs = new MemoryStream();
        ser.Write(root, outMs);
        hkxEntry.Bytes = outMs.ToArray();

        // Keep 1:1 empty CLM2 matching final FLVER2.Meshes.Count
        var clm = new CLM2();
        for (int m = 0; m < flv.Meshes.Count; m++)
            clm.Meshes.Add(new CLM2.Mesh());
        clmEntry.Bytes = clm.Write();
    }
}
