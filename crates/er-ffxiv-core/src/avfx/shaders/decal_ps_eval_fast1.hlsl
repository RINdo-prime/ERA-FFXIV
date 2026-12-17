    float2 uv1 = xform_uv(rawUv, gUvSS[0], gUvRot01.x, gUvRot01.y);
    float4 t1 = gTex1.SampleLevel(gSamp1, uv1, 0.0f);
    [branch] if (isTargetRing) {
        if (gDecalParams.x > 0.5f) {
            // 5-tap screen-footprint radial supersampling along U using direct Clamp sampler
            // (zero address-mode branches!) so thin double-ring bands (`uitgl01_o.atex`) remain
            // 100% solid, razor-sharp, and free of sub-pixel dotted aliasing at every distance!
            float widSafe = max(gDecalParams.y, 0.08f);
            float du = clamp((planePxFootprint * 2.0f / widSafe) * 0.90f, 0.016f, 0.095f);
            float4 sA = gTex1.SampleLevel(gLinearClamp, uv1 + float2(-du, 0.0f), 0);
            float4 sB = gTex1.SampleLevel(gLinearClamp, uv1 + float2(-du * 0.5f, 0.0f), 0);
            float4 sC = gTex1.SampleLevel(gLinearClamp, uv1 + float2( du * 0.5f, 0.0f), 0);
            float4 sD = gTex1.SampleLevel(gLinearClamp, uv1 + float2( du, 0.0f), 0);
            float4 avg = (t1 + sA + sB + sC + sD) * 0.20f;
            float4 peak = max(t1, max(max(sA, sB), max(sC, sD)));
            t1 = lerp(avg, peak, 0.82f);
        } else {
            // 5-tap crisp anti-aliased supersample for front spearhead (`uitgl05_o`) & flank chevrons (`uitgl10_o`).
            float d = clamp(planePxFootprint * 0.40f, 0.004f, 0.035f);
            float4 s1 = gTex1.SampleLevel(gLinearClamp, uv1 + float2(-d, -d), 0);
            float4 s2 = gTex1.SampleLevel(gLinearClamp, uv1 + float2( d, -d), 0);
            float4 s3 = gTex1.SampleLevel(gLinearClamp, uv1 + float2(-d,  d), 0);
            float4 s4 = gTex1.SampleLevel(gLinearClamp, uv1 + float2( d,  d), 0);
            t1 = (t1 * 0.36f) + (s1 + s2 + s3 + s4) * 0.16f;
        }
    }
    if (gMatFlags.y > 0.5f) {
        t1.a = max(t1.r, max(t1.g, t1.b));
    }
    float4 col = float4(gColor.rgb * t1.rgb, gColor.a * slopeMask * yFade * t1.a);
