// Peregrine Falcon backdrop pass. Every input comes from this swap chain.
// Use otherwise unused resource slots to leave GPUI's own bindings intact.
Texture2D<float4> source_image : register(t2);
Texture2D<float4> original_image : register(t3);
SamplerState linear_clamp : register(s1);

cbuffer GaussianParams : register(b1) {
    float4 inv_size;    // inverse dimensions: full resolution xy, reduced zw
    float4 region;      // center xy, half-size zw in physical pixels
    float4 clip_box;    // content mask in physical pixels
    float4 radii;       // top left, top right, bottom right, bottom left
    float4 kernel;      // center weight, number of pairs, opacity, unused
    float4 pairs[24];   // paired tap offsets in uv (xy), combined weight (z)
};

float4 screen_vertex(uint id : SV_VertexID) : SV_POSITION {
    // Oversized triangle avoids the diagonal seam of a two-triangle quad.
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? -3.0 : 1.0, 0.0, 1.0);
}

float4 reduce_fragment(float4 pos : SV_POSITION) : SV_TARGET {
    // At odd window sizes, keep the read centers on texel boundaries so
    // each linear fetch still averages exactly four source texels.
    float2 uv = floor(pos.xy * inv_size.zw / inv_size.xy + 0.5) * inv_size.xy;
    float2 d = inv_size.xy;
    // Four bilinear reads form the 4 x 4 antialiasing prefilter.
    return 0.25 * (source_image.SampleLevel(linear_clamp, uv + d, 0)
                 + source_image.SampleLevel(linear_clamp, uv - d, 0)
                 + source_image.SampleLevel(linear_clamp, uv + float2(d.x, -d.y), 0)
                 + source_image.SampleLevel(linear_clamp, uv + float2(-d.x, d.y), 0));
}

float4 convolve(float2 uv, float2 axis) {
    float4 result = source_image.SampleLevel(linear_clamp, uv, 0) * kernel.x;
    [loop] for (uint i = 0; i < (uint)kernel.y; ++i) {
        float2 delta = axis * pairs[i].xy;
        result += pairs[i].z * (source_image.SampleLevel(linear_clamp, uv + delta, 0)
                              + source_image.SampleLevel(linear_clamp, uv - delta, 0));
    }
    return result;
}

float4 horizontal_fragment(float4 pos : SV_POSITION) : SV_TARGET {
    return convolve(pos.xy * inv_size.zw, float2(1, 0));
}

float4 vertical_fragment(float4 pos : SV_POSITION) : SV_TARGET {
    return convolve(pos.xy * inv_size.zw, float2(0, 1));
}

float4 composite_fragment(float4 pos : SV_POSITION) : SV_TARGET {
    if (any(pos.xy < clip_box.xy) || any(pos.xy >= clip_box.zw)) discard;
    float2 p = pos.xy - region.xy;
    float r = p.y < 0 ? (p.x < 0 ? radii.x : radii.y) : (p.x < 0 ? radii.w : radii.z);
    float2 q = abs(p) - region.zw + r;
    float dist = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float coverage = saturate(0.5 - dist) * kernel.z;
    if (coverage <= 0.0) discard;
    float4 blurred = source_image.SampleLevel(linear_clamp, pos.xy * inv_size.xy, 0);
    if (coverage >= 1.0) return blurred;
    return lerp(original_image.Load(int3(pos.xy, 0)), blurred, coverage);
}
