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
    float4 solid;  // color outside the glass, a = 1 enables it
    float4 frame;  // rounded window: x, y, w, h in target pixels
    float4 edge;   // window corner radius, shadow sigma, shadow alpha, 1 enables it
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

// Cuts the result to a rounded window with a hairline edge and a shadow around it.
float4 window(float2 p, float4 c)
{
    if (edge.w <= 0) return c;
    float2 h = frame.zw * 0.5, q = p - frame.xy - h;
    float d = sd(q, h, min(edge.x, min(h.x, h.y)));
    float inside = saturate(0.5 - d);
    float lineA = saturate(1 - abs(d + 0.5)) * 0.16;
    float ds = max(sd(q - float2(0, edge.y * 0.4), h, edge.x), 0);
    float shade = edge.y > 0 ? edge.z * exp(-ds * ds / (2 * edge.y * edge.y)) : 0;
    c.rgb *= 1 - lineA;
    c.a = max(c.a, lineA);
    return float4(c.rgb * inside, max(c.a * inside, shade * (1 - inside)));
}

float hash(float2 p) { return frac(sin(dot(p, float2(12.9898, 78.233))) * 43758.5453); }

Texture2D prev : register(t1); // half-resolution background before blurring

// frost: 0 = clear lens, 1 = fully blurred.
float3 behind(float2 p, float frost)
{
    float2 uv = p * map.xy + map.zw;
    return lerp(prev.Sample(smp, uv).rgb, src.Sample(smp, uv).rgb, frost);
}

float4 ps_glass(float4 pos : SV_Position) : SV_Target
{
    float2 p = pos.xy, h = rect.zw * 0.5, q = p - rect.xy - h;
    float r = min(lens.x, min(h.x, h.y));
    float d = sd(q, h, r);
    float cover = saturate(0.5 - d);

    // Two-layer shadow outside the body: a tight contact line and a soft ambient one.
    float ds = max(sd(q - float2(0, look.z * 0.35), h, r), 0);
    float sig = max(look.z, 0.5);
    float shadow = look.y * (0.85 * exp(-ds * ds / (2 * sig * sig)) + 0.15 * exp(-max(d, 0) * 0.6)) * (1 - cover);
    float3 back = 0;
    if (texel.z > 0) back = encode(prev.Sample(smp, p * map.xy + map.zw).rgb) * (1 - shadow) * (1 - cover);
    if (solid.a > 0) back = solid.rgb * (1 - shadow) * (1 - cover);
    float opaque = max(texel.z, solid.a);
    if (cover <= 0) return window(p, float4(back, max(shadow, opaque)));

    float depth = max(-d, 0);
    float t = saturate(1 - depth / max(lens.y, 1));
    float2 n = sd_grad(q, h, r);
    // Convex bevel: flat in the middle, bending hard toward the rim, which magnifies what is inside.
    float bend = 1 - sqrt(max(1 - t * t, 0));
    float2 base = p - n * bend * lens.z;
    // The rim is the clearest part of real glass.
    float frost = texel.y * (1 - 0.6 * t * t);
    float3 c;
#if CHROMA
    float2 ca = n * bend * lens.w;
    c.r = behind(base - ca, frost).r;
    c.g = behind(base, frost).g;
    c.b = behind(base + ca, frost).b;
#else
    c = behind(base, frost);
#endif
    float lum = dot(c, float3(0.2126, 0.7152, 0.0722));
    c = max(lerp(lum.xxx, c, misc.z), 0);
    c = lerp(c, tint.rgb, tint.a);
    // Legibility (texel.x): keep body luminance on the side of the limit that leaves text readable.
    lum = dot(c, float3(0.2126, 0.7152, 0.0722));
    float3 safe = misc.w > 0 ? c * (misc.w * (1 - exp(-lum / misc.w)) / max(lum, 1e-4))
                             : lerp(c, 1, saturate((-misc.w - lum) / max(1 - lum, 1e-4)));
    c = lerp(c, safe, texel.x);

    // Light from the upper left: bright rim facing it, weaker one opposite, dark inner edge between.
    float facing = dot(n, misc.xy);
    float thin = saturate(1.4 - depth) * saturate(depth + 0.6);
    float rim = thin * (0.18 + 0.95 * pow(saturate(facing), 1.5) + 0.55 * pow(saturate(-facing), 2.5));
    float glow = t * t * t * (0.30 * saturate(facing) + 0.12 * saturate(-facing));
    float sheen = 0.05 * (1 - texel.x) * saturate(1 - (p.y - rect.y) / max(rect.w, 1)) * (1 - t);
    float inner = 0.16 * t * t * (1 - abs(facing));
    c = c * (1 - inner * look.x) + look.x * (rim + glow + sheen);
    c = encode(c) + (hash(p) - 0.5) * look.w;
    return window(p, float4(saturate(c) * cover + back, max(cover + shadow, opaque)));
}

// Mean luminance of the region in one texel; drives light/dark foreground selection.
float4 ps_avg(float4 p : SV_Position) : SV_Target
{
    float s = 0;
    [unroll] for (int y = 0; y < 6; y++)
        [unroll] for (int x = 0; x < 6; x++)
            s += dot(src.SampleLevel(smp, float2((x + 0.5) / 6, (y + 0.5) / 6), 0).rgb, float3(0.2126, 0.7152, 0.0722));
    return s / 36;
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
    if (solid.a > 0) return window(p, float4(saturate(c) * a + solid.rgb * (1 - shadow) * (1 - a), 1));
    return window(p, float4(saturate(c) * a, a + shadow));
}

// Survives only where the background really changed; counted by an occlusion predicate.
float4 ps_diff(float4 p : SV_Position) : SV_Target
{
    float3 d = abs(src.Load(int3(p.xy, 0)).rgb - prev.Load(int3(p.xy, 0)).rgb);
    if (max(d.x, max(d.y, d.z)) < 0.004) discard;
    return 1;
}
