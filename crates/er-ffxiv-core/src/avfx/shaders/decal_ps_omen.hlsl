    // Authentic CN FFXIV multi-shape ground Omen telegraph (`gDecalParams.x = 2..5`):
    // 2=Circle (`general_1bf`), 3=Donut (`gl_sircle_*`), 4=ConeFan (`gl_fan*_1bf`), 5=LineRect (`general02f`).
    // Samples one-time static SqPack `.atex` masks (`msk_grd1bf`, `msk_grd0f`, `squa_s001df`, `squa_s001bf`)
    // with exact AVFX orange-gold palettes, smooth wind-up charge wave, active-hit flash, and slope/mount safety.
    [branch] if (gDecalParams.x > 1.5f) {
        float shapeCode = gDecalParams.x;
        float prog = saturate(gDecalParams.y);
        float isHit = step(0.5f, gDecalParams.z);
        float shapeP0 = gUvSS[0].x;
        float shapeP1 = gUvSS[0].y;
        float dangerLvl = saturate(gUvSS[0].z);
        float fadeAlpha = saturate(gUvSS[0].w);

        float4 bodyCol = gUvSS[1];
        float4 rimCol  = gUvSS[2];
        float4 waveCol = gUvSS[3];
        float hitPulse = 0.5f + 0.5f * sin(gUvRot4.w * 28.0f);

        float bodyMask = 0.0f;
        float rimMask = 0.0f;
        float waveMask = 0.0f;
        bool hasTex1 = (gMatFlags.x > 0.5f);
        bool hasTex2 = (gMatFlags.z > 0.5f);
        bool hasTex3 = (gMatFlags2.x > 0.5f);

        [branch] if (shapeCode > 4.5f) {
            // --- 5.0: LineRect (`general02f`: squa_s001df + squa_s001bf + msk_grd0f) ---
            float aspect = max(shapeP0, 0.25f);
            float distX = 0.5f - abs(localPos.x);
            float distZ = (0.5f - abs(localPos.z)) * aspect;
            float edgeDist = min(distX, distZ); // 0.0 at border -> 0.5 at centerline
            float uEdge = saturate(edgeDist * 1.15f);
            float vProg = saturate(localPos.z + 0.5f); // 0.0 at caster -> 1.0 at far tip

            if (hasTex1 && hasTex2) {
                float4 sBody = gTex1.SampleLevel(gLinearClamp, float2(uEdge, 0.5f), 0);
                float4 sRim  = gTex2.SampleLevel(gLinearClamp, float2(uEdge, 0.5f), 0);
                bodyMask = max(sBody.r, max(sBody.g, sBody.b));
                rimMask  = sRim.a;
            } else {
                float bNorm = saturate(1.0f - edgeDist * 2.0f);
                bodyMask = 0.20f + 0.65f * pow(bNorm, 4.0f);
                rimMask  = smoothstep(0.88f, 0.96f, bNorm) * (1.0f - smoothstep(0.99f, 1.0f, bNorm));
            }
            if (vProg <= prog + 0.025f && prog > 0.02f) {
                float wv = saturate((prog - vProg) * 3.0f);
                waveMask = hasTex3
                    ? gTex3.SampleLevel(gLinearClamp, float2(0.5f, wv), 0).a
                    : smoothstep(0.0f, 0.12f, wv) * (1.0f - smoothstep(0.12f, 0.95f, wv));
            }
        } else {
            // --- Radial shapes: 2.0 Circle, 3.0 Donut, 4.0 ConeFan (`general_1bf` / `msk_grd1bf`) ---
            float r = length(localPos.xz) * 2.0f;
            if (r > 1.0f) {
                discard;
            }
            float evalU = r;
            float wavePos = r;
            float rimBandStart = 0.87f;

            [branch] if (shapeCode > 3.5f) {
                // 4.0: ConeFan (solid or hollow ring-sector) symmetric around local +Z (rotated by yaw_offset)
                float rIn = clamp(shapeP0, 0.0f, 0.85f);
                if (rIn > 0.02f && r < rIn) {
                    discard;
                }
                float ang = abs(atan2(localPos.x, localPos.z));
                float halfAng = max(shapeP1, 0.10f);
                if (ang > halfAng) {
                    discard;
                }
                // Equal-width glowing border along BOTH straight radial legs, outer arc, AND optional inner arc!
                float dSide = r * sin(max(halfAng - ang, 0.0f));
                if (rIn > 0.02f) {
                    float uRing = saturate((r - rIn) / max(1.0f - rIn, 0.05f));
                    float uInnerOuter = abs(uRing * 2.0f - 1.0f);
                    evalU = max(uInnerOuter, saturate(1.0f - dSide));
                    wavePos = uRing;
                    rimBandStart = 0.84f;
                } else {
                    evalU = max(r, saturate(1.0f - dSide));
                    wavePos = r;
                }
            } else [branch] if (shapeCode > 2.5f) {
                // 3.0: Donut hollow ring [rIn..1.0] with glowing inner & outer borders
                float rIn = clamp(shapeP0, 0.12f, 0.88f);
                if (r < rIn) {
                    discard;
                }
                float uRing = saturate((r - rIn) / max(1.0f - rIn, 0.05f));
                evalU = abs(uRing * 2.0f - 1.0f); // 0 at band center -> 1 at both inner & outer rims
                wavePos = uRing;
                rimBandStart = 0.82f;
            }

            if (hasTex1) {
                bodyMask = gTex1.SampleLevel(gLinearClamp, float2(saturate(evalU * 0.992f), 0.5f), 0).a;
                float rimU = saturate((evalU - rimBandStart) / max(1.0f - rimBandStart, 0.04f));
                rimMask = gTex1.SampleLevel(gLinearClamp, float2(rimU * 0.992f, 0.5f), 0).a * step(rimBandStart, evalU);
            } else {
                bodyMask = 0.18f + 0.62f * pow(evalU, 3.5f);
                rimMask = smoothstep(rimBandStart, 0.965f, evalU) * (1.0f - smoothstep(0.992f, 1.0f, evalU));
            }
            if (wavePos <= prog + 0.025f && prog > 0.02f) {
                float wv = saturate((prog - wavePos) * 3.2f);
                waveMask = hasTex2
                    ? gTex2.SampleLevel(gLinearClamp, float2(0.5f, wv), 0).a
                    : smoothstep(0.0f, 0.10f, wv) * (1.0f - smoothstep(0.10f, 0.90f, wv));
            }
        }

        // Authentic FFXIV Omen layer composition (`general_1bf` ptcl[1] body + ptcl[0] wave + ptcl[2] additive rim):
        // Subtle danger warm-red shift for HeavyAoe / ThrowGrab; bright golden-crimson flash on active hit frames.
        float3 baseRgb = lerp(bodyCol.rgb, float3(1.45f, 0.24f, 0.08f), dangerLvl * 0.55f);
        float3 rimRgb  = lerp(rimCol.rgb,  float3(1.55f, 0.82f, 0.24f), dangerLvl * 0.35f);
        float3 waveRgb = waveCol.rgb;

        baseRgb = lerp(baseRgb, float3(1.55f, 0.22f, 0.07f), isHit * (0.65f + 0.35f * hitPulse));
        rimRgb  = lerp(rimRgb,  float3(1.80f, 1.48f, 0.72f), isHit * (0.55f + 0.45f * hitPulse));

        float bodyA = saturate(bodyMask * bodyCol.a) * lerp(0.88f, 1.15f, isHit);
        float waveA = saturate(waveMask * waveCol.a * (0.34f + 0.24f * prog));
        float rimA  = saturate(rimMask * rimCol.a * lerp(1.15f, 1.55f, isHit));

        float3 rgb = baseRgb * (bodyA + 0.18f) + waveRgb * waveA * 0.85f + rimRgb * rimA * 1.25f;
        float outA = saturate(bodyA + waveA * 0.55f + rimA * 0.92f) * slopeMask * yFade * fadeAlpha;
        // Un-premultiply safely so AlphaBlend PSO produces rich HDR orange-gold glow without muddy edges
        float3 finalRgb = rgb / max(outA, 0.32f);
        float4 col = float4(finalRgb, outA);
        __EARLY_DISCARD__
        col.rgb = tonemap_sdr_rgb(col.rgb);
        __OUTPUT_EXPR__
    }
