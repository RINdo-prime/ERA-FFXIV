using System.Numerics;
using SoulsFormats;

namespace PartsConverter;

public enum ArmorSlot
{
    Body,
    Legs,
    Arms,
    Head,
}

public readonly record struct QuantizedBoneWeight(
    int Index0, int Index1, int Index2, int Index3,
    byte Weight0, byte Weight1, byte Weight2, byte Weight3)
{
    public int WeightSum => Weight0 + Weight1 + Weight2 + Weight3;
}

public static class BoneMapper
{
    /// Direct 1-to-1 FFXIV `c0101`/`c0201` -> Elden Ring `c0000` primary + fallback bone names.
    /// Verified empirically against CN 7.x `e0377_{top,glv,dwn,sho}.mdl` & `e0785_{top,glv,dwn,sho}.mdl`
    /// and vanilla Elden Ring `BD_M_1361`, `AM_M_1360`, `LG_M_1360` skeletons.
    private static readonly Dictionary<string, string[]> DirectBoneCandidates = new(StringComparer.OrdinalIgnoreCase)
    {
        ["j_kosi"] = ["Pelvis", "Spine"],
        ["n_hara"] = ["Pelvis", "Spine"],
        ["j_sebo_a"] = ["Spine", "Pelvis"],
        ["j_sebo_b"] = ["Spine1", "Spine"],
        ["j_sebo_c"] = ["Spine2", "Spine1"],
        ["j_kubi"] = ["Neck", "Spine2"],
        ["j_kao"] = ["Head", "Neck"],
        ["j_ago"] = ["Head", "Neck"],
        ["j_ex_met_a"] = ["Head", "Neck"],
        ["j_ex_met_b"] = ["Head", "Neck"],
        ["j_ex_met_c"] = ["Head", "Neck"],
        ["j_mune_l"] = ["L_Pectoral", "Spine2"],
        ["j_mune_r"] = ["R_Pectoral", "Spine2"],
        ["j_ex_top_mogol_a_l"] = ["L_Pectoral", "L_Clavicle", "Spine2"],
        ["j_ex_top_mogol_b_l"] = ["L_Clavicle", "L_Shoulder", "Spine2"],
        ["j_ex_top_mogol_a_r"] = ["R_Pectoral", "R_Clavicle", "Spine2"],
        ["j_ex_top_mogol_b_r"] = ["R_Clavicle", "R_Shoulder", "Spine2"],
        ["j_ex_h0150_ke_f"] = ["Head"],
        ["j_ex_h0150_ke_u"] = ["Head"],
        ["j_ex_h0150_ke_l"] = ["Head"],
        ["j_ex_h0150_ke_b"] = ["Head"],
        // Left arm + all 5 fingers
        ["j_sako_l"] = ["L_Clavicle", "Spine2"],
        ["j_ude_a_l"] = ["L_UpperArm", "L_Clavicle"],
        ["n_hkata_l"] = ["L_UpArmTwist", "L_Shoulder", "L_UpperArm"],
        ["n_kataarmor_l"] = ["L_Shoulder", "L_UpArmTwist", "L_UpperArm", "L_Clavicle"],
        ["j_hiji_l"] = ["L_Elbow", "L_Forearm"],
        ["n_hhiji_l"] = ["L_Elbow", "L_Forearm"],
        ["n_hijisoubi_l"] = ["L_Elbow", "L_Forearm"],
        ["j_ude_b_l"] = ["L_Forearm", "L_UpperArm"],
        ["n_hte_l"] = ["L_ForeArmTwist1", "L_ForeArmTwist", "L_Forearm"],
        ["j_te_l"] = ["L_Hand", "L_Forearm"],
        ["j_oya_a_l"] = ["L_Finger0", "L_Hand"],
        ["j_oya_b_l"] = ["L_Finger01", "L_Finger0", "L_Hand"],
        ["j_hito_a_l"] = ["L_Finger1", "L_Hand"],
        ["j_hito_b_l"] = ["L_Finger11", "L_Finger1", "L_Hand"],
        ["j_naka_a_l"] = ["L_Finger2", "L_Hand"],
        ["j_naka_b_l"] = ["L_Finger21", "L_Finger2", "L_Hand"],
        ["j_kusu_a_l"] = ["L_Finger3", "L_Hand"],
        ["j_kusu_b_l"] = ["L_Finger31", "L_Finger3", "L_Hand"],
        ["j_ko_a_l"] = ["L_Finger4", "L_Hand"],
        ["j_ko_b_l"] = ["L_Finger41", "L_Finger4", "L_Hand"],
        // Right arm + all 5 fingers
        ["j_sako_r"] = ["R_Clavicle", "Spine2"],
        ["j_ude_a_r"] = ["R_UpperArm", "R_Clavicle"],
        ["n_hkata_r"] = ["R_UpArmTwist", "R_Shoulder", "R_UpperArm"],
        ["n_kataarmor_r"] = ["R_Shoulder", "R_UpArmTwist", "R_UpperArm", "R_Clavicle"],
        ["j_hiji_r"] = ["R_Elbow", "R_Forearm"],
        ["n_hhiji_r"] = ["R_Elbow", "R_Forearm"],
        ["n_hijisoubi_r"] = ["R_Elbow", "R_Forearm"],
        ["j_ude_b_r"] = ["R_Forearm", "R_UpperArm"],
        ["n_hte_r"] = ["R_ForeArmTwist1", "R_ForeArmTwist", "R_Forearm"],
        ["j_te_r"] = ["R_Hand", "R_Forearm"],
        ["j_oya_a_r"] = ["R_Finger0", "R_Hand"],
        ["j_oya_b_r"] = ["R_Finger01", "R_Finger0", "R_Hand"],
        ["j_hito_a_r"] = ["R_Finger1", "R_Hand"],
        ["j_hito_b_r"] = ["R_Finger11", "R_Finger1", "R_Hand"],
        ["j_naka_a_r"] = ["R_Finger2", "R_Hand"],
        ["j_naka_b_r"] = ["R_Finger21", "R_Finger2", "R_Hand"],
        ["j_kusu_a_r"] = ["R_Finger3", "R_Hand"],
        ["j_kusu_b_r"] = ["R_Finger31", "R_Finger3", "R_Hand"],
        ["j_ko_a_r"] = ["R_Finger4", "R_Hand"],
        ["j_ko_b_r"] = ["R_Finger41", "R_Finger4", "R_Hand"],
        // Legs & Feet (FFXIV 5-bone chain verified by Y-range on e0377_dwn + e0377_sho:
        // a=Thigh [0.59..0.94m], b=Knee [0.53..0.57m], c=Calf/Shin [0.12..0.52m], d=Foot/Ankle [0.00..0.10m], e=Toe!)
        ["j_asi_a_l"] = ["L_Thigh", "Pelvis"],
        ["j_asi_b_l"] = ["L_Knee", "L_Calf", "L_Thigh"],
        ["j_asi_c_l"] = ["L_Calf", "L_Thigh"],
        ["j_asi_d_l"] = ["L_Foot", "L_Calf"],
        ["j_asi_e_l"] = ["L_Toe0", "L_Foot"],
        ["j_asi_a_r"] = ["R_Thigh", "Pelvis"],
        ["j_asi_b_r"] = ["R_Knee", "R_Calf", "R_Thigh"],
        ["j_asi_c_r"] = ["R_Calf", "R_Thigh"],
        ["j_asi_d_r"] = ["R_Foot", "R_Calf"],
        ["j_asi_e_r"] = ["R_Toe0", "R_Foot"],
    };

