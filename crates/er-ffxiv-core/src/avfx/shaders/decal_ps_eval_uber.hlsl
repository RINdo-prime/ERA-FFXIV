    float2 uv1  = xform_uv(rawUv, gUvSS[0], gUvRot01.x, gUvRot01.y);
    float2 uv2  = xform_uv(rawUv, gUvSS[1], gUvRot01.z, gUvRot01.w);
    float2 uv3  = xform_uv(rawUv, gUvSS[2], gUvRot23.x, gUvRot23.y);
    float2 uv4  = xform_uv(rawUv, gUvSS[3], gUvRot23.z, gUvRot23.w);
    float2 uvTd = xform_uv(rawUv, gUvSS[4], gUvRot4.x,  gUvRot4.y);

    float4 baseCol = float4(gColor.rgb, gColor.a * slopeMask * yFade);
    float4 tdScaleInv = float4(
        1.0f / max(abs(gUvSS[0].xy), 1.0f),
        1.0f / max(abs(gUvSS[1].xy), 1.0f)
    );
    float4 col = eval_avfx_layers(
        baseCol, uv1, uv2, uv3, uv4, uvTd,
        gMatFlags, gMatFlags2, gMatFlags3, gMatFlags4, tdScaleInv, true
    );
