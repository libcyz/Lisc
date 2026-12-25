cbuffer Uniforms : register(b0, space1) {
    float2 viewport;
    float2 _pad;
};

struct VSIn {
    float2 pos   : TEXCOORD0;
    float2 uv    : TEXCOORD1;
    float4 color : TEXCOORD2;
    float  mode  : TEXCOORD3;
};

struct VSOut {
    float4 position : SV_Position;
    float2 uv       : TEXCOORD0;
    float4 color    : TEXCOORD1;
    float  mode     : TEXCOORD2;
};

VSOut main(VSIn inp) {
    VSOut o;
    float2 ndc = float2(
        (inp.pos.x / viewport.x) * 2.0 - 1.0,
        1.0 - (inp.pos.y / viewport.y) * 2.0
    );
    o.position = float4(ndc, 0.0, 1.0);
    o.uv = inp.uv;
    o.color = inp.color;
    o.mode = inp.mode;
    return o;
}