    /// Semi-rigid Pelvis + L/R_Thigh + optional vanilla Havok [cloth] Tasset split for FFXIV 18-bone skirt/coat-tail rig.
    private static bool TryGetSkirtSplit(
        string ffxivBone,
        out string thighBone,
        out string clothBone,
        out float pelvisShare,
        out float thighShare,
        out float clothShare)
    {
        thighBone = "";
        clothBone = "";
        pelvisShare = 1f;
        thighShare = 0f;
        clothShare = 0f;
        if (!ffxivBone.StartsWith("j_sk_", StringComparison.OrdinalIgnoreCase) || ffxivBone.Length < 10)
            return false;

        bool isLeft = ffxivBone.EndsWith("_l", StringComparison.OrdinalIgnoreCase);
        bool isRight = ffxivBone.EndsWith("_r", StringComparison.OrdinalIgnoreCase);
        if (!isLeft && !isRight) return false;

        thighBone = isLeft ? "L_Thigh" : "R_Thigh";
        bool isFront = ffxivBone.StartsWith("j_sk_f_", StringComparison.OrdinalIgnoreCase);
        bool isBack = ffxivBone.StartsWith("j_sk_b_", StringComparison.OrdinalIgnoreCase);
        clothBone = (isLeft, isFront) switch
        {
            (true, true) => "[cloth]BD_M_1360_BD_Tasset002",
            (false, true) => "[cloth]BD_M_1360_BD_Tasset001",
            (true, false) => "[cloth]BD_M_1360_BD_Tasset004",
            (false, false) => "[cloth]BD_M_1360_BD_Tasset003",
        };

        if (ffxivBone.Contains("_a_", StringComparison.OrdinalIgnoreCase))
        {
            pelvisShare = isBack ? 0.75f : 0.65f;
            thighShare = 1f - pelvisShare;
            clothShare = 0f;
        }
        else if (ffxivBone.Contains("_b_", StringComparison.OrdinalIgnoreCase))
        {
            clothShare = 0.20f;
            float rem = 1f - clothShare;
            pelvisShare = (isBack ? 0.55f : 0.35f) * rem;
            thighShare = rem - pelvisShare;
        }
        else
        {
            clothShare = 0.32f;
            float rem = 1f - clothShare;
            pelvisShare = (isBack ? 0.45f : 0.22f) * rem;
            thighShare = rem - pelvisShare;
        }
        return true;
    }

