Texture2D<float4> gOffscreenTex : register(t0);
SamplerState      gLinearClamp  : register(s0);
struct PSIn {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};
float4 main(PSIn input) : SV_TARGET {
    float4 c = gOffscreenTex.SampleLevel(gLinearClamp, input.uv, 0.0f);
    if (any(isnan(c)) || any(isinf(c))) {
        return float4(1.0f, 1.0f, 1.0f, 1.0f);
    }
    return float4(saturate(c.rgb), 1.0f);
}
