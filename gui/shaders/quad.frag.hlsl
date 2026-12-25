Texture2D u_tex : register(t0, space2);
SamplerState u_smp : register(s0, space2);

struct FSIn {
    float4 position : SV_Position;
    float2 uv       : TEXCOORD0;
    float4 color    : TEXCOORD1;
    float  mode     : TEXCOORD2;
};

float4 main(FSIn inp) : SV_Target0 {
    float4 tex = u_tex.Sample(u_smp, inp.uv);
    float4 rgba_col = tex * inp.color;
    float4 glyph_col = float4(inp.color.rgb, inp.color.a * tex.r);
    float4 sampled = (inp.mode < 1.5) ? rgba_col : glyph_col;
    return (inp.mode < 0.5) ? inp.color : sampled;
}