    /// Map FFXIV Myochin Haori hanging kimono sleeve bones (`j_ex_top_a/b_l/r`) onto the arm + vanilla Havok sleeve cloth bones.
    private static bool TryGetHangingSleeveSplit(
        string ffxivBone,
        out string forearmBone,
        out string upperArmBone,
        out string clothBone,
        out float forearmShare,
        out float upperArmShare,
        out float clothShare)
    {
        forearmBone = "";
        upperArmBone = "";
        clothBone = "";
        forearmShare = 0f;
        upperArmShare = 0f;
        clothShare = 0f;

        bool isA = ffxivBone.StartsWith("j_ex_top_a_", StringComparison.OrdinalIgnoreCase);
        bool isB = ffxivBone.StartsWith("j_ex_top_b_", StringComparison.OrdinalIgnoreCase);
        if (!isA && !isB) return false;

        bool isLeft = ffxivBone.EndsWith("_l", StringComparison.OrdinalIgnoreCase);
        bool isRight = ffxivBone.EndsWith("_r", StringComparison.OrdinalIgnoreCase);
        if (!isLeft && !isRight) return false;

        forearmBone = isLeft ? "L_Forearm" : "R_Forearm";
        upperArmBone = isLeft ? "L_UpperArm" : "R_UpperArm";
        // Verified world pos of [cloth]BD_M_1360_BD_ShoulderArmorRope_004/_002: (±0.467, 1.194, +0.104), parent=L/R_UpArmTwist
        clothBone = isLeft ? "[cloth]BD_M_1360_BD_ShoulderArmorRope_004" : "[cloth]BD_M_1360_BD_ShoulderArmorRope_002";

        if (isA)
        {
            forearmShare = 0.55f;
            upperArmShare = 0.20f;
            clothShare = 0.25f;
        }
        else
        {
            forearmShare = 0.35f;
            upperArmShare = 0.20f;
            clothShare = 0.45f;
        }
        return true;
    }

