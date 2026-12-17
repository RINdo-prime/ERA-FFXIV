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
    float2 uv_td : TEXCOORD4;
};
float4 main(PSIn input) : SV_TARGET {
    if (input.col.a <= 0.004f) {
        discard;
    }
    // TD affects TC1 only (`(mask & 3) == 1`): issue independent TD and TC2 fetches in parallel,
    // then fetch distorted TC1 and combine in exact TC1 -> TC2 order with zero divergent pre-discard.
    float4 tdS = gTexDistort.Sample(gSampTd, input.uv_td);
    float4 t2 = gTex2.Sample(gSamp2, input.uv2);
    float2 disp = (tdS.rg - 0.5f) * gMatFlags4.x;
    float2 uv1 = input.uv1 + disp * gTdScaleInv.xy;
    float4 t1 = gTex1.Sample(gSamp1, uv1);
    __MAT_STAGE__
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
