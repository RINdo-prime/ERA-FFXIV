cbuffer AvfxCB : register(b0) {
    float4x4 gViewProj;
    float4   gParams;
    float4   gMatFlags;
    float4   gMatFlags2;
    float4   gMatFlags3;
    float4   gMatFlags4;
    float4   gTdScaleInv;
};
Texture2D<float> gDepthTex   : register(t0);
SamplerState     gPointClamp : register(s0);
float3 tonemap_sdr_rgb(float3 rgb) {
    float peak = max(rgb.r, max(rgb.g, rgb.b));
    if (peak <= 0.85f) return rgb;
    float excess = peak - 0.85f;
    float mapped = 0.85f + 0.15f * (excess / (excess + 0.45f));
    return rgb * (mapped / peak);
}
struct PSIn {
    float4 pos   : SV_POSITION;
    float4 col   : COLOR0;
};
float4 main(PSIn input) : SV_TARGET {
    float4 col = input.col;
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
