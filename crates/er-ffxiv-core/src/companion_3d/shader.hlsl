cbuffer CompanionCB : register(b0) {
    float4x4 g_view_proj;
    float4x4 g_skin_world[128];
    float4 g_camera_pos_occ;      // xyz = camera world pos, w = occlusion_flag (>0.5)
    float4 g_screen_params;       // x = inv_w, y = inv_h, z = depth_bias, w = alpha_threshold
    float4 g_shade_params;        // x > 0.5 = dark obsidian-armor shading, y = opacity alpha [0..1], z > 0.5 = zero-albedo emissive (e.g. visor eyes)
    float4 g_cs_diffuse[32];      // rgb = diffuse, w = spec_power
    float4 g_cs_specular[32];     // rgb = specular, w = gloss_scale
    float4 g_cs_emissive[32];     // rgb = hdr emissive, w = pad
};

Texture2D<float> g_scene_depth : register(t0);
Texture2D<float4> g_tex_d      : register(t1);
Texture2D<float4> g_tex_n      : register(t2);
Texture2D<float4> g_tex_s      : register(t3);
Texture2D<float4> g_tex_id     : register(t4);

SamplerState g_linear_wrap : register(s0);

struct VSIn {
    float3 pos          : POSITION;
    float3 normal       : NORMAL;
    float4 tangent      : TANGENT;
    float4 color        : COLOR;
    float2 uv           : TEXCOORD0;
    uint4  bone_indices : BLENDINDICES;
    float4 bone_weights : BLENDWEIGHT;
};

struct VSOut {
    float4 pos_cs    : SV_Position;
    float3 world_pos : TEXCOORD0;
    float3 world_nrm : TEXCOORD1;
    float4 world_tan : TEXCOORD2;
    float4 color     : COLOR0;
    float2 uv        : TEXCOORD3;
};

VSOut vs_main(VSIn vin) {
    uint4 bi = min(vin.bone_indices, uint4(127, 127, 127, 127));
    float4 bw = vin.bone_weights;
    float wsum = bw.x + bw.y + bw.z + bw.w;
    if (wsum > 1e-5) {
        bw /= wsum;
    } else {
        bw = float4(1.0, 0.0, 0.0, 0.0);
    }

    float4x4 skin =
        g_skin_world[bi.x] * bw.x +
        g_skin_world[bi.y] * bw.y +
        g_skin_world[bi.z] * bw.z +
        g_skin_world[bi.w] * bw.w;

    float4 wp = mul(skin, float4(vin.pos, 1.0));
    float3 wn = mul((float3x3)skin, vin.normal);
    float3 wt = mul((float3x3)skin, vin.tangent.xyz);

    VSOut o;
    o.pos_cs = mul(g_view_proj, wp);
    o.world_pos = wp.xyz;
    o.world_nrm = wn;
    // Mirror handedness (-1 in X from FFXIV RH -> ER LH) flips bitangent sign.
    o.world_tan = float4(wt, -vin.tangent.w);
    o.color = vin.color;
    o.uv = vin.uv;
    return o;
}