    public static int FindErClothNodeIndex(IReadOnlyList<FLVER.Node> erNodes, params string[] candidates)
    {
        foreach (string cand in candidates)
        {
            for (int i = 0; i < erNodes.Count; i++)
            {
                var n = erNodes[i];
                if (n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled) ||
                    n.Flags.HasFlag(FLVER.Node.NodeFlags.DummyOwner))
                    continue;
                if (n.Name.Equals(cand, StringComparison.OrdinalIgnoreCase))
                    return i;
            }
        }
        return -1;
    }

    /// Compute smooth `[0..1]` hanging sleeve-flap drape factor in ER space (`erZ = -ffxivPos.Z`).
    /// Strictly zero on upper arm, shoulder, torso, and front wrist cuff (`erZ <= 0.05` or `|erX| <= 0.24`).
    public static float ComputeSleeveFlapFactor(Vector3 ffxivPos)
    {
        float absX = MathF.Abs(ffxivPos.X);
        float erY = ffxivPos.Y;
        float erZ = -ffxivPos.Z;
        if (absX <= 0.24f || erY <= 0.88f || erY >= 1.38f || erZ <= 0.05f)
            return 0f;
        float tx = Math.Clamp((absX - 0.24f) / 0.18f, 0f, 1f);
        float tz = Math.Clamp((erZ - 0.05f) / 0.22f, 0f, 1f);
        float ty = Math.Clamp((1.38f - erY) / 0.18f, 0f, 1f);
        // Smoothstep for C1-continuous cloth transition
        tx = tx * tx * (3f - 2f * tx);
        tz = tz * tz * (3f - 2f * tz);
        return tx * tz * ty;
    }

    public static int FindActiveErNodeIndex(IReadOnlyList<FLVER.Node> erNodes, params string[] candidates)
        => FindActiveErNodeIndex(erNodes, allowMeshNodes: false, candidates);

    private static int FindActiveErNodeIndex(IReadOnlyList<FLVER.Node> erNodes, bool allowMeshNodes, string[] candidates)
    {
        // The accepted SAM/RDM torsos used the donor's active mesh nodes during weight mapping.
        foreach (string cand in candidates)
        {
            for (int i = 0; i < erNodes.Count; i++)
            {
                var n = erNodes[i];
                if (n.Flags.HasFlag(FLVER.Node.NodeFlags.Disabled)
                    || (allowMeshNodes
                        ? n.Flags.HasFlag(FLVER.Node.NodeFlags.DummyOwner) || n.Name.StartsWith("[cloth]", StringComparison.OrdinalIgnoreCase)
                        : !n.Flags.HasFlag(FLVER.Node.NodeFlags.Bone)))
                    continue;
                if (n.Name.Equals(cand, StringComparison.OrdinalIgnoreCase))
                    return i;
            }
        }
        return 0; // Node[0] == "Spine" in ER BD FLVERs
    }

    public static QuantizedBoneWeight MapAndQuantizeVertexWeights(
        IReadOnlyList<string> ffxivBoneNames,
        ReadOnlySpan<ushort> rawIndices,
        ReadOnlySpan<float> rawWeights,
        IReadOnlyList<FLVER.Node> erNodes,
        Vector3? ffxivPos = null,
        bool enableHavokCloth = true,
        ArmorSlot slot = ArmorSlot.Body,
        bool applyHangingSleeveFlap = true,
        bool applyHangingSleeveBoneSplit = true,
        bool allowDonorMeshNodes = false)
    {
        int Find(params string[] candidates) => FindActiveErNodeIndex(erNodes, allowDonorMeshNodes, candidates);
        int pelvisIdx = Find("Pelvis", "Spine");
        int defaultFallbackIdx = slot switch
        {
            ArmorSlot.Head => Find("Head", "Neck", "Spine2"),
            ArmorSlot.Legs => pelvisIdx,
            ArmorSlot.Arms => Find("L_Forearm", "R_Forearm", "Spine2", "Spine"),
            _ => Find("Spine2", "Spine1", "Spine"),
        };

        var accum = new Dictionary<int, float>(8);
        void AddWeight(int erIdx, float w)
        {
            if (w <= 1e-6f) return;
            accum[erIdx] = accum.GetValueOrDefault(erIdx) + w;
        }

        int count = Math.Min(rawIndices.Length, rawWeights.Length);
        for (int k = 0; k < count; k++)
        {
            float w = rawWeights[k];
            if (w <= 1e-6f) continue;

            int ffIdx = rawIndices[k];
            string ffName = (ffIdx >= 0 && ffIdx < ffxivBoneNames.Count) ? ffxivBoneNames[ffIdx] : "";

            if (slot == ArmorSlot.Body && applyHangingSleeveBoneSplit &&
                TryGetHangingSleeveSplit(ffName, out string faName, out string uaName, out string slCloth,
                    out float faS, out float uaS, out float slC))
            {
                int faIdx = Find(faName, "Spine2");
                int uaIdx = Find(uaName, "Spine2");
                int clothIdx = enableHavokCloth ? FindErClothNodeIndex(erNodes, slCloth) : -1;
                if (clothIdx >= 0)
                {
                    AddWeight(faIdx, w * faS);
                    AddWeight(uaIdx, w * uaS);
                    AddWeight(clothIdx, w * slC);
                }
                else
                {
                    float tot = faS + uaS;
                    AddWeight(faIdx, w * (faS / tot));
                    AddWeight(uaIdx, w * (uaS / tot));
                }
            }
            else if (TryGetSkirtSplit(ffName, out string thighName, out string skCloth,
                out float pShare, out float tShare, out float cShare))
            {
                int thighIdx = Find(thighName, "Pelvis");
                int clothIdx = (enableHavokCloth && slot == ArmorSlot.Body && cShare > 0f)
                    ? FindErClothNodeIndex(erNodes, skCloth)
                    : -1;
                if (clothIdx >= 0)
                {
                    AddWeight(pelvisIdx, w * pShare);
                    AddWeight(thighIdx, w * tShare);
                    AddWeight(clothIdx, w * cShare);
                }
                else
                {
                    float tot = pShare + tShare;
                    AddWeight(pelvisIdx, w * (pShare / tot));
                    AddWeight(thighIdx, w * (tShare / tot));
                }
            }
            else if (DirectBoneCandidates.TryGetValue(ffName, out var cands))
            {
                AddWeight(Find(cands), w);
            }
            else
            {
                AddWeight(defaultFallbackIdx, w);
            }
        }

        // Smoothly propagate Havok cloth sway across the entire hanging sleeve flap (Body slot only)
        if (slot == ArmorSlot.Body && enableHavokCloth && applyHangingSleeveFlap && ffxivPos.HasValue)
        {
            float flap = ComputeSleeveFlapFactor(ffxivPos.Value);
            if (flap > 0.02f)
            {
                string slCloth = ffxivPos.Value.X >= 0f
                    ? "[cloth]BD_M_1360_BD_ShoulderArmorRope_004"
                    : "[cloth]BD_M_1360_BD_ShoulderArmorRope_002";
                int clothIdx = FindErClothNodeIndex(erNodes, slCloth);
                if (clothIdx >= 0)
                {
                    float curSum = accum.Values.Sum();
                    float curCloth = accum.GetValueOrDefault(clothIdx) / MathF.Max(curSum, 1e-6f);
                    float targetCloth = MathF.Max(curCloth, 0.35f * flap);
                    if (targetCloth > curCloth + 0.01f && curSum > 1e-6f)
                    {
                        float keepScale = (1f - targetCloth) / MathF.Max(1f - curCloth, 1e-4f);
                        var keys = accum.Keys.ToList();
                        foreach (int key in keys)
                        {
                            if (key != clothIdx) accum[key] *= keepScale;
                        }
                        accum[clothIdx] = targetCloth * curSum;
                    }
                }
            }
        }

        if (accum.Count == 0)
            return new QuantizedBoneWeight(defaultFallbackIdx, 0, 0, 0, 255, 0, 0, 0);

        var top4 = accum
            .OrderByDescending(kv => kv.Value)
            .ThenBy(kv => kv.Key)
            .Take(4)
            .ToArray();

        float sum = top4.Sum(kv => kv.Value);
        if (sum <= 1e-6f)
            return new QuantizedBoneWeight(defaultFallbackIdx, 0, 0, 0, 255, 0, 0, 0);

        Span<int> idx4 = [0, 0, 0, 0];
        Span<int> q4 = [0, 0, 0, 0];
        int qSum = 0;
        for (int i = 0; i < top4.Length; i++)
        {
            idx4[i] = top4[i].Key;
            int q = (int)MathF.Round((top4[i].Value / sum) * 255f);
            q = Math.Clamp(q, 0, 255);
            q4[i] = q;
            qSum += q;
        }

        // Adjust largest slot so exact integer sum == 255, and zero-out unused bone indices
        q4[0] = Math.Clamp(q4[0] + (255 - qSum), 1, 255);
        int finalSum = q4[0] + q4[1] + q4[2] + q4[3];
        if (finalSum != 255)
            q4[0] += 255 - finalSum;

        for (int i = 0; i < 4; i++)
        {
            if (q4[i] == 0) idx4[i] = 0;
        }

        return new QuantizedBoneWeight(
            idx4[0], idx4[1], idx4[2], idx4[3],
            (byte)q4[0], (byte)q4[1], (byte)q4[2], (byte)q4[3]);
    }

    /// Per-bone bind-pose offset `(FFXIV c0101/c0201 -> ER c0000)` verified from `skl_c0101b0001.sklb` vs `BD_M_1361.flver`.
    private static Vector3 GetBindPoseDelta(string erBoneName, bool isFemale)
    {
        float femScaleY = isFemale ? -0.025f : 0f;
        return erBoneName switch
        {
            "L_UpperArm" or "L_UpArmTwist" or "L_UpArmTwist1" or "L_Shoulder" => new Vector3(0.0156f, -0.0442f + femScaleY, 0.0118f),
            "L_Forearm" or "L_Elbow" or "L_ForeArmTwist" or "L_ForeArmTwist1"
                or "[cloth]BD_M_1360_BD_ShoulderArmorRope_003" or "[cloth]BD_M_1360_BD_ShoulderArmorRope_004"
                => new Vector3(0.0132f, -0.0418f + femScaleY, -0.0134f),
            "L_Hand" or "L_Finger0" or "L_Finger01" or "L_Finger1" or "L_Finger11"
                or "L_Finger2" or "L_Finger21" or "L_Finger3" or "L_Finger31"
                or "L_Finger4" or "L_Finger41"
                => new Vector3(-0.0056f, -0.0225f + femScaleY, -0.0060f),
            "R_UpperArm" or "R_UpArmTwist" or "R_UpArmTwist1" or "R_Shoulder" => new Vector3(-0.0156f, -0.0442f + femScaleY, 0.0118f),
            "R_Forearm" or "R_Elbow" or "R_ForeArmTwist" or "R_ForeArmTwist1"
                or "[cloth]BD_M_1360_BD_ShoulderArmorRope_001" or "[cloth]BD_M_1360_BD_ShoulderArmorRope_002"
                => new Vector3(-0.0132f, -0.0418f + femScaleY, -0.0134f),
            "R_Hand" or "R_Finger0" or "R_Finger01" or "R_Finger1" or "R_Finger11"
                or "R_Finger2" or "R_Finger21" or "R_Finger3" or "R_Finger31"
                or "R_Finger4" or "R_Finger41"
                => new Vector3(0.0056f, -0.0225f + femScaleY, -0.0060f),
            "L_Foot" or "R_Foot" or "L_Toe0" or "R_Toe0" => new Vector3(0f, 0.0f, 0f),
            "L_Calf" or "R_Calf" or "L_Knee" or "R_Knee" => new Vector3(0f, -0.006f + femScaleY * 0.4f, 0f),
            "L_Thigh" or "R_Thigh" or "Pelvis" => new Vector3(0f, -0.012f + femScaleY * 0.7f, 0f),
            "Neck" or "Head" or "Collar" => new Vector3(0f, -0.020f + femScaleY, 0.010f),
            _ => new Vector3(0f, -0.015f + femScaleY, 0f),
        };
    }

    public static Vector3 TransformArmorPosition(
        Vector3 ffxivPos,
        in QuantizedBoneWeight mapped,
        IReadOnlyList<FLVER.Node> erNodes,
        bool isFemale = false,
        ArmorSlot slot = ArmorSlot.Body,
        bool applySleeveDrape = true)
    {
        // FFXIV RH (+X=Left, +Y=Up, +Z=Fwd) -> ER LH (+X=Left, +Y=Up, -Z=Fwd)
        var baseEr = new Vector3(ffxivPos.X, ffxivPos.Y, -ffxivPos.Z);
        if (erNodes.Count == 0) return baseEr;

        Vector3 delta = Vector3.Zero;
        if (mapped.Weight0 > 0) delta += (mapped.Weight0 / 255f) * GetBindPoseDelta(erNodes[mapped.Index0].Name, isFemale);
        if (mapped.Weight1 > 0) delta += (mapped.Weight1 / 255f) * GetBindPoseDelta(erNodes[mapped.Index1].Name, isFemale);
        if (mapped.Weight2 > 0) delta += (mapped.Weight2 / 255f) * GetBindPoseDelta(erNodes[mapped.Index2].Name, isFemale);
        if (mapped.Weight3 > 0) delta += (mapped.Weight3 / 255f) * GetBindPoseDelta(erNodes[mapped.Index3].Name, isFemale);

        // Natural gravity drape relaxation on wide hanging kimono sleeve flaps (Body slot only)
        if (slot == ArmorSlot.Body && applySleeveDrape)
        {
            float flap = ComputeSleeveFlapFactor(ffxivPos);
            if (flap > 0f)
            {
                float signX = ffxivPos.X >= 0f ? 1f : -1f;
                delta += new Vector3(
                    -signX * 0.065f * flap,
                    -0.055f * flap,
                    -0.075f * flap);
            }
        }

        // Prevent feet/sandal soles from sinking below Y=0 ground plane
        Vector3 result = baseEr + delta;
        if (slot == ArmorSlot.Legs && ffxivPos.Y >= -0.005f && result.Y < 0.0f)
            result.Y = 0.0f;
        return result;
    }

    public static Vector3 TransformArmorDirection(Vector3 ffxivDir)
        => Vector3.Normalize(new Vector3(ffxivDir.X, ffxivDir.Y, -ffxivDir.Z));
}
