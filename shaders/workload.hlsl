// Same authoring source for DXIL and SPIR-V; no proprietary assets.
// Render a fullscreen triangle. A shared scissor leaves a marker strip at left.
struct Varying { float4 position : SV_Position; };
Varying vs_main(uint id : SV_VertexID) {
    Varying o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.position = float4(p * float2(2,-2) + float2(-1,1), 0, 1);
    return o;
}
float4 ps_main(Varying in_) : SV_Target0 {
    float2 v = in_.position.xy * 0.013;
    float accum = 0.0;
    [loop] for (uint k = 0; k < 24; ++k) {
        v = frac(v * float2(1.217, 1.731) + float2(0.117, 0.431));
        accum += dot(v, float2(0.17, 0.23));
    }
    // Source alpha blends over previous draws, so repeated draws cannot be
    // treated as a simple constant overwrite.
    float l = 0.08 + accum * (0.12 / 24.0);
    return float4(l, l*0.9, l*0.8, 0.125);
}
