cbuffer AvfxCB : register(b0) {
    float4x4 gViewProj;
    float4   gParams;
    float4   gMatFlags;
    float4   gMatFlags2;
    float4   gMatFlags3;
    float4   gMatFlags4;
    float4   gTdScaleInv;
};
__COMMON_SAMPLERS__
struct PSIn {
    float4 pos   : SV_POSITION;
    float4 col   : COLOR0;
    float2 uv1   : TEXCOORD0;
    float2 uv2   : TEXCOORD1;
};
float4 main(PSIn input) : SV_TARGET {
    if (input.col.a <= 0.004f) {
        discard;
    }
    float4 t1 = gTex1.Sample(gSamp1, input.uv1);
    float4 t2 = gTex2.Sample(gSamp2, input.uv2);
    float4 col = input.col;
    int f1 = (int)(gMatFlags.y + 0.5f);
    [branch] if (f1 != 0) {
        [branch] if ((f1 & 1) != 0) {
            t1.a = saturate(max(t1.r, max(t1.g, t1.b)));
        }
        if ((f1 & 2) == 0) { col.rgb *= t1.rgb; }
        if ((f1 & 4) == 0) { col.a *= t1.a; }
    } else {
        col *= t1;
    }
    [branch] if (gMatFlags.w > 0.5f) {
        t2.a = saturate(max(t2.r, max(t2.g, t2.b)));
    }
    apply_channel(col, t2, gMatFlags2.z);
    __EARLY_DISCARD__
    [branch] if (gParams.w > 0.5f) {
        float2 depthUv = input.pos.xy * gParams.xy;
        float sceneDepth = gDepthTex.SampleLevel(gPointClamp, depthUv, 0);
        float fragDepth = input.pos.z + gParams.z;
        if (fragDepth < sceneDepth) {
            discard;
        }
        if (gMatFlags4.z > 0.001f && sceneDepth > 1e-6f) {
            float linearSceneZ = gMatFlags4.w / max(sceneDepth, 1e-6f);
            float linearFragZ  = gMatFlags4.w / max(fragDepth, 1e-6f);
            float softFade = saturate((linearSceneZ - linearFragZ) / gMatFlags4.z);
            col.a *= softFade;
            if (col.a <= 0.004f) {
                discard;
            }
        }
    }
    col.rgb = tonemap_sdr_rgb(col.rgb);
    __OUTPUT_EXPR__
}
