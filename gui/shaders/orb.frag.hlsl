struct FSIn {
    float4 position : SV_Position;
    float2 local    : TEXCOORD0;
    float4 color    : TEXCOORD1;
    float  kind     : TEXCOORD2;
};

float4 main(FSIn inp) : SV_Target0 {
    float d = length(inp.local);

    float core_r = 0.118;
    float edge_w = max(inp.color.a, 0.006);
    float u = clamp((d - core_r) / edge_w, 0.0, 1.0);
    float body = 1.0 - u * u * (3.0 - 2.0 * u);
    float ht = clamp(1.0 - max(d - core_r, 0.0) / (0.275 - core_r), 0.0, 1.0);
    float halo = 0.28 * ht * ht * sqrt(ht);
    float o_a = (d < 0.275) ? clamp(max(body, halo), 0.0, 1.0) : 0.0;
    float cr = d / (core_r + edge_w);
    float center = max(1.0 - cr * cr, 0.0);
    float o_boost = 1.0 + 0.45 * center + 0.12 * halo;
    float4 orb_col = float4(min(inp.color.rgb * o_boost, float3(1.0, 1.0, 1.0)), o_a);

    float sl = 0.5 * d;
    float st = clamp(1.0 - max(sl - 0.24, 0.0) / 0.26, 0.0, 1.0);
    float sf = (sl < 0.5) ? (st * st * st * sqrt(st)) : 0.0;
    float s_a = min(1.5 * sf, 1.0);
    float s_boost = 1.0 + 0.5 * sf;
    float4 smear_col = float4(min(inp.color.rgb * s_boost, float3(1.0, 1.0, 1.0)), s_a);

    float stem_cov = clamp(1.0 - max(abs(inp.local.x) - inp.color.a, 0.0) / 0.75, 0.0, 1.0);
    float4 stem_col = float4(inp.color.rgb, stem_cov);

    float c_aa = clamp(inp.color.a, 0.01, 0.25);
    float cu = clamp((d - (1.0 - c_aa)) / c_aa, 0.0, 1.0);
    float c_cov = 1.0 - cu * cu * (3.0 - 2.0 * cu);
    float4 corner_col = float4(inp.color.rgb, c_cov);

    float4 stem_or_corner = (inp.kind < 2.5) ? stem_col : corner_col;
    float4 non_orb = (inp.kind < 1.5) ? smear_col : stem_or_corner;
    return (inp.kind < 0.5) ? orb_col : non_orb;
}
