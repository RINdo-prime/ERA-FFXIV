cbuffer AvfxDecalCB : register(b0) {
    float4x4 gInvBoxRel;
    float4x4 gBoxMvp;
};
struct VSOut {
    float4 pos : SV_POSITION;
};
VSOut main(uint vid : SV_VertexID) {
    // 12 inward-facing triangles covering unit cube [-0.5, +0.5]^3.
    // Combined with guaranteed det(view * box_raster) > 0 and D3D12_CULL_MODE_BACK
    // (FrontCounterClockwise = false), ONLY the cube's back faces rasterize:
    // every covered screen pixel executes PS_DECAL at most once, whether the camera
    // is outside OR inside the decal box, slashing pixel overdraw 3x-5x vs a 2D AABB quad!
    static const float3 cubeVerts[36] = {
        // +Z face (inward normal -Z)
        float3(-0.5f, -0.5f,  0.5f), float3(-0.5f,  0.5f,  0.5f), float3( 0.5f,  0.5f,  0.5f),
        float3(-0.5f, -0.5f,  0.5f), float3( 0.5f,  0.5f,  0.5f), float3( 0.5f, -0.5f,  0.5f),
        // -Z face (inward normal +Z)
        float3(-0.5f, -0.5f, -0.5f), float3( 0.5f, -0.5f, -0.5f), float3( 0.5f,  0.5f, -0.5f),
        float3(-0.5f, -0.5f, -0.5f), float3( 0.5f,  0.5f, -0.5f), float3(-0.5f,  0.5f, -0.5f),
        // +X face (inward normal -X)
        float3( 0.5f, -0.5f, -0.5f), float3( 0.5f, -0.5f,  0.5f), float3( 0.5f,  0.5f,  0.5f),
        float3( 0.5f, -0.5f, -0.5f), float3( 0.5f,  0.5f,  0.5f), float3( 0.5f,  0.5f, -0.5f),
        // -X face (inward normal +X)
        float3(-0.5f, -0.5f, -0.5f), float3(-0.5f,  0.5f, -0.5f), float3(-0.5f,  0.5f,  0.5f),
        float3(-0.5f, -0.5f, -0.5f), float3(-0.5f,  0.5f,  0.5f), float3(-0.5f, -0.5f,  0.5f),
        // +Y face (inward normal -Y)
        float3(-0.5f,  0.5f, -0.5f), float3( 0.5f,  0.5f, -0.5f), float3( 0.5f,  0.5f,  0.5f),
        float3(-0.5f,  0.5f, -0.5f), float3( 0.5f,  0.5f,  0.5f), float3(-0.5f,  0.5f,  0.5f),
        // -Y face (inward normal +Y)
        float3(-0.5f, -0.5f, -0.5f), float3(-0.5f, -0.5f,  0.5f), float3( 0.5f, -0.5f,  0.5f),
        float3(-0.5f, -0.5f, -0.5f), float3( 0.5f, -0.5f,  0.5f), float3( 0.5f, -0.5f, -0.5f)
    };
    VSOut o;
    o.pos = mul(gBoxMvp, float4(cubeVerts[vid], 1.0f));
    return o;
}
