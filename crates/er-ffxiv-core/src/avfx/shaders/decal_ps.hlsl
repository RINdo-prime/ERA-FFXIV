cbuffer AvfxDecalCB : register(b0) {
    float4x4 gInvBoxRel;
    float4x4 gBoxMvp;
    float4   gCamFwd;
    float4   gCamRightTan;
    float4   gCamUpTan;
    float4   gDepthParams;      // x = p23, y = 0, z = -p22, w = infinite_flag
    float4   gParams;           // xy = inv_rt_size
    float4   gPlayerRootRel;    // xyz = player_feet - cam_pos, w = 1 if active
    float4   gPlayerTorsoRel;   // xyz = live_torso - cam_pos, w = 0
    float4   gTargetRel;        // xyz = enemy_feet - cam_pos, w = lateral_radius (>0.1 if active)
    float4   gEnemyExclAxis;    // xyz = normalized horizontal enemy_fwd, w = half_length (0 = cylinder)
    float4   gEnemyExclBounds;  // x = height_max, y = fwd_shift, z = ground_band_base_h, w = ground_y_rel
    float4   gColor;
    float4   gDecalParams;      // x = -1 caster light, 0 planar, 1 ring, 2+ omen
    float4   gMatFlags;
    float4   gMatFlags2;
    float4   gMatFlags3;
    float4   gMatFlags4;
    float4   gUvSS[5];          // scl.xy, scr.xy
    float4   gUvRot01;          // cos0, sin0, cos1, sin1
    float4   gUvRot23;          // cos2, sin2, cos3, sin3
    float4   gUvRot4;           // cos4, sin4, 0, 0
};
__COMMON_SAMPLERS__
float2 xform_uv(float2 rawUv, float4 ss, float c, float s) {
    // Rotate centered UVs FIRST, then scale, then scroll + 0.5 (matches FFXIV UvSt!)
    float2 r = float2(rawUv.x * c - rawUv.y * s, rawUv.x * s + rawUv.y * c);
    return r * ss.xy + ss.zw + float2(0.5f, 0.5f);
}
struct PSIn {
    float4 pos : SV_POSITION;
};
float4 main(PSIn input) : SV_TARGET {
    float2 depthUv = input.pos.xy * gParams.xy;
    float2 ndc = float2(depthUv.x * 2.0f - 1.0f, 1.0f - depthUv.y * 2.0f);
    float3 ray = gCamFwd.xyz + gCamRightTan.xyz * ndc.x + gCamUpTan.xyz * ndc.y;
    // Single 1-tap Reverse-Z depth read (UV-scaled for arbitrary depth/RT resolution matching!).
    float sceneDepth = gDepthTex.SampleLevel(gPointClamp, depthUv, 0);
    // Exact analytical Reverse-Z linear view depth: viewZ = p23 / (sceneDepth - p22).
    float viewZ = (sceneDepth > 1e-6f)
        ? (gDepthParams.x / max(sceneDepth + gDepthParams.z, 1e-7f))
        : 0.0f;
    // Camera-relative 3D position (zero large-world-coordinate f32 precision loss!).
    float3 posRel = ray * viewZ;
    // Compute screen-space surface normal via ddx/ddy BEFORE any discard (1 tap total vs 3..7 taps!).
    float3 nRaw = cross(ddx(posRel), ddy(posRel));
    float nLen = length(nRaw);
    float upDot = (nLen > 1e-6f && isfinite(nLen)) ? abs(nRaw.y / nLen) : 1.0f;
    float3 localPos = mul(gInvBoxRel, float4(posRel, 1.0f)).xyz;
    // Restrict the caster flash to visible scene depth inside the live body volume.
    // Do not project onto the ground plane, silhouettes behind walls, or the sky.
    [branch] if (gDecalParams.x < -0.5f) {
        float r2 = dot(localPos.xz, localPos.xz);
        if (sceneDepth <= 1e-6f || abs(localPos.y) >= 0.5f || r2 >= 0.25f) discard;
        float mask = (1.0f - smoothstep(0.10f, 0.25f, r2))
                   * (1.0f - smoothstep(0.44f, 0.50f, abs(localPos.y)));
        return float4(saturate(gColor.rgb), saturate(gColor.a) * mask);
    }

    // Precompute analytical foot-plane intersection & its noise-free screen pixel footprint
    // BEFORE any conditional discard (guarantees exact quad derivatives for full-res target ring!).
    float3 localOrigin = mul(gInvBoxRel, float4(0.0f, 0.0f, 0.0f, 1.0f)).xyz;
    float3 localRay = mul(gInvBoxRel, float4(ray, 0.0f)).xyz;
    bool hasPlane = (abs(localRay.y) > 1e-5f);
    float tPlane = hasPlane ? (-localOrigin.y / localRay.y) : -1.0f;
    float3 planeLocal = localOrigin + localRay * tPlane;
    float3 planePosRel = ray * tPlane;
    float planePxFootprint = max(length(ddx(planeLocal.xz)), length(ddy(planeLocal.xz)));

    // Zero-discard 4-channel diagnostic overlay (`Decal 深度盒调试` in F10):
    // Checkerboard proves box rasterized; R = depthOK, G = inXZ, B = inY!
    [branch] if (gDecalParams.w > 0.5f) {
        float depthOk = (sceneDepth > 1e-6f) ? 1.0f : 0.0f;
        float inXZ = (abs(localPos.x) <= 0.5f && abs(localPos.z) <= 0.5f) ? 1.0f : 0.0f;
        float inY = (abs(localPos.y) <= 0.5f) ? 1.0f : 0.0f;
        uint cx = ((uint)input.pos.x) >> 4;
        uint cy = ((uint)input.pos.y) >> 4;
        float checker = (float)((cx ^ cy) & 1u);
        return float4(depthOk, inXZ, inY, 0.35f + 0.30f * checker);
    }

    // Full-resolution grass-immune target ring mode (`gUvRot4.z > 0.5`):
    // Projects continuously onto the target's smooth foot plane (`planeLocal`) so Limgrave grass,
    // ferns, bushes, and dirt/grass height transitions NEVER cut out, jump, or break the ring into
    // speckles, while still strictly occluding behind character bodies and tall walls (> 0.85m).
    bool isTargetRing = (gUvRot4.z > 0.5f);
    float yFade = 1.0f;
    float slopeMask = 1.0f;
    [branch] if (isTargetRing) {
        bool inPlane = hasPlane
            && (tPlane > 0.05f)
            && (abs(planeLocal.x) <= 0.5f)
            && (abs(planeLocal.z) <= 0.5f);
        if (!inPlane) {
            discard;
        }

        bool sceneValid = (sceneDepth > 1e-6f);
        // Exclude player & enemy bodies whenever standing in front of the ring point.
        if (sceneValid && (viewZ < tPlane + 0.25f)) {
            [branch] if (gPlayerRootRel.w > 0.5f) {
                float3 dp = posRel - gPlayerRootRel.xyz;
                if (dp.y > 0.06f && dp.y < 2.25f && dot(dp.xz, dp.xz) < 0.4225f) {
                    discard;
                }
                float3 dt = posRel - gPlayerTorsoRel.xyz;
                float dtRadSq = (dp.y > 0.40f) ? 0.7744f : 0.4225f;
                if (dp.y > 0.10f && dt.y > -1.05f && dt.y < 1.30f && dot(dt.xz, dt.xz) < dtRadSq) {
                    discard;
                }
            }
            [branch] if (gTargetRel.w > 0.1f) {
                float3 dTgt = posRel - gTargetRel.xyz;
                float2 eFwd = gEnemyExclAxis.xz;
                float halfLen = max(gEnemyExclAxis.w, 0.0f);
                float shift = gEnemyExclBounds.y;
                float maxH = max(gEnemyExclBounds.x, 3.40f);
                float along = (halfLen > 0.01f) ? (dot(dTgt.xz, eFwd) - shift) : 0.0f;
                float clamped = clamp(along, -halfLen, halfLen);
                float2 closestXZ = (halfLen > 0.01f) ? (eFwd * (clamped + shift)) : float2(0.0f, 0.0f);
                float2 perp = dTgt.xz - closestXZ;
                float rExcl = max(gTargetRel.w * 1.35f, 0.72f);
                if (dTgt.y > 0.06f && dTgt.y < maxH && dot(perp, perp) < rExcl * rExcl) {
                    discard;
                }
            }
        }

        // Occlude behind genuine tall solid obstacles (walls, cliffs, pillars > 0.85m above feet).
        if (sceneValid && (viewZ < tPlane - 0.25f) && ((posRel.y - planePosRel.y) > 0.85f)) {
            discard;
        }

        localPos = planeLocal;
        yFade = 1.0f;
        slopeMask = 1.0f;
    } else {
        // Reverse-Z: sky / far plane has depth near 0.0
        if (sceneDepth <= 1e-6f) {
            discard;
        }
        if (abs(localPos.x) > 0.5f || abs(localPos.y) > 0.5f || abs(localPos.z) > 0.5f) {
            discard;
        }

        // Elden Ring shares a single scene depth buffer for terrain + characters: exclude the player's
        // root + live torso/lunge body capsules (above boots +0.08m) and locked enemy capsule so ground
        // decals (Midare/Kaeshi/Ikishoten/Shoha) drape across terrain without painting onto armor/capes!
        [branch] if (gPlayerRootRel.w > 0.5f) {
            float3 dp = posRel - gPlayerRootRel.xyz;
            if (dp.y > 0.08f && dp.y < 2.25f && dot(dp.xz, dp.xz) < 0.3844f) {
                discard;
            }
            float3 dt = posRel - gPlayerTorsoRel.xyz;
            float dtRadSq = (dp.y > 0.40f) ? 0.7744f : 0.3844f;
            if (dp.y > 0.12f && dt.y > -1.05f && dt.y < 1.30f && dot(dt.xz, dt.xz) < dtRadSq) {
                discard;
            }
        }
        bool isOmen = (gDecalParams.x > 1.5f);
        [branch] if (gTargetRel.w > 0.1f) {
            float3 dTgt = posRel - gTargetRel.xyz;
            float2 eFwd = gEnemyExclAxis.xz;
            float halfLen = max(gEnemyExclAxis.w, 0.0f);
            float shift = gEnemyExclBounds.y;
            float maxH = max(gEnemyExclBounds.x, 3.20f);
            float along = (halfLen > 0.01f) ? (dot(dTgt.xz, eFwd) - shift) : 0.0f;
            float clamped = clamp(along, -halfLen, halfLen);
            float2 closestXZ = (halfLen > 0.01f) ? (eFwd * (clamped + shift)) : float2(0.0f, 0.0f);
            float2 perp = dTgt.xz - closestXZ;
            float minH = isOmen ? (0.14f + 0.18f * abs(clamped)) : (0.10f + 0.14f * abs(clamped));
            // For skill decals (LB3/Midare/Shoha), pad enemy capsule radius to 1.45x (min 0.90m,
            // matching player torso exclusion) so protruding stag chests, shields, and capes NEVER
            // receive granular decal speckles!
            float rExcl = isOmen ? gTargetRel.w : max(gTargetRel.w * 1.45f, 0.90f);
            if (dTgt.y > minH && dTgt.y < maxH && dot(perp, perp) < rExcl * rExcl) {
                discard;
            }
        }

        yFade = isOmen
            ? (1.0f - smoothstep(0.45f, 0.50f, abs(localPos.y)))
            : (1.0f - smoothstep(0.42f, 0.50f, abs(localPos.y)));
        [branch] if (isOmen) {
            // Slope-adaptive height band: blocks horse backs/rider shoulders & nearby high ledges
            // while draping seamlessly across steep uphill/downhill Limgrave hills even when a
            // Boss gallops several meters away from a stamped world-locked Omen.
            [branch] if (gEnemyExclBounds.z > 0.05f) {
                float2 dEnemyXZ = posRel.xz - gTargetRel.xz;
                float horizDist = length(dEnemyXZ);
                float dySigned = posRel.y - gEnemyExclBounds.w;
                float maxUpBand = gEnemyExclBounds.z + 1.05f * horizDist;
                float maxDownBand = gEnemyExclBounds.z + 2.60f + 1.15f * horizDist;
                if (dySigned > maxUpBand || dySigned < -maxDownBand) {
                    discard;
                }
                float nearBodyR = max(gTargetRel.w + gEnemyExclAxis.w + 0.45f, 1.35f);
                if (horizDist < nearBodyR && dySigned > (0.58f + 0.16f * horizDist)) {
                    discard;
                }
            }
            // Terrain/slope-immune projection: Limgrave grass, rocks, and sloped embankments
            // (<=1.85m above feet) NEVER punch holes in Omen decals; only tall sheer walls fade out.
            float dyFromFeet = posRel.y - gEnemyExclBounds.w;
            slopeMask = (dyFromFeet > 1.85f) ? smoothstep(0.02f, 0.22f, upDot) : 1.0f;
        } else {
            // Ground-hugging skill decal projection:
            // - Keep ground + Limgrave grass blades (`|localPos.y| <= 0.18` ≈ ±0.22m) 100% smooth
            //   and continuous (zero grass-blade confetti).
            // - Above `+0.18` (~+0.25m above ground), tighten upward `yFade` (`0.18..0.34`) AND
            //   require broad flat horizontal terrain (`upDot > 0.72..0.90`) so unlocked AoE enemies,
            //   deer fur, knight armor, bushes, and pillars NEVER catch chunky granular decal speckles!
            float upFade = (localPos.y > 0.0f) ? (1.0f - smoothstep(0.18f, 0.34f, localPos.y)) : 1.0f;
            yFade *= upFade;
            float rawSlope = smoothstep(0.72f, 0.90f, upDot);
            float groundBand = 1.0f - smoothstep(0.06f, 0.18f, abs(localPos.y));
            slopeMask = max(rawSlope, groundBand);
        }
        if (slopeMask <= 0.004f) {
            discard;
        }
    }
__OMEN_BLOCK__

    float2 rawUv;
    [branch] if (gDecalParams.x > 0.5f) {
        // PrVT=11 DecalRing:
        // - Native FFXIV DecalRing (`!isTargetRing`): radial U runs +0.5 (inner) -> -0.5 (outer).
        // - Calibrated TargetRing (`isTargetRing`, `renderer.rs:510`): preserves -0.5 inner -> +0.5 outer.
        float r = length(localPos.xz) * 2.0f;
        float wid = max(gDecalParams.y, 0.04f);
        float r_in = 1.0f - wid;
        if (r < r_in || r > 1.0f) {
            discard;
        }
        float rad_u = isTargetRing ? (((r - r_in) / wid) - 0.5f) : (0.5f - ((r - r_in) / wid));
        float ang = atan2(localPos.z, localPos.x);
        if (ang < 0.0f) ang += 6.2831853f;
        float ang_f = ang / 6.2831853f;
        if (ang_f > gDecalParams.z) {
            discard;
        }
        rawUv = float2(rad_u, ang_f - 0.5f);
    } else {
        rawUv = localPos.xz;
    }
__EVAL_BLOCK__
    __EARLY_DISCARD__
    col.rgb = tonemap_sdr_rgb(col.rgb);
    __OUTPUT_EXPR__
}
