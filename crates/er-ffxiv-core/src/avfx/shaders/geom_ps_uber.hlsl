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
    float2 uv3   : TEXCOORD2;
    float2 uv4   : TEXCOORD3;
    float2 uv_td : TEXCOORD4;
};
float4 main(PSIn input) : SV_TARGET {
    if (input.col.a <= 0.004f) {
        discard;
    }
    float4 col = eval_avfx_layers(
        input.col, input.uv1, input.uv2, input.uv3, input.uv4, input.uv_td,
        gMatFlags, gMatFlags2, gMatFlags3, gMatFlags4, gTdScaleInv, false
    );
    __EARLY_DISCARD__
    // Depth test AFTER texture early-discard (uses explicit LOD 0 so quad derivatives stay intact!).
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