float4 ps_main(VSOut pin, bool is_front_face : SV_IsFrontFace) : SV_Target {
    float4 n_tex = g_tex_n.Sample(g_linear_wrap, pin.uv);
    float alpha_thresh = g_screen_params.w;
    clip(n_tex.b - alpha_thresh);

    if (g_camera_pos_occ.w > 0.5) {
        int2 px = int2(pin.pos_cs.xy);
        float scene_z = g_scene_depth.Load(int3(px, 0));
        if (scene_z > pin.pos_cs.z + g_screen_params.z) {
            discard;
        }
    }

    float4 d_tex = g_tex_d.Sample(g_linear_wrap, pin.uv);
    float4 s_tex = g_tex_s.Sample(g_linear_wrap, pin.uv);
    float4 id_tex = g_tex_id.Sample(g_linear_wrap, pin.uv);

    // Dawntrail 32-row ColorSet lookup via BC5 _id.tex (R selects pair 0..15, G=0->Row[2p+1], G=1->Row[2p])
    int pair_idx = clamp((int)floor(id_tex.r * (255.0 / 17.0) + 0.5), 0, 15);
    int row_a = pair_idx * 2;
    int row_b = pair_idx * 2 + 1;
    float blend_a = saturate(id_tex.g);

    float4 cs_diff = lerp(g_cs_diffuse[row_b], g_cs_diffuse[row_a], blend_a);
    float4 cs_spec = lerp(g_cs_specular[row_b], g_cs_specular[row_a], blend_a);
    float4 cs_emis = lerp(g_cs_emissive[row_b], g_cs_emissive[row_a], blend_a);

    // Reconstruct world normal from tangent-space _n.rg
    float3 N = normalize(pin.world_nrm);
    float3 T_raw = pin.world_tan.xyz;
    float3 T = T_raw - N * dot(T_raw, N);
    float t_len = length(T);
    T = (t_len > 1e-4) ? (T / t_len) : normalize(abs(N.y) < 0.9 ? cross(float3(0.0, 1.0, 0.0), N) : cross(float3(1.0, 0.0, 0.0), N));
    float3 B = cross(N, T) * pin.world_tan.w;
    float2 nxy = n_tex.rg * 2.0 - 1.0;
    float nz = sqrt(saturate(1.0 - dot(nxy, nxy)));
    float3 world_n = normalize(T * nxy.x + B * nxy.y + N * nz);
    if (!is_front_face) {
        world_n = -world_n;
    }

    float3 V = normalize(g_camera_pos_occ.xyz - pin.world_pos);
    float3 L_key = normalize(float3(0.42, 0.80, 0.42));
    float3 L_fill = normalize(float3(-0.55, 0.35, -0.75));
    float3 H = normalize(L_key + V);

    float3 d_lin = pow(max(d_tex.rgb, 0.0), 2.2);
    float3 albedo = d_lin * max(cs_diff.rgb, 0.0) * pin.color.rgb;
    float3 spec_col = pow(max(s_tex.rgb, 0.0), 2.2) * max(cs_spec.rgb, 0.0);
    float spec_pow = clamp(cs_diff.w * 4.0, 8.0, 64.0);

    float hemi_t = saturate(world_n.y * 0.5 + 0.5);
    float3 ambient = lerp(float3(0.18, 0.19, 0.23), float3(0.36, 0.38, 0.43), hemi_t);
    float wrap_key = saturate((dot(world_n, L_key) + 0.20) / 1.20);
    float wrap_fill = saturate((dot(world_n, L_fill) + 0.20) / 1.20);

    float3 diffuse_lit = albedo * (ambient + float3(0.96, 0.94, 0.90) * (wrap_key * 0.68) + float3(0.45, 0.52, 0.68) * (wrap_fill * 0.20));
    float spec_term = pow(saturate(dot(world_n, H)), spec_pow) * (0.35 + 0.25 * saturate(cs_spec.w));
    float3 spec_lit = spec_col * spec_term;

    float fresnel = pow(1.0 - saturate(dot(world_n, V)), 3.0);
    float3 emis_hdr = max(cs_emis.rgb, 0.0) * (0.38 * (0.45 + 0.55 * d_lin));
    float3 rim_tint = lerp(float3(0.68, 0.84, 1.0), saturate(cs_emis.rgb + 0.25), 0.55);
    float3 rim_lit = rim_tint * (fresnel * (0.08 + 0.10 * saturate(max(cs_emis.r, max(cs_emis.g, cs_emis.b)))));

    float3 linear_col;
    if (g_shade_params.x > 0.5) {
        // Pure-shadow obsidian armor / blade (`_d.tex == 0`, `_s.tex == 0`, no emissive rows):
        // deep matte obsidian-black shading (zero purple tint, zero plastic gray-white sheen).
        float3 dark_albedo = float3(0.0012, 0.0012, 0.0016);
        float3 dark_diff = dark_albedo * (ambient + float3(0.95, 0.96, 1.00) * (wrap_key * 0.85) + float3(0.42, 0.45, 0.54) * (wrap_fill * 0.25));
        float3 dark_spec = float3(0.004, 0.004, 0.005) * pow(saturate(dot(world_n, H)), 8.0);
        float dark_fresnel = pow(1.0 - saturate(dot(world_n, V)), 4.5);
        float3 dark_rim = float3(0.006, 0.005, 0.008) * dark_fresnel;
        linear_col = dark_diff + dark_spec + dark_rim;
    } else if (g_shade_params.z > 0.5) {
        // Zero-albedo emissive submesh (e.g. Fray `top_b` HDR fiery-orange eyes):
        // preserve unattenuated HDR ColorSet emissive with zero fake rim on non-emissive pixels.
        linear_col = max(cs_emis.rgb, 0.0);
    } else {
        linear_col = diffuse_lit + spec_lit + emis_hdr + rim_lit;
    }
    // Clean shoulder Reinhard tone mapping prevents whitewash and preserves ice-blue drapery shading
    float3 mapped = linear_col / (1.0 + linear_col);
    float3 srgb = pow(saturate(mapped), 1.0 / 2.2);

    if (!(all(srgb == srgb))) {
        discard;
    }
    return float4(srgb, saturate(g_shade_params.y));
}
