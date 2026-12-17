Texture2D<float>  gDepthTex        : register(t0);
Texture2D<float4> gTex1            : register(t1);
Texture2D<float4> gTex2            : register(t2);
Texture2D<float4> gTex3            : register(t3);
Texture2D<float4> gTex4            : register(t4);
Texture2D<float4> gTexDistort      : register(t5);
SamplerState      gPointClamp      : register(s0);
SamplerState      gLinearClamp     : register(s1);
SamplerState      gSamp1           : register(s2);
SamplerState      gSamp2           : register(s3);
SamplerState      gSamp3           : register(s4);
SamplerState      gSamp4           : register(s5);
SamplerState      gSampTd          : register(s6);

void apply_channel_decoded(inout float4 col, float4 t, int c, int a) {
    [branch] if (c == 0) {
        col.rgb *= t.rgb;
    } else {
        [branch] if (c != 5) {
            [branch] if (c == 1) {
                // Modulate additive channel (`TCCT=1 Add`) by source texture alpha and base opacity/luma
                // so transparent cutout fringes (e.g. `16526`/`37006` `RMT=0` rose petals) never receive
                // unmasked gray-white spikes from opaque BC1 detail overlays.
                float baseLuma = saturate(max(col.r, max(col.g, col.b)) * 2.0f);
                col.rgb += t.rgb * (t.a * saturate(col.a * col.a) * baseLuma);
            } else {
                [branch] if (c == 2) {
                    col.rgb = max(col.rgb - t.rgb, 0.0f);
                } else {
                    [branch] if (c == 3) {
                        col.rgb = max(col.rgb, t.rgb);
                    } else {
                        [branch] if (c == 4) {
                            col.rgb = min(col.rgb, t.rgb);
                        }
                    }
                }
            }
        }
    }
    [branch] if (a == 0) {
        col.a *= t.a;
    } else {
        [branch] if (a == 1) {
            col.a = max(col.a, t.a);
        } else {
            [branch] if (a == 2) {
                col.a = min(col.a, t.a);
            }
        }
    }
}

void apply_channel(inout float4 col, float4 t, float ch_mode) {
    int m = (int)(ch_mode + 0.5f);
    apply_channel_decoded(col, t, m >> 2, m & 3);
}

float4 eval_avfx_layers(
    float4 baseCol,
    float2 uv1, float2 uv2, float2 uv3, float2 uv4, float2 uvTd,
    float4 mf1, float4 mf2, float4 mf3, float4 mf4,
    float4 tdScaleInv,
    bool useLod0
) {
    // Texture Distortion (TD): sample distortion map and offset enabled TC1..TC4 UVs in unit UV space
    // (dividing by channel UV scale prevents high-tiling strips like 7506 Scl.Y=20 from shearing into barcodes).
    [branch] if (mf3.w > 0.5f && abs(mf4.x) > 1e-4f) {
        float4 tdS = useLod0 ? gTexDistort.SampleLevel(gSampTd, uvTd, 0.0f)
                             : gTexDistort.Sample(gSampTd, uvTd);
        float2 disp = (tdS.rg - 0.5f) * mf4.x;
        int mask = (int)(mf4.y + 0.5f);
        if ((mask & 1) != 0) uv1 += disp * tdScaleInv.xy;
        if ((mask & 2) != 0) uv2 += disp * tdScaleInv.zw;
        if ((mask & 4) != 0) uv3 += disp;
        if ((mask & 8) != 0) uv4 += disp;
    }

    float4 t1 = float4(1.0f, 1.0f, 1.0f, 1.0f);
    [branch] if (mf1.x > 0.5f) {
        t1 = useLod0 ? gTex1.SampleLevel(gSamp1, uv1, 0.0f)
                     : gTex1.Sample(gSamp1, uv1);
    }
    int f1 = (int)(mf1.y + 0.5f);
    bool c2a1 = (f1 & 1) != 0;
    bool skipRgb1 = (f1 & 2) != 0;
    bool skipA1 = (f1 & 4) != 0;
    if (c2a1) {
        t1.a = saturate(max(t1.r, max(t1.g, t1.b)));
    }

    float3 rgb1 = skipRgb1 ? baseCol.rgb : (baseCol.rgb * t1.rgb);
    float a1 = skipA1 ? baseCol.a : (baseCol.a * t1.a);
    float4 col = float4(rgb1, a1);
    if (useLod0 && col.a <= 0.004f) {
        return col;
    }
    [branch] if (mf1.z > 0.5f) {
        float4 t2 = useLod0 ? gTex2.SampleLevel(gSamp2, uv2, 0.0f)
                            : gTex2.Sample(gSamp2, uv2);
        if (mf1.w > 0.5f) {
            t2.a = saturate(max(t2.r, max(t2.g, t2.b)));
        }
        apply_channel(col, t2, mf2.z);
        if (useLod0 && col.a <= 0.004f) {
            return col;
        }
    }
    [branch] if (mf2.x > 0.5f) {
        float4 t3 = useLod0 ? gTex3.SampleLevel(gSamp3, uv3, 0.0f)
                            : gTex3.Sample(gSamp3, uv3);
        if (mf2.y > 0.5f) {
            t3.a = saturate(max(t3.r, max(t3.g, t3.b)));
        }
        apply_channel(col, t3, mf2.w);
        if (useLod0 && col.a <= 0.004f) {
            return col;
        }
    }
    [branch] if (mf3.x > 0.5f) {
        float4 t4 = useLod0 ? gTex4.SampleLevel(gSamp4, uv4, 0.0f)
                            : gTex4.Sample(gSamp4, uv4);
        if (mf3.y > 0.5f) {
            t4.a = saturate(max(t4.r, max(t4.g, t4.b)));
        }
        apply_channel(col, t4, mf3.z);
    }
    return col;
}

float3 tonemap_sdr_rgb(float3 rgb) {
    float peak = max(rgb.r, max(rgb.g, rgb.b));
    if (peak <= 0.85f) {
        return rgb;
    }
    // Hue-preserving soft highlight shoulder above 0.85 (mimics FFXIV HDR->SDR roll-off):
    // prevents Bri=2..10 crimson/gold/moon layers from hard-clipping into flat solid white.
    float excess = peak - 0.85f;
    float mapped = 0.85f + 0.15f * (excess / (excess + 0.45f));
    return rgb * (mapped / peak);
}
