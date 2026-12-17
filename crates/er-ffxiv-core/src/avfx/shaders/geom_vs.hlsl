cbuffer AvfxCB : register(b0) {
    float4x4 gViewProj;
    float4   gParams;
    float4   gMatFlags;
    float4   gMatFlags2;
    float4   gMatFlags3;
    float4   gMatFlags4;
    float4   gTdScaleInv;
};
struct VSIn {
    float3 pos   : POSITION;
    float4 col   : COLOR0;
    float2 uv1   : TEXCOORD0;
    float2 uv2   : TEXCOORD1;
    float2 uv3   : TEXCOORD2;
    float2 uv4   : TEXCOORD3;
    float2 uv_td : TEXCOORD4;
};
struct VSOut {
    float4 pos   : SV_POSITION;
    float4 col   : COLOR0;
    float2 uv1   : TEXCOORD0;
    float2 uv2   : TEXCOORD1;
    float2 uv3   : TEXCOORD2;
    float2 uv4   : TEXCOORD3;
    float2 uv_td : TEXCOORD4;
};
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    o.uv1 = input.uv1;
    o.uv2 = input.uv2;
    o.uv3 = input.uv3;
    o.uv4 = input.uv4;
    o.uv_td = input.uv_td;
    return o;
}
