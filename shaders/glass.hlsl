// Original glass material. Blur runs in linear light; the final pass encodes to sRGB and
// premultiplies, because DWM composites the swap chain in gamma space.
cbuffer C : register(b0)
{
    float4 rect;   // glass rectangle in target pixels: x, y, w, h
    float4 map;    // target pixel -> source uv: p * xy + zw
    float4 tint;   // linear rgb, strength
    float4 lens;   // corner radius, edge width, refraction px, chromatic px
    float4 look;   // rim highlight, shadow alpha, shadow sigma, noise
    float4 misc;   // light dir x, y, saturation, luminance limit (>0 ceiling, <0 floor)
    float4 texel;  // 1/w, 1/h of the pass input, blur offset, unused
};
Texture2D src : register(t0);
SamplerState smp : register(s0);

float4 vs(uint i : SV_VertexID) : SV_Position
{
    float2 t = float2((i << 1) & 2, i & 2);
    return float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
}

// Target is half the input size, so target pixel centre * 2 * texel is the input uv.
float4 ps_down(float4 p : SV_Position) : SV_Target
{
    float2 uv = p.xy * 2 * texel.xy + map.zw, o = texel.xy * texel.z;
    float4 s = src.Sample(smp, uv) * 4;
    s += src.Sample(smp, uv + o);
    s += src.Sample(smp, uv - o);
    s += src.Sample(smp, uv + float2(o.x, -o.y));
    s += src.Sample(smp, uv - float2(o.x, -o.y));
    return s / 8;
}

float4 ps_up(float4 p : SV_Position) : SV_Target
{
    float2 uv = p.xy * 0.5 * texel.xy, o = texel.xy * texel.z * 0.5;
    float4 s = src.Sample(smp, uv + float2(-o.x * 2, 0));
    s += src.Sample(smp, uv + float2(o.x * 2, 0));
    s += src.Sample(smp, uv + float2(0, o.y * 2));
    s += src.Sample(smp, uv + float2(0, -o.y * 2));
    s += src.Sample(smp, uv + float2(-o.x, o.y)) * 2;
    s += src.Sample(smp, uv + float2(o.x, o.y)) * 2;
    s += src.Sample(smp, uv + float2(o.x, -o.y)) * 2;
    s += src.Sample(smp, uv + float2(-o.x, -o.y)) * 2;
    return s / 12;
}

float sd(float2 q, float2 h, float r)
{
    float2 d = abs(q) - h + r;
    return min(max(d.x, d.y), 0) + length(max(d, 0)) - r;
}

float2 sd_grad(float2 q, float2 h, float r)
{
    float2 d = abs(q) - h + r, s = float2(q.x < 0 ? -1 : 1, q.y < 0 ? -1 : 1);
    if (d.x > 0 && d.y > 0) return s * normalize(d);
    return d.x > d.y ? float2(s.x, 0) : float2(0, s.y);
}

float3 encode(float3 c)
{
    c = saturate(c);
    return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(max(c, 1e-5), 1 / 2.4) - 0.055;
}

float hash(float2 p) { return frac(sin(dot(p, float2(12.9898, 78.233))) * 43758.5453); }

float4 ps_glass(float4 pos : SV_Position) : SV_Target
{
    float2 p = pos.xy, h = rect.zw * 0.5, q = p - rect.xy - h;
    float r = min(lens.x, min(h.x, h.y));
    float d = sd(q, h, r);
    float cover = saturate(0.5 - d);

    // Soft shadow, offset down, only outside the body.
    float ds = max(sd(q - float2(0, look.z * 0.4), h, r), 0);
    float shadow = look.y * exp(-ds * ds / (2 * look.z * look.z + 1e-4)) * (1 - cover);
    if (cover <= 0) return float4(0, 0, 0, shadow);

    float depth = max(-d, 0);
    float t = saturate(1 - depth / max(lens.y, 1));
    float2 n = sd_grad(q, h, r);
    // Spherical bevel: no bend in the flat middle, steep at the rim.
    float bend = 1 - sqrt(max(1 - t * t, 0));
    float2 base = p - n * bend * lens.z;
    float2 ca = n * bend * lens.w;
    float3 c;
#if CHROMA
    c.r = src.Sample(smp, (base - ca) * map.xy + map.zw).r;
    c.g = src.Sample(smp, base * map.xy + map.zw).g;
    c.b = src.Sample(smp, (base + ca) * map.xy + map.zw).b;
#else
    c = src.Sample(smp, base * map.xy + map.zw).rgb;
#endif
    float lum = dot(c, float3(0.2126, 0.7152, 0.0722));
    c = max(lerp(lum.xxx, c, misc.z), 0);
    c = lerp(c, tint.rgb, tint.a);
    // Legibility: keep body luminance on the side of the limit that leaves text readable.
    lum = dot(c, float3(0.2126, 0.7152, 0.0722));
    if (misc.w > 0)
        c *= misc.w * (1 - exp(-lum / misc.w)) / max(lum, 1e-4);
    else
        c = lerp(c, 1, saturate((-misc.w - lum) / max(1 - lum, 1e-4)));
    float facing = dot(n, misc.xy);
    float lineMask = saturate(1.6 - depth);
    float rim = lineMask * (0.25 + 0.75 * facing * facing) + 0.35 * t * t * t * saturate(facing);
    c += look.x * rim;
    c = encode(c) + (hash(p) - 0.5) * look.w;
    return float4(saturate(c) * cover, cover + shadow);
}

// Transparent / Glass Lite / opaque material without any background source.
float4 ps_flat(float4 pos : SV_Position) : SV_Target
{
    float2 p = pos.xy, h = rect.zw * 0.5, q = p - rect.xy - h;
    float r = min(lens.x, min(h.x, h.y));
    float d = sd(q, h, r), cover = saturate(0.5 - d);
    float ds = max(sd(q - float2(0, look.z * 0.4), h, r), 0);
    float shadow = look.y * exp(-ds * ds / (2 * look.z * look.z + 1e-4)) * (1 - cover);
    float facing = dot(sd_grad(q, h, r), misc.xy);
    float rim = saturate(1.6 - max(-d, 0)) * (0.25 + 0.75 * facing * facing);
    float3 c = encode(tint.rgb) + look.x * rim;
    float a = cover * max(tint.a, look.x * rim);
    return float4(saturate(c) * a, a + shadow);
}

Texture2D prev : register(t1);

// Survives only where the background really changed; counted by an occlusion predicate.
float4 ps_diff(float4 p : SV_Position) : SV_Target
{
    float3 d = abs(src.Load(int3(p.xy, 0)).rgb - prev.Load(int3(p.xy, 0)).rgb);
    if (max(d.x, max(d.y, d.z)) < 0.004) discard;
    return 1;
}
